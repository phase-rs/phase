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
//! The vote's controller is a separate role. When they leave, the spell goes on
//! under the player who controls it now (CR 800.4a: control effects a departed
//! player had end), and a choice left without a "you" goes to a substitute
//! (CR 800.4g + CR 800.4h). That covers the choices a money vote asks for, during
//! and after the voting, and the remaining friend-or-foe labels
//! (`VoteActor::Delegated`). A permanent that left can't be voted for
//! (CR 608.2d), and choices that aren't votes report no vote (CR 701.38c).
//!
//! How many votes a player gets, who is an opponent being asked, and which
//! permanents an object vote can name depend on the board too. A departure can
//! change them, so they are read again for every voter who has not started
//! voting yet (CR 611.3b + CR 109.5 + CR 608.2d); once a player has cast their
//! first vote in this round, all of their votes happen at the same time
//! (CR 701.38d).

use engine::game::effects::attach::attach_to;
use engine::game::engine::apply;
use engine::game::layers::flush_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{ContinuousModification, Duration, TargetFilter};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    GameState, PersistedGameState, PersistedRestoreFinalization, WaitingFor,
    ZoneOpponentChooserPurpose,
};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolution::ResolutionFrame;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

/// Expropriate {7}{U}{U} Sorcery (Scryfall Oracle text).
const EXPROPRIATE: &str = "Council's dilemma — Starting with you, each player votes for time or money. For each time vote, take an extra turn after this one. For each money vote, choose a permanent owned by the voter and gain control of it. Exile Expropriate.";

/// Regna's Sanction {3}{W} Sorcery (Scryfall Oracle text).
const REGNAS_SANCTION: &str = "For each player, choose friend or foe. Each friend puts a +1/+1 counter on each creature they control. Each foe chooses one untapped creature they control, then taps the rest.";

/// Commandeer {5}{U}{U} Instant (Scryfall Oracle text).
const COMMANDEER: &str = "You may exile two blue cards from your hand rather than pay this spell's mana cost.\nGain control of target noncreature spell. You may choose new targets for it. (If that spell is an artifact, enchantment, or planeswalker, the permanent enters under your control.)";

/// Council's Judgment {1}{W}{W} Sorcery (Scryfall Oracle text).
const COUNCILS_JUDGMENT: &str = "Will of the council — Starting with you, each player votes for a nonland permanent you don't control. Exile each permanent with the most votes or tied for most votes.";

/// Seize the Spotlight {2}{R} Sorcery (Scryfall Oracle text).
const SEIZE_THE_SPOTLIGHT: &str = "Each opponent chooses fame or fortune. For each player who chose fame, gain control of a creature that player controls until end of turn. Untap those creatures and they gain haste until end of turn. For each player who chose fortune, you draw a card and create a Treasure token.";

/// Grudge Keeper {1}{B} Creature — Zombie Wizard 2/1 (Scryfall Oracle text).
const GRUDGE_KEEPER: &str = "Whenever players finish voting, each opponent who voted for a choice you didn't vote for loses 2 life.";

/// Ballot Broker {2}{W} Creature — Human Advisor 2/3 (Scryfall Oracle text).
const BALLOT_BROKER: &str = "While voting, you may vote an additional time. (The votes can be for different choices or for the same choice.)";

/// Control Magic {2}{U}{U} Enchantment — Aura (MTGJSON Oracle text).
const CONTROL_MAGIC: &str = "Enchant creature\nYou control enchanted creature.";

/// Humility {2}{W}{W} Enchantment (MTGJSON Oracle text).
const HUMILITY: &str = "All creatures lose all abilities and have base power and toughness 1/1.";

/// Leyline of Anticipation {2}{U}{U} Enchantment (MTGJSON Oracle text).
const LEYLINE_OF_ANTICIPATION: &str = "If this card is in your opening hand, you may begin the game with it on the battlefield.\nYou may cast spells as though they had flash.";

/// Turn Against {4}{R} Instant (MTGJSON Oracle text).
const TURN_AGAINST: &str = "Devoid (This card has no color.)\nGain control of target creature until end of turn. Untap that creature. It gains haste until end of turn.";

const TIME: u32 = 0;
const FRIEND: u32 = 0;
const FOE: u32 = 1;
const FORTUNE: u32 = 1;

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
    assert!(!reports_voting(&log), "CR 701.38c: labels are not votes");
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

/// P0 casts `spell`, and `thief` gains control of it with Commandeer. The spell
/// has started resolving under `thief` when this returns.
fn resolve_under_thief(
    runner: &mut GameRunner,
    spell: ObjectId,
    commandeer: ObjectId,
    thief: PlayerId,
) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: Default::default(),
        })
        .expect("P0 casts the spell");
    while runner.state().waiting_for != (WaitingFor::Priority { player: thief }) {
        runner
            .act(GameAction::PassPriority)
            .expect("the players before the thief pass");
    }
    runner.cast(commandeer).target_object(spell).commit();
    for _ in 0..24 {
        let action = match runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: false }
            }
            _ => break,
        };
        runner
            .act(action)
            .expect("Commandeer, then the spell, resolves");
    }
    assert_eq!(
        runner.state().objects[&spell].controller,
        thief,
        "reach guard: the thief controls the resolving spell"
    );
}

/// The substitute election the engine is asking for: `(elector, candidates)`.
fn substitute_election(runner: &GameRunner) -> (PlayerId, Vec<PlayerId>) {
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneOpponentChooser {
            player,
            candidates,
            purpose: ZoneOpponentChooserPurpose::SubstituteChooser,
            ..
        } => (*player, candidates.clone()),
        other => panic!("expected a substitute election, got {other:?}"),
    }
}

fn elect(runner: &mut GameRunner, player: PlayerId, log: &mut Vec<GameEvent>) {
    let result = runner
        .act(GameAction::ChooseZoneOpponentChooser { opponent: player })
        .expect("the election is accepted");
    log.extend(result.events);
}

/// The open choice of a permanent: `(chooser, candidates)`.
fn permanent_choice(runner: &GameRunner) -> (PlayerId, Vec<ObjectId>) {
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { player, cards, .. } => (*player, cards.clone()),
        other => panic!("expected the choice of a permanent, got {other:?}"),
    }
}

fn take(runner: &mut GameRunner, permanent: ObjectId, log: &mut Vec<GameEvent>) {
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![permanent],
        })
        .expect("the permanent is chosen");
    log.extend(result.events);
}

/// Friend-or-foe: the controller who labels every subject leaves. The players
/// still to be labeled are in the game and the spell resolves fully (CR 608.2m),
/// so the next player in turn order elects who labels them (CR 800.4g +
/// CR 800.4h). A substitute who leaves in turn is replaced the same way, and the
/// labels are carried out.
#[test]
fn friend_or_foe_goes_on_under_a_substitute_when_the_labeling_controller_leaves() {
    let (mut runner, spell, [_, p2_bear, p3_bear]) = regnas_sanction_board();
    let mut log = Vec::new();
    log.extend(runner.cast(spell).resolve().events().iter().cloned());

    vote(&mut runner, P0, "friend", &mut log);
    assert_eq!(vote_prompt(&runner).0, P1);

    concede(&mut runner, P0, &mut log);
    assert_eq!(
        substitute_election(&runner),
        (P1, vec![P1, P2, P3]),
        "CR 800.4h: the next player in turn order elects a player still in the game"
    );
    elect(&mut runner, P2, &mut log);
    let (subject, actor, queue, tallies, ballots) = vote_prompt(&runner);
    assert_eq!((subject, actor), (P1, P2), "P2 labels P1 next");
    assert_eq!(queue, vec![P2, P3], "every label still owed is kept");
    assert_eq!(tallies, vec![1, 0]);
    assert_eq!(ballots, vec![(P0, FRIEND)]);
    vote(&mut runner, P1, "foe", &mut log);

    // The substitute, who is also the subject being labeled, leaves too.
    concede(&mut runner, P2, &mut log);
    assert_eq!(substitute_election(&runner), (P1, vec![P1, P3]));
    elect(&mut runner, P1, &mut log);
    let (subject, actor, queue, _, _) = vote_prompt(&runner);
    assert_eq!((subject, actor), (P3, P1));
    assert!(queue.is_empty());
    vote(&mut runner, P3, "friend", &mut log);

    assert_eq!(
        runner
            .state()
            .last_vote_ballots
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![(P0, FRIEND), (P1, FOE), (P3, FRIEND)]
    );
    assert_eq!(counters(&runner, p3_bear), 1, "the friend's creature grows");
    assert_eq!(counters(&runner, p2_bear), 0);
    assert_eq!(stack_resolved_count(&log, spell), 1);
    assert_vote_finished(&runner);
}

/// A departure while the substitute labeler is being elected: a candidate who
/// left can't be elected and isn't labeled, and with one player left there is
/// nothing to elect.
#[test]
fn a_labeler_election_is_reconciled_with_later_departures() {
    let (mut runner, spell, [_, _, p3_bear]) = regnas_sanction_board();
    let mut log = Vec::new();
    log.extend(runner.cast(spell).resolve().events().iter().cloned());
    concede(&mut runner, P0, &mut log);
    assert_eq!(substitute_election(&runner), (P1, vec![P1, P2, P3]));

    concede(&mut runner, P1, &mut log);
    assert_eq!(
        substitute_election(&runner),
        (P2, vec![P2, P3]),
        "the elector left, so the next player in turn order elects"
    );
    assert!(runner
        .act(GameAction::ChooseZoneOpponentChooser { opponent: P1 })
        .is_err());
    elect(&mut runner, P3, &mut log);
    vote(&mut runner, P2, "foe", &mut log);
    vote(&mut runner, P3, "friend", &mut log);
    assert_eq!(
        runner
            .state()
            .last_vote_ballots
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![(P2, FOE), (P3, FRIEND)],
        "neither departed player is labeled"
    );
    assert_eq!(counters(&runner, p3_bear), 1);
}

/// The labeling controller took the spell with Commandeer. When they leave,
/// "choose friend or foe" asks the player who controls the spell again
/// (CR 109.5 + CR 800.4a), so nobody is elected.
#[test]
fn friend_or_foe_goes_back_to_the_caster_when_the_thief_leaves() {
    let (mut scenario, spell) = scenario(4, "Regna's Sanction", REGNAS_SANCTION);
    let p2_bear = scenario.add_creature(P2, "Bear 2", 2, 2).id();
    let commandeer = scenario
        .add_spell_to_hand_from_oracle(P3, "Commandeer", true, COMMANDEER)
        .id();
    let mut runner = scenario.build();
    let mut log = Vec::new();
    resolve_under_thief(&mut runner, spell, commandeer, P3);
    let (subject, actor, _, _, _) = vote_prompt(&runner);
    assert_eq!((subject, actor), (P3, P3));

    concede(&mut runner, P3, &mut log);
    let (subject, actor, queue, _, _) = vote_prompt(&runner);
    assert_eq!((subject, actor), (P0, P0), "P0 controls the spell again");
    assert_eq!(queue, vec![P1, P2]);
    vote(&mut runner, P0, "foe", &mut log);
    vote(&mut runner, P1, "foe", &mut log);
    vote(&mut runner, P2, "friend", &mut log);
    assert_eq!(counters(&runner, p2_bear), 1);
    assert_eq!(stack_resolved_count(&log, spell), 1);
    assert_vote_finished(&runner);
}

/// Expropriate cast by P0 and taken by P3 with Commandeer, where P1 controls an
/// Elf and P2 a Bird. P3 votes first, then P0, P1 and P2.
fn stolen_expropriate_board() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let (mut scenario, spell) = scenario(4, "Expropriate", EXPROPRIATE);
    let elf = scenario.add_creature(P1, "Llanowar Elves", 1, 1).id();
    let bird = scenario.add_creature(P2, "Birds of Paradise", 0, 1).id();
    let commandeer = scenario
        .add_spell_to_hand_from_oracle(P3, "Commandeer", true, COMMANDEER)
        .id();
    let mut runner = scenario.build();
    resolve_under_thief(&mut runner, spell, commandeer, P3);
    (runner, spell, elf, bird)
}

/// The player who took Expropriate leaves during the voting, and a departure
/// ends it. The spell is P0's again (CR 800.4a), so P0 makes the money choice,
/// gains control of the permanent, and takes the extra turns.
#[test]
fn a_vote_ended_by_a_departure_asks_the_spells_controller_now() {
    let (mut runner, spell, elf, _) = stolen_expropriate_board();
    let mut log = Vec::new();
    vote(&mut runner, P3, "time", &mut log);
    vote(&mut runner, P0, "time", &mut log);
    concede(&mut runner, P3, &mut log);
    vote(&mut runner, P1, "money", &mut log);
    concede(&mut runner, P2, &mut log);

    assert_eq!(
        vote_resolutions(&log),
        vec![tally(&[("time", 2), ("money", 1)])]
    );
    assert_eq!(permanent_choice(&runner), (P0, vec![elf]));
    take(&mut runner, elf, &mut log);
    assert_eq!(runner.state().objects[&elf].controller, P0);
    assert_eq!(
        runner
            .state()
            .extra_turns
            .iter()
            .map(|turn| turn.player)
            .collect::<Vec<_>>(),
        vec![P0, P0]
    );
    assert_eq!(stack_resolved_count(&log, spell), 1);
    assert_vote_finished(&runner);
}

/// The same departed thief, with the vote ended by its last ballot instead.
#[test]
fn a_vote_ended_by_its_last_ballot_asks_the_spells_controller_now() {
    let (mut runner, spell, elf, bird) = stolen_expropriate_board();
    let mut log = Vec::new();
    let exile_controller = |runner: &GameRunner| {
        let chain = &runner.state().active_ability_continuation().unwrap().chain;
        assert_eq!(chain.source_id, spell);
        chain.original_controller.unwrap_or(chain.controller)
    };
    vote(&mut runner, P3, "time", &mut log);
    assert_eq!(exile_controller(&runner), P3);
    concede(&mut runner, P3, &mut log);
    assert_eq!(exile_controller(&runner), P0);
    vote(&mut runner, P0, "time", &mut log);
    vote(&mut runner, P1, "money", &mut log);
    vote(&mut runner, P2, "money", &mut log);

    assert_eq!(permanent_choice(&runner), (P0, vec![elf]));
    take(&mut runner, elf, &mut log);
    assert_eq!(permanent_choice(&runner), (P0, vec![bird]));
    take(&mut runner, bird, &mut log);
    for permanent in [elf, bird] {
        assert_eq!(runner.state().objects[&permanent].controller, P0);
    }
    assert_eq!(stack_resolved_count(&log, spell), 1);
    assert_vote_finished(&runner);
}

/// The thief leaves after the voting, with a money choice open and another
/// money ballot waiting. Both go to the player who controls the spell again.
#[test]
fn ballots_being_carried_out_pass_to_the_spells_controller_now() {
    let (mut runner, spell, elf, bird) = stolen_expropriate_board();
    let mut log = Vec::new();
    vote(&mut runner, P3, "time", &mut log);
    vote(&mut runner, P0, "time", &mut log);
    vote(&mut runner, P1, "money", &mut log);
    vote(&mut runner, P2, "money", &mut log);
    assert_eq!(permanent_choice(&runner), (P3, vec![elf]));

    concede(&mut runner, P3, &mut log);
    assert_eq!(permanent_choice(&runner), (P0, vec![elf]));
    take(&mut runner, elf, &mut log);
    assert_eq!(runner.state().objects[&elf].controller, P0);
    assert_eq!(permanent_choice(&runner), (P0, vec![bird]));
    take(&mut runner, bird, &mut log);
    assert_eq!(runner.state().objects[&bird].controller, P0);
    assert_eq!(stack_resolved_count(&log, spell), 1);
    assert_vote_finished(&runner);
}

/// Expropriate's caster leaves and nobody controls the spell any more. A
/// substitute makes each money choice (CR 800.4g + CR 800.4h), nobody gains
/// control of the chosen permanent (CR 800.4b), and the spell finishes once.
#[test]
fn a_substitute_makes_the_money_choice_of_a_departed_caster() {
    let (mut scenario, spell) = scenario(4, "Expropriate", EXPROPRIATE);
    let elf = scenario.add_creature(P1, "Llanowar Elves", 1, 1).id();
    let bird = scenario.add_creature(P2, "Birds of Paradise", 0, 1).id();
    let mut runner = scenario.build();
    let mut log = Vec::new();
    log.extend(runner.cast(spell).resolve().events().iter().cloned());
    vote(&mut runner, P0, "time", &mut log);
    concede(&mut runner, P0, &mut log);
    vote(&mut runner, P1, "money", &mut log);
    vote(&mut runner, P2, "money", &mut log);
    vote(&mut runner, P3, "time", &mut log);

    assert_eq!(substitute_election(&runner), (P1, vec![P1, P2, P3]));
    elect(&mut runner, P3, &mut log);
    assert_eq!(permanent_choice(&runner), (P3, vec![elf]));
    take(&mut runner, elf, &mut log);
    assert_eq!(runner.state().objects[&elf].controller, P1, "CR 800.4b");

    // The voter whose permanents are to be chosen from leaves during the
    // election: nothing is left to choose, so nobody is asked.
    assert_eq!(substitute_election(&runner), (P1, vec![P1, P2, P3]));
    concede(&mut runner, P2, &mut log);
    assert_eq!(runner.state().objects[&bird].zone, Zone::Exile);
    assert_eq!(stack_resolved_count(&log, spell), 1);
    assert_vote_finished(&runner);
}

/// The caster leaves with their own money choice open, and then the player
/// elected to make it does.
#[test]
fn an_open_money_choice_passes_to_a_substitute_when_its_chooser_leaves() {
    let (mut scenario, spell) = scenario(4, "Expropriate", EXPROPRIATE);
    let elf = scenario.add_creature(P1, "Llanowar Elves", 1, 1).id();
    let mut runner = scenario.build();
    let mut log = Vec::new();
    log.extend(runner.cast(spell).resolve().events().iter().cloned());
    for (voter, choice) in [(P0, "time"), (P1, "money"), (P2, "time"), (P3, "time")] {
        vote(&mut runner, voter, choice, &mut log);
    }
    assert_eq!(permanent_choice(&runner), (P0, vec![elf]));

    concede(&mut runner, P0, &mut log);
    assert_eq!(substitute_election(&runner), (P1, vec![P1, P2, P3]));
    elect(&mut runner, P2, &mut log);
    assert_eq!(permanent_choice(&runner), (P2, vec![elf]));
    concede(&mut runner, P2, &mut log);
    assert_eq!(substitute_election(&runner), (P1, vec![P1, P3]));
    elect(&mut runner, P1, &mut log);
    assert_eq!(permanent_choice(&runner), (P1, vec![elf]));
    take(&mut runner, elf, &mut log);
    assert_eq!(runner.state().objects[&elf].controller, P1);
    assert_eq!(stack_resolved_count(&log, spell), 1);
    assert_vote_finished(&runner);
}

/// The candidates of an open object-pool vote: `(offered, withdrawn)`.
fn vote_candidates(runner: &GameRunner) -> (Vec<ObjectId>, Vec<ObjectId>) {
    let WaitingFor::VoteChoice {
        candidate_objects,
        withdrawn_candidates,
        options,
        option_labels,
        tallies,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected an open vote, got {:?}",
            runner.state().waiting_for
        );
    };
    for parallel in [options.len(), option_labels.len(), tallies.len()] {
        assert_eq!(parallel, candidate_objects.len());
    }
    let (withdrawn, offered) = (0u32..)
        .zip(candidate_objects.iter().copied())
        .partition::<Vec<_>, _>(|(index, _)| withdrawn_candidates.contains(index));
    let ids = |rows: Vec<(u32, ObjectId)>| rows.into_iter().map(|(_, id)| id).collect();
    (ids(offered), ids(withdrawn))
}

/// Submit a ballot for `candidate`, by its position in the prompt's list.
fn vote_for(
    runner: &mut GameRunner,
    voter: PlayerId,
    candidate: ObjectId,
    log: &mut Vec<GameEvent>,
) {
    assert_eq!(vote_prompt(runner).0, voter);
    submit_candidate(runner, candidate, log).expect("the ballot is accepted");
}

fn submit_candidate(
    runner: &mut GameRunner,
    candidate: ObjectId,
    log: &mut Vec<GameEvent>,
) -> Result<(), engine::game::engine::EngineError> {
    let WaitingFor::VoteChoice {
        candidate_objects, ..
    } = &runner.state().waiting_for
    else {
        panic!("expected an open vote");
    };
    let candidate_index = candidate_objects
        .iter()
        .position(|id| *id == candidate)
        .expect("the candidate is listed") as u32;
    let result = runner.act(GameAction::SubmitVoteCandidate { candidate_index })?;
    log.extend(result.events);
    Ok(())
}

/// Council's Judgment cast by P0, where P1 controls Birds of Paradise and P2
/// controls Llanowar Elves. The Birds are listed first.
fn councils_judgment_board() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let (mut scenario, spell) = scenario(4, "Council's Judgment", COUNCILS_JUDGMENT);
    let birds = scenario.add_creature(P1, "Birds of Paradise", 0, 1).id();
    let elves = scenario.add_creature(P2, "Llanowar Elves", 1, 1).id();
    (scenario.build(), spell, birds, elves)
}

/// The current voter leaves with a permanent that could be voted for. It is no
/// longer offered, a submission for it is refused (CR 608.2d), and the ballot
/// already cast still names the permanent it was cast for.
#[test]
fn a_permanent_that_left_with_the_current_voter_cannot_be_voted_for() {
    let (mut runner, spell, birds, elves) = councils_judgment_board();
    let mut log = Vec::new();
    log.extend(runner.cast(spell).resolve().events().iter().cloned());
    assert_eq!(vote_candidates(&runner), (vec![birds, elves], vec![]));
    vote_for(&mut runner, P0, elves, &mut log);

    concede(&mut runner, P1, &mut log);
    assert_eq!(vote_prompt(&runner).0, P2);
    assert_eq!(vote_candidates(&runner), (vec![elves], vec![birds]));
    let offered = engine::ai_support::candidate_actions(runner.state())
        .into_iter()
        .map(|candidate| candidate.action)
        .collect::<Vec<_>>();
    assert_eq!(
        offered,
        vec![GameAction::SubmitVoteCandidate { candidate_index: 1 }]
    );
    assert!(submit_candidate(&mut runner, birds, &mut log).is_err());

    vote_for(&mut runner, P2, elves, &mut log);
    vote_for(&mut runner, P3, elves, &mut log);
    assert_eq!(runner.state().objects[&elves].zone, Zone::Exile);
    assert_eq!(stack_resolved_count(&log, spell), 1);
    assert_vote_finished(&runner);
}

/// A queued voter leaves: the prompt already open drops their permanent too.
/// Votes already cast for a permanent that left still count toward "the most
/// votes" (CR 800.4i), and it is not there to be exiled.
#[test]
fn an_open_object_vote_drops_what_a_queued_voter_took_with_them() {
    let (mut runner, spell, birds, elves) = councils_judgment_board();
    let mut log = Vec::new();
    log.extend(runner.cast(spell).resolve().events().iter().cloned());
    concede(&mut runner, P1, &mut log);
    let (subject, _, queue, _, _) = vote_prompt(&runner);
    assert_eq!((subject, queue), (P0, vec![P2, P3]));
    assert_eq!(vote_candidates(&runner), (vec![elves], vec![birds]));

    let (mut runner, spell, birds, elves) = councils_judgment_board();
    log.clear();
    log.extend(runner.cast(spell).resolve().events().iter().cloned());
    vote_for(&mut runner, P0, birds, &mut log);
    vote_for(&mut runner, P1, birds, &mut log);
    concede(&mut runner, P1, &mut log);
    vote_for(&mut runner, P2, elves, &mut log);
    concede(&mut runner, P3, &mut log);
    assert_eq!(
        vote_resolutions(&log),
        vec![tally(&[("birds of paradise", 2), ("llanowar elves", 1)])]
    );
    assert_eq!(
        runner.state().objects[&elves].zone,
        Zone::Battlefield,
        "the Elves don't have the most votes"
    );
    assert_eq!(stack_resolved_count(&log, spell), 1);
    assert_vote_finished(&runner);
}

/// Every permanent that could be voted for leaves with its owner. The voters
/// left have nothing to vote for (CR 608.2d), so the vote is finalized.
#[test]
fn an_object_vote_with_nothing_left_to_vote_for_is_finalized() {
    let (mut scenario, spell) = scenario(4, "Council's Judgment", COUNCILS_JUDGMENT);
    scenario.add_creature(P1, "Birds of Paradise", 0, 1);
    let mut runner = scenario.build();
    let mut log = Vec::new();
    log.extend(runner.cast(spell).resolve().events().iter().cloned());
    concede(&mut runner, P1, &mut log);
    assert_eq!(stack_resolved_count(&log, spell), 1);
    assert_vote_finished(&runner);
}

/// The thief of Council's Judgment leaves. "A nonland permanent you don't
/// control" is read for P0 now: P0's own creature can't be voted for any more,
/// P1's creature that the thief controlled can, and P1's vote stays where it was
/// cast.
#[test]
fn an_object_votes_candidates_follow_the_spells_controller() {
    let (mut scenario, spell) = scenario(4, "Council's Judgment", COUNCILS_JUDGMENT);
    let own = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let elves = scenario.add_creature(P2, "Llanowar Elves", 1, 1).id();
    let borrowed = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let commandeer = scenario
        .add_spell_to_hand_from_oracle(P3, "Commandeer", true, COMMANDEER)
        .id();
    let mut runner = scenario.build();
    // P3 controls P1's Hill Giant, as after resolving a control effect.
    runner
        .state_mut()
        .add_transient_continuous_effect(
            commandeer,
            P3,
            Duration::Permanent,
            TargetFilter::SpecificObject { id: borrowed },
            vec![ContinuousModification::ChangeController],
            None,
        )
        .expect("the control effect applies");
    engine::game::layers::evaluate_layers(runner.state_mut());
    let mut log = Vec::new();
    resolve_under_thief(&mut runner, spell, commandeer, P3);
    assert_eq!(vote_candidates(&runner), (vec![own, elves], vec![]));
    vote_for(&mut runner, P3, elves, &mut log);

    concede(&mut runner, P3, &mut log);
    assert_eq!(vote_prompt(&runner).0, P0);
    assert_eq!(vote_candidates(&runner), (vec![elves, borrowed], vec![own]));
    assert!(submit_candidate(&mut runner, own, &mut log).is_err());
    vote_for(&mut runner, P0, borrowed, &mut log);
    vote_for(&mut runner, P1, elves, &mut log);
    vote_for(&mut runner, P2, borrowed, &mut log);
    for exiled in [elves, borrowed] {
        assert_eq!(runner.state().objects[&exiled].zone, Zone::Exile, "tied");
    }
    assert_eq!(runner.state().objects[&own].zone, Zone::Battlefield);
    assert_eq!(stack_resolved_count(&log, spell), 1);
}

/// Grudge Keeper triggers on the stack or waiting to be put there.
fn grudge_keeper_triggers(runner: &GameRunner, keeper: ObjectId) -> usize {
    let state = runner.state();
    state
        .stack
        .iter()
        .filter(|entry| entry.source_id == keeper)
        .count()
        + state.deferred_triggers.len()
}

/// Whether `events` report any voting.
fn reports_voting(events: &[GameEvent]) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::VoteCast { .. } | GameEvent::VoteResolved { .. }
        )
    })
}

/// CR 701.38c: "whenever players finish voting" means an actual vote. Friend-or-
/// foe labels and "each opponent chooses" picks report no voting and don't
/// trigger Grudge Keeper, however they end; a vote a departure ends triggers it
/// once.
#[test]
fn only_an_actual_vote_triggers_finish_voting() {
    /// `script` answers for a voter, or has them concede with `None`.
    fn run(name: &str, oracle: &str, script: &[(PlayerId, Option<&str>)]) -> (usize, bool) {
        let (mut scenario, spell) = scenario(3, name, oracle);
        let keeper = scenario
            .add_creature_from_oracle(P1, "Grudge Keeper", 2, 1, GRUDGE_KEEPER)
            .id();
        let mut runner = scenario.build();
        let mut log = Vec::new();
        log.extend(runner.cast(spell).resolve().events().iter().cloned());
        for (player, choice) in script {
            match choice {
                Some(choice) => vote(&mut runner, *player, choice, &mut log),
                None => concede(&mut runner, *player, &mut log),
            }
        }
        assert!(
            !matches!(runner.state().waiting_for, WaitingFor::VoteChoice { .. }),
            "{name}: every ballot is in"
        );
        (
            grudge_keeper_triggers(&runner, keeper),
            reports_voting(&log),
        )
    }
    let regna = |script: &[_]| run("Regna's Sanction", REGNAS_SANCTION, script);
    assert_eq!(
        regna(&[(P0, Some("friend")), (P1, Some("friend")), (P2, None)]),
        (0, false),
        "labeling ended by a departure"
    );
    assert_eq!(
        regna(&[
            (P0, Some("friend")),
            (P1, Some("friend")),
            (P2, Some("friend"))
        ]),
        (0, false),
        "labeling ended by its last label"
    );
    let spotlight = |script: &[_]| run("Seize the Spotlight", SEIZE_THE_SPOTLIGHT, script);
    assert_eq!(
        spotlight(&[(P1, Some("fortune")), (P2, Some("fortune"))]),
        (0, false)
    );
    assert_eq!(spotlight(&[(P1, Some("fortune")), (P2, None)]), (0, false));
    let expropriate = |script: &[_]| run("Expropriate", EXPROPRIATE, script);
    assert_eq!(
        expropriate(&[(P0, Some("time")), (P1, Some("time")), (P2, None)]),
        (1, true),
        "a vote ended by a departure"
    );
    assert_eq!(
        expropriate(&[(P0, Some("time")), (P1, Some("time")), (P2, Some("time"))]),
        (1, true),
        "a vote ended by its last ballot"
    );
}

/// The only permanent anyone could vote for leaves before the first ballot.
/// Nobody voted, so nothing reports a vote and Grudge Keeper doesn't trigger
/// (CR 701.38a), and Council's Judgment still finishes, once. After one ballot
/// the same departure ends an actual vote, which triggers it once.
#[test]
fn a_vote_in_which_nobody_voted_does_not_trigger_finish_voting() {
    for cast_first in [false, true] {
        let (mut scenario, spell) = scenario(3, "Council's Judgment", COUNCILS_JUDGMENT);
        let keeper = scenario
            .add_creature_from_oracle(P0, "Grudge Keeper", 2, 1, GRUDGE_KEEPER)
            .id();
        let birds = scenario.add_creature(P1, "Birds of Paradise", 0, 1).id();
        let mut runner = scenario.build();
        let mut log = Vec::new();
        log.extend(runner.cast(spell).resolve().events().iter().cloned());
        assert_eq!(vote_candidates(&runner), (vec![birds], vec![]));
        if cast_first {
            vote_for(&mut runner, P0, birds, &mut log);
        }

        concede(&mut runner, P1, &mut log);
        assert_eq!(
            vote_resolutions(&log).len(),
            usize::from(cast_first),
            "a ballot was cast: {cast_first}"
        );
        assert_eq!(reports_voting(&log), cast_first);
        assert_eq!(
            grudge_keeper_triggers(&runner, keeper),
            usize::from(cast_first)
        );
        assert_eq!(stack_resolved_count(&log, spell), 1);
        assert!(!matches!(
            runner.state().waiting_for,
            WaitingFor::VoteChoice { .. }
        ));
    }
}

/// CR 701.38c + CR 701.38d: "While voting, you may vote an additional time"
/// gives a second vote in a vote, and no second pick in another choice.
#[test]
fn an_additional_vote_applies_to_an_actual_vote_only() {
    let votes = |name: &str, oracle: &str, first: &[(PlayerId, &str)]| {
        let (mut scenario, spell) = scenario(3, name, oracle);
        scenario.add_creature_from_oracle(P1, "Ballot Broker", 2, 3, BALLOT_BROKER);
        let mut runner = scenario.build();
        let mut log = Vec::new();
        log.extend(runner.cast(spell).resolve().events().iter().cloned());
        for (player, choice) in first {
            vote(&mut runner, *player, choice, &mut log);
        }
        let decline = GameAction::DecideOptionalEffect { accept: false };
        assert!(!engine::ai_support::legal_actions(runner.state()).contains(&decline));
        assert!(runner.act(decline).is_err());
        match runner.state().waiting_for {
            WaitingFor::VoteChoice {
                player: P1,
                remaining_votes,
                ..
            } => remaining_votes,
            ref other => panic!("expected P1's choice, got {other:?}"),
        }
    };
    assert_eq!(votes("Expropriate", EXPROPRIATE, &[(P0, "time")]), 2);
    assert_eq!(votes("Seize the Spotlight", SEIZE_THE_SPOTLIGHT, &[]), 1);
    assert_eq!(
        votes("Regna's Sanction", REGNAS_SANCTION, &[(P0, "friend")]),
        1
    );
}

/// Expropriate cast by P0 on a three-player board where `owner` owns Ballot
/// Broker and `thief` controls it with Control Magic.
fn stolen_broker_board(owner: PlayerId, thief: PlayerId) -> (GameRunner, ObjectId, Vec<GameEvent>) {
    let (mut scenario, spell) = scenario(3, "Expropriate", EXPROPRIATE);
    let broker = scenario
        .add_creature_from_oracle(owner, "Ballot Broker", 2, 3, BALLOT_BROKER)
        .id();
    let control = scenario
        .add_enchantment_from_oracle(thief, "Control Magic", CONTROL_MAGIC)
        .with_subtypes(vec!["Aura"])
        .id();
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), control, broker);
    flush_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&broker].controller,
        thief,
        "reach guard: Control Magic gives the thief Ballot Broker"
    );
    let log = runner.cast(spell).resolve().events().to_vec();
    (runner, spell, log)
}

/// The open vote prompt's voter and how many votes they still have.
fn votes_left(runner: &GameRunner) -> (PlayerId, u32) {
    match runner.state().waiting_for {
        WaitingFor::VoteChoice {
            player,
            remaining_votes,
            ..
        } => (player, remaining_votes),
        ref other => panic!("expected an open vote, got {other:?}"),
    }
}

/// P1's Ballot Broker, stolen by P2, leaves with P1 (CR 800.4a), and its static
/// ability stops applying (CR 611.3b). P2, still queued, votes once.
#[test]
fn a_queued_voter_loses_the_extra_vote_of_a_departed_permanent() {
    let (mut runner, spell, mut log) = stolen_broker_board(P1, P2);
    vote(&mut runner, P0, "time", &mut log);
    concede(&mut runner, P1, &mut log);
    assert_eq!(votes_left(&runner), (P2, 1));

    vote(&mut runner, P2, "time", &mut log);
    assert_eq!(
        vote_resolutions(&log),
        vec![tally(&[("time", 2), ("money", 0)])]
    );
    assert_expropriate_finished(&runner, &log, spell, 2);
}

/// The same departure while P2's own prompt is open. Before P2 votes, P1's
/// Ballot Broker leaves and P2 gets one vote (CR 611.3b). After P2 casts their
/// first vote, both votes belong to the same moment (CR 701.38d), so P2 keeps
/// their second vote even though P1 conceded between the two prompts.
#[test]
fn a_current_voter_loses_the_extra_vote_only_before_voting() {
    for cast_first in [false, true] {
        let (mut runner, spell, mut log) = stolen_broker_board(P1, P2);
        vote(&mut runner, P0, "time", &mut log);
        vote(&mut runner, P1, "time", &mut log);
        assert_eq!(votes_left(&runner), (P2, 2), "reach guard: two votes");
        if cast_first {
            vote(&mut runner, P2, "time", &mut log);
            concede(&mut runner, P1, &mut log);
            assert_eq!(
                votes_left(&runner),
                (P2, 1),
                "CR 701.38d: P2's second vote stays after the first is cast"
            );
            vote(&mut runner, P2, "time", &mut log);
            assert_eq!(
                vote_resolutions(&log),
                vec![tally(&[("time", 4), ("money", 0)])],
                "P0, P1 and P2 (twice) voted"
            );
            assert_expropriate_finished(&runner, &log, spell, 4);
        } else {
            concede(&mut runner, P1, &mut log);
            assert_eq!(votes_left(&runner), (P2, 1));
            vote(&mut runner, P2, "time", &mut log);
            assert_eq!(
                vote_resolutions(&log),
                vec![tally(&[("time", 3), ("money", 0)])],
                "P0, P1 and P2 voted once each"
            );
            assert_expropriate_finished(&runner, &log, spell, 3);
        }
    }
}

/// The symmetric gain case: P2 controls one Ballot Broker and P1 stole P2's
/// second with Control Magic. If P1 concedes before P2 votes, P2 regains the
/// second Ballot Broker and votes three times. If P1 concedes after P2 casts
/// their first vote, P2's two simultaneous votes are already committed
/// (CR 701.38d), so P2 casts only the one remaining vote.
#[test]
fn a_current_voter_gains_a_returned_extra_vote_only_before_voting() {
    for cast_first in [false, true] {
        let (mut scenario, spell) = scenario(3, "Expropriate", EXPROPRIATE);
        scenario.add_creature_from_oracle(P2, "Ballot Broker", 2, 3, BALLOT_BROKER);
        let stolen = scenario
            .add_creature_from_oracle(P2, "Ballot Broker", 2, 3, BALLOT_BROKER)
            .id();
        let control = scenario
            .add_enchantment_from_oracle(P1, "Control Magic", CONTROL_MAGIC)
            .with_subtypes(vec!["Aura"])
            .id();
        let mut runner = scenario.build();
        attach_to(runner.state_mut(), control, stolen);
        let mut log = runner.cast(spell).resolve().events().to_vec();

        vote(&mut runner, P0, "time", &mut log);
        vote(&mut runner, P1, "time", &mut log);
        vote(&mut runner, P1, "time", &mut log);
        assert_eq!(
            votes_left(&runner),
            (P2, 2),
            "reach guard: P2 has two votes"
        );

        if cast_first {
            vote(&mut runner, P2, "time", &mut log);
            concede(&mut runner, P1, &mut log);
            assert_eq!(
                votes_left(&runner),
                (P2, 1),
                "CR 701.38d: no extra vote is added after P2 started voting"
            );
            vote(&mut runner, P2, "time", &mut log);
            assert_eq!(
                vote_resolutions(&log),
                vec![tally(&[("time", 5), ("money", 0)])],
                "P0 (1), P1 (2) and P2 (2)"
            );
            assert_expropriate_finished(&runner, &log, spell, 5);
        } else {
            concede(&mut runner, P1, &mut log);
            assert_eq!(
                votes_left(&runner),
                (P2, 3),
                "P2 regained the second Ballot Broker before voting"
            );
            for _ in 0..3 {
                vote(&mut runner, P2, "time", &mut log);
            }
            assert_eq!(
                vote_resolutions(&log),
                vec![tally(&[("time", 6), ("money", 0)])],
                "P0 (1), P1 (2) and P2 (3)"
            );
            assert_expropriate_finished(&runner, &log, spell, 6);
        }
    }
}

/// CR 701.38d + CR 608.2d: on Council's Judgment with Ballot Broker, a player's
/// multiple votes happen at the same time. If P1 concedes after P2 has cast the
/// first of two votes for P1's Birds of Paradise, P2's second prompt still offers
/// Birds so P2 can cast both votes for it (3-1, Ballot Broker stays). If P1
/// concedes before P2 casts their first vote, Birds is withdrawn and P2 cannot
/// select it.
#[test]
fn a_simultaneous_object_vote_keeps_its_candidates_after_the_first_ballot() {
    for cast_first in [false, true] {
        let (mut scenario, spell) = scenario(3, "Council's Judgment", COUNCILS_JUDGMENT);
        let birds = scenario.add_creature(P1, "Birds of Paradise", 0, 1).id();
        let broker = scenario
            .add_creature_from_oracle(P2, "Ballot Broker", 2, 3, BALLOT_BROKER)
            .id();
        let mut runner = scenario.build();
        let mut log = runner.cast(spell).resolve().events().to_vec();

        vote_for(&mut runner, P0, birds, &mut log);
        vote_for(&mut runner, P1, broker, &mut log);
        assert_eq!(
            votes_left(&runner),
            (P2, 2),
            "reach guard: P2 has two votes"
        );
        assert_eq!(vote_candidates(&runner), (vec![birds, broker], vec![]));

        if cast_first {
            vote_for(&mut runner, P2, birds, &mut log);
            assert_eq!(votes_left(&runner), (P2, 1), "reach guard: one vote left");
            concede(&mut runner, P1, &mut log);
            assert_eq!(
                votes_left(&runner),
                (P2, 1),
                "CR 701.38d: P2 keeps their second simultaneous vote"
            );
            assert_eq!(
                vote_candidates(&runner),
                (vec![birds, broker], vec![]),
                "CR 701.38d: Birds stays offered for P2's second simultaneous vote"
            );
            let offered = engine::ai_support::candidate_actions(runner.state())
                .into_iter()
                .map(|candidate| candidate.action)
                .collect::<Vec<_>>();
            assert_eq!(
                offered,
                vec![
                    GameAction::SubmitVoteCandidate { candidate_index: 0 },
                    GameAction::SubmitVoteCandidate { candidate_index: 1 },
                    GameAction::DecideOptionalEffect { accept: false },
                ]
            );
            vote_for(&mut runner, P2, birds, &mut log);
            assert_eq!(
                vote_resolutions(&log),
                vec![tally(&[("birds of paradise", 3), ("ballot broker", 1)])],
                "P0 and P2 (twice) voted for Birds; P1 voted for Broker"
            );
            assert_eq!(
                runner.state().objects[&broker].zone,
                Zone::Battlefield,
                "Birds won 3-1, so Ballot Broker stays on the battlefield"
            );
            assert_eq!(stack_resolved_count(&log, spell), 1);
            assert_vote_finished(&runner);
        } else {
            concede(&mut runner, P1, &mut log);
            assert_eq!(votes_left(&runner), (P2, 2));
            assert_eq!(
                vote_candidates(&runner),
                (vec![broker], vec![birds]),
                "CR 608.2d: Birds is withdrawn before P2 starts voting"
            );
            assert!(
                submit_candidate(&mut runner, birds, &mut log).is_err(),
                "CR 608.2d: a voter starting after the departure cannot select Birds"
            );
            vote_for(&mut runner, P2, broker, &mut log);
            vote_for(&mut runner, P2, broker, &mut log);
            assert_eq!(
                vote_resolutions(&log),
                vec![tally(&[("birds of paradise", 1), ("ballot broker", 3)])]
            );
            assert_eq!(
                runner.state().objects[&broker].zone,
                Zone::Exile,
                "Broker won 3-1 and is exiled"
            );
            assert_eq!(stack_resolved_count(&log, spell), 1);
            assert_vote_finished(&runner);
        }
    }
}

/// Sibling 4-player path: P1 concedes between P2's two simultaneous Council's
/// Judgment ballots while P3 is still queued after P2. P2 still sees Birds for
/// their second vote (CR 701.38d), and once P2 finishes, the refresh on advancing
/// to P3 withdraws Birds so P3 cannot select it (CR 608.2d).
#[test]
fn a_later_voter_cannot_select_a_candidate_that_left_during_an_earlier_double_vote() {
    let (mut scenario, spell) = scenario(4, "Council's Judgment", COUNCILS_JUDGMENT);
    let birds = scenario.add_creature(P1, "Birds of Paradise", 0, 1).id();
    let broker = scenario
        .add_creature_from_oracle(P2, "Ballot Broker", 2, 3, BALLOT_BROKER)
        .id();
    let elves = scenario.add_creature(P3, "Llanowar Elves", 1, 1).id();
    let mut runner = scenario.build();
    let mut log = runner.cast(spell).resolve().events().to_vec();

    vote_for(&mut runner, P0, birds, &mut log);
    vote_for(&mut runner, P1, broker, &mut log);
    vote_for(&mut runner, P2, birds, &mut log);
    assert_eq!(votes_left(&runner), (P2, 1));

    concede(&mut runner, P1, &mut log);
    assert_eq!(votes_left(&runner), (P2, 1));
    assert_eq!(
        vote_candidates(&runner),
        (vec![birds, broker, elves], vec![])
    );

    vote_for(&mut runner, P2, birds, &mut log);
    assert_eq!(votes_left(&runner), (P3, 1));
    assert_eq!(
        vote_candidates(&runner),
        (vec![broker, elves], vec![birds]),
        "CR 608.2d: advancing to P3 withdraws Birds"
    );
    assert!(
        submit_candidate(&mut runner, birds, &mut log).is_err(),
        "CR 608.2d: P3 cannot vote for the departed Birds"
    );
    vote_for(&mut runner, P3, broker, &mut log);
    assert_eq!(
        vote_resolutions(&log),
        vec![tally(&[
            ("birds of paradise", 3),
            ("ballot broker", 2),
            ("llanowar elves", 0),
        ])]
    );
    assert_eq!(runner.state().objects[&broker].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&elves].zone, Zone::Battlefield);
    assert_eq!(stack_resolved_count(&log, spell), 1);
    assert_vote_finished(&runner);
}

/// Sibling controller-handoff path: P1 stole Council's Judgment with Commandeer
/// and P3's Hill Giant with Control Magic, then concedes between P2's two
/// simultaneous votes. While P2 finishes voting, P0's Grizzly Bears remains
/// offered and Hill Giant is not yet added (CR 701.38d). When voting advances to
/// P3 under P0's restored control of Council's Judgment, Bears is withdrawn and
/// Hill Giant becomes eligible (CR 109.5 + CR 608.2d).
#[test]
fn a_controller_change_mid_double_vote_updates_candidates_for_the_next_voter() {
    let (mut scenario, spell) = scenario(4, "Council's Judgment", COUNCILS_JUDGMENT);
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let broker = scenario
        .add_creature_from_oracle(P2, "Ballot Broker", 2, 3, BALLOT_BROKER)
        .id();
    let elves = scenario.add_creature(P3, "Llanowar Elves", 1, 1).id();
    let borrowed = scenario.add_creature(P3, "Hill Giant", 3, 3).id();
    let control = scenario
        .add_enchantment_from_oracle(P1, "Control Magic", CONTROL_MAGIC)
        .with_subtypes(vec!["Aura"])
        .id();
    let commandeer = scenario
        .add_spell_to_hand_from_oracle(P1, "Commandeer", true, COMMANDEER)
        .id();
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), control, borrowed);
    let mut log = Vec::new();
    resolve_under_thief(&mut runner, spell, commandeer, P1);
    assert_eq!(
        vote_candidates(&runner),
        (vec![bears, broker, elves], vec![])
    );

    vote_for(&mut runner, P1, bears, &mut log);
    vote_for(&mut runner, P2, bears, &mut log);
    assert_eq!(votes_left(&runner), (P2, 1));

    concede(&mut runner, P1, &mut log);
    assert_eq!(votes_left(&runner), (P2, 1));
    assert_eq!(
        vote_candidates(&runner),
        (vec![bears, broker, elves], vec![]),
        "CR 701.38d: P2's simultaneous vote keeps its candidate pool frozen"
    );
    vote_for(&mut runner, P2, bears, &mut log);

    assert_eq!(votes_left(&runner), (P3, 1));
    assert_eq!(
        vote_candidates(&runner),
        (vec![broker, elves, borrowed], vec![bears]),
        "CR 109.5 + CR 608.2d: advancing to P3 withdraws P0's Bears and adds P3's returned Hill Giant"
    );
    assert!(submit_candidate(&mut runner, bears, &mut log).is_err());
    vote_for(&mut runner, P3, borrowed, &mut log);
    vote_for(&mut runner, P0, elves, &mut log);
    assert_eq!(
        vote_resolutions(&log),
        vec![tally(&[
            ("grizzly bears", 3),
            ("ballot broker", 0),
            ("llanowar elves", 1),
            ("hill giant", 1),
        ])]
    );
    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&broker].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&elves].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&borrowed].zone, Zone::Battlefield);
    assert_eq!(stack_resolved_count(&log, spell), 1);
    assert_vote_finished(&runner);
}

/// Sibling empty-pool path: P1 owns both Birds of Paradise and Ballot Broker
/// (which P2 borrowed with Turn Against), and P3 has no nonland permanents. P1
/// concedes between P2's two simultaneous Council's Judgment votes. P2 still
/// casts their second vote for Birds (CR 701.38d), then advancing to P3 refreshes
/// the pool, finds no eligible permanents left (CR 608.2d), and finalizes the
/// vote without prompting P3.
#[test]
fn advancing_after_a_double_vote_finalizes_when_no_candidate_remains() {
    let (mut scenario, spell) = scenario(4, "Council's Judgment", COUNCILS_JUDGMENT);
    let birds = scenario.add_creature(P1, "Birds of Paradise", 0, 1).id();
    let broker = scenario
        .add_creature_from_oracle(P1, "Ballot Broker", 2, 3, BALLOT_BROKER)
        .id();
    let turn_against = scenario
        .add_spell_to_hand_from_oracle(P2, "Turn Against", true, TURN_AGAINST)
        .id();
    let mut runner = scenario.build();
    // P2 borrows P1's Ballot Broker with Turn Against before P0 casts Council's Judgment.
    while runner.state().waiting_for != (WaitingFor::Priority { player: P2 }) {
        runner
            .act(GameAction::PassPriority)
            .expect("players pass priority to P2");
    }
    runner.cast(turn_against).target_object(broker).resolve();
    assert_eq!(
        runner.state().objects[&broker].controller,
        P2,
        "reach guard: P2 controls P1's Ballot Broker"
    );

    let mut log = runner.cast(spell).resolve().events().to_vec();
    assert_eq!(vote_candidates(&runner), (vec![birds, broker], vec![]));

    vote_for(&mut runner, P0, birds, &mut log);
    vote_for(&mut runner, P1, broker, &mut log);
    assert_eq!(
        votes_left(&runner),
        (P2, 2),
        "reach guard: P2 has two votes"
    );

    vote_for(&mut runner, P2, birds, &mut log);
    assert_eq!(votes_left(&runner), (P2, 1));

    concede(&mut runner, P1, &mut log);
    assert_eq!(
        votes_left(&runner),
        (P2, 1),
        "CR 701.38d: P2 keeps their second simultaneous vote even though Broker left with P1"
    );
    assert_eq!(
        vote_candidates(&runner),
        (vec![birds, broker], vec![]),
        "CR 701.38d: P2's simultaneous vote keeps its candidate pool"
    );
    vote_for(&mut runner, P2, birds, &mut log);

    assert_eq!(
        vote_resolutions(&log),
        vec![tally(&[("birds of paradise", 3), ("ballot broker", 1)])]
    );
    assert_eq!(stack_resolved_count(&log, spell), 1);
    assert_vote_finished(&runner);
}

/// If the current voter themselves leaves after casting their first of two
/// votes, their cast ballot stands (CR 800.4i) and they are not prompted for
/// the second (CR 800.4a).
#[test]
fn a_current_voter_who_leaves_mid_double_vote_is_not_prompted_again() {
    let (mut scenario, spell) = scenario(3, "Expropriate", EXPROPRIATE);
    scenario.add_creature_from_oracle(P1, "Ballot Broker", 2, 3, BALLOT_BROKER);
    let mut runner = scenario.build();
    let mut log = runner.cast(spell).resolve().events().to_vec();

    vote(&mut runner, P0, "time", &mut log);
    assert_eq!(
        votes_left(&runner),
        (P1, 2),
        "reach guard: P1 has two votes"
    );
    vote(&mut runner, P1, "time", &mut log);
    assert_eq!(votes_left(&runner), (P1, 1), "reach guard: one vote left");

    concede(&mut runner, P1, &mut log);
    assert_eq!(
        votes_left(&runner),
        (P2, 1),
        "CR 800.4a: departed P1 is not prompted for the second vote"
    );
    vote(&mut runner, P2, "time", &mut log);
    assert_eq!(
        vote_resolutions(&log),
        vec![tally(&[("time", 3), ("money", 0)])],
        "P0, P1's first cast vote, and P2"
    );
    assert_expropriate_finished(&runner, &log, spell, 3);
}

/// The other way around: P1 stole P2's Ballot Broker. Control Magic leaves with
/// P1, so P2 controls Ballot Broker again when their turn to vote comes.
#[test]
fn a_queued_voter_gains_the_extra_vote_of_a_returned_permanent() {
    let (mut runner, spell, mut log) = stolen_broker_board(P2, P1);
    vote(&mut runner, P0, "time", &mut log);
    assert_eq!(votes_left(&runner), (P1, 2), "reach guard: two votes");
    concede(&mut runner, P1, &mut log);
    assert_eq!(votes_left(&runner), (P2, 2));

    vote(&mut runner, P2, "time", &mut log);
    vote(&mut runner, P2, "time", &mut log);
    assert_eq!(
        vote_resolutions(&log),
        vec![tally(&[("time", 3), ("money", 0)])]
    );
    assert_expropriate_finished(&runner, &log, spell, 3);
}

/// P1 controls a Humility P2 owns (played with Praetor's Grasp, so no control
/// effect ends). It is exiled last when P1 leaves (CR 800.4a), and P2's Ballot
/// Broker has its ability back when P2's votes are counted (CR 613.1f).
#[test]
fn votes_are_counted_on_the_board_the_departure_leaves_behind() {
    let (mut scenario, spell) = scenario(3, "Expropriate", EXPROPRIATE);
    scenario.add_creature_from_oracle(P2, "Ballot Broker", 2, 3, BALLOT_BROKER);
    let humility = scenario
        .add_enchantment_from_oracle(P2, "Humility", HUMILITY)
        .id();
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        let object = state.objects.get_mut(&humility).expect("Humility exists");
        object.base_controller = Some(P1);
        object.controller = P1;
        state.layers_dirty.mark_full();
        flush_layers(state);
    }
    let mut log = runner.cast(spell).resolve().events().to_vec();
    let WaitingFor::VoteChoice {
        ref remaining_voters,
        ..
    } = runner.state().waiting_for
    else {
        panic!("expected an open vote");
    };
    assert_eq!(
        remaining_voters,
        &vec![(P1, 1), (P2, 1)],
        "reach guard: Humility removes Ballot Broker's ability"
    );

    vote(&mut runner, P0, "time", &mut log);
    concede(&mut runner, P1, &mut log);
    assert_eq!(runner.state().objects[&humility].zone, Zone::Exile);
    assert_eq!(votes_left(&runner), (P2, 2));
}

/// "Each opponent chooses" asks opponents of the spell's controller in APNAP
/// order starting with the active player (CR 101.4 + CR 109.5). On P2's turn,
/// P0 casts Seize the Spotlight via Leyline of Anticipation (CR 609.4 + CR
/// 702.8a) and P1 takes it with Commandeer, so P2, P3 and P0 choose in that order. When P1
/// leaves, the spell is P0's again (CR 800.4a): P0 is no longer an opponent
/// and isn't asked, whether P0 is still queued or is choosing right then.
#[test]
fn a_player_who_becomes_the_controller_is_not_asked_as_an_opponent() {
    for asked_already in [false, true] {
        let (mut scenario, spell) = scenario(4, "Seize the Spotlight", SEIZE_THE_SPOTLIGHT);
        scenario.add_enchantment_from_oracle(
            P0,
            "Leyline of Anticipation",
            LEYLINE_OF_ANTICIPATION,
        );
        let commandeer = scenario
            .add_spell_to_hand_from_oracle(P1, "Commandeer", true, COMMANDEER)
            .id();
        let mut runner = scenario.build();
        {
            let state = runner.state_mut();
            state.active_player = P2;
            state.priority_player = P2;
            state.waiting_for = WaitingFor::Priority { player: P2 };
        }
        while runner.state().waiting_for != (WaitingFor::Priority { player: P0 }) {
            runner
                .act(GameAction::PassPriority)
                .expect("P2 and P3 pass priority to P0");
        }
        let mut log = Vec::new();
        resolve_under_thief(&mut runner, spell, commandeer, P1);
        let (subject, _, queue, _, _) = vote_prompt(&runner);
        assert_eq!((subject, queue), (P2, vec![P3, P0]));

        if asked_already {
            vote(&mut runner, P2, "fortune", &mut log);
            vote(&mut runner, P3, "fortune", &mut log);
            assert_eq!(vote_prompt(&runner).0, P0, "reach guard: P0 is asked");
            concede(&mut runner, P1, &mut log);
        } else {
            concede(&mut runner, P1, &mut log);
            let (subject, _, queue, _, _) = vote_prompt(&runner);
            assert_eq!((subject, queue), (P2, vec![P3]));
            vote(&mut runner, P2, "fortune", &mut log);
            vote(&mut runner, P3, "fortune", &mut log);
        }
        assert_vote_finished(&runner);
        assert_eq!(stack_resolved_count(&log, spell), 1);
        assert_eq!(
            runner
                .state()
                .last_vote_ballots
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            vec![(P2, FORTUNE), (P3, FORTUNE)],
            "only P2 and P3 chose"
        );
    }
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
    let waiting_ballots: Vec<PlayerId> = runner
        .state()
        .resolution_stack
        .iter()
        .filter_map(|frame| match frame {
            ResolutionFrame::VoteBallot(ballots) => Some(ballots.remaining_voters.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(
        waiting_ballots,
        vec![P2],
        "P2's cast ballot is still waiting"
    );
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

/// Every form a game is saved or sent in.
fn saves(runner: &GameRunner) -> [serde_json::Value; 3] {
    let state = runner.state();
    [
        serde_json::to_value(PersistedGameState::capture(state.clone())),
        serde_json::to_value(PersistedGameState::Raw(Box::new(state.clone()))),
        serde_json::to_value(state),
    ]
    .map(|save| save.expect("the game serializes"))
}

/// Read `save` back both as a saved game and, when it isn't a trusted envelope,
/// as a bare state.
fn restore(save: &serde_json::Value) -> Result<GameState, String> {
    let restored = serde_json::from_value::<PersistedGameState>(save.clone())
        .map_err(|error| error.to_string())
        .and_then(|persisted| {
            persisted
                .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
                .map_err(|error| error.to_string())?
                .finalize_after_rehydration(|_| Ok(()))
                .map_err(|error| error.to_string())
        });
    if save.get("state").is_none() && save.get("resolution_state_version").is_none() {
        let bare = serde_json::from_value::<GameState>(save.clone());
        assert_eq!(bare.is_ok(), restored.is_ok(), "both readers agree");
    }
    restored
}

/// Remove `fields` from every value tagged `tag`, as a build without them wrote
/// it. Returns how many values lost one.
fn strip(value: &mut serde_json::Value, tag: &str, fields: &[&str]) -> usize {
    let tagged = value["type"] == tag;
    match value {
        serde_json::Value::Object(object) => {
            let mut stripped = 0;
            if let Some(data) = object
                .get_mut("data")
                .and_then(serde_json::Value::as_object_mut)
                .filter(|_| tagged)
            {
                let before = data.len();
                data.retain(|key, _| !fields.contains(&key.as_str()));
                stripped += usize::from(data.len() < before);
            }
            stripped
                + object
                    .values_mut()
                    .map(|child| strip(child, tag, fields))
                    .sum::<usize>()
        }
        serde_json::Value::Array(items) => {
            items.iter_mut().map(|item| strip(item, tag, fields)).sum()
        }
        _ => 0,
    }
}

const VOTE_FIELDS: &[&str] = &["voter_scope", "candidate_filter", "withdrawn_candidates"];
const OPEN_VOTE_REFUSAL: &str = "RESTORE_INCOMPATIBLE_OPEN_VOTE: legacy open vote snapshot";

/// Expropriate's voting is over and P1's money ballot is being carried out.
fn open_ballot_board() -> GameRunner {
    let (mut scenario, spell) = scenario(3, "Expropriate", EXPROPRIATE);
    scenario.add_creature(P1, "Grizzly Bears", 2, 2);
    let mut runner = scenario.build();
    runner.cast(spell).resolve();
    for (voter, choice) in [(P0, "time"), (P1, "money"), (P2, "time")] {
        vote(&mut runner, voter, choice, &mut Vec::new());
    }
    permanent_choice(&runner);
    runner
}

/// A save an older build took during a vote doesn't record what a departure needs:
/// what may be voted for (CR 608.2d), whether it is a vote at all (CR 701.38c), or
/// whose ballot is being carried out (CR 800.4g). Every such save is refused, and
/// the same position saved by this build restores.
#[test]
fn a_save_an_older_build_took_during_a_vote_is_refused() {
    let (mut object_vote, spell, _, elves) = councils_judgment_board();
    object_vote.cast(spell).resolve();
    vote_for(&mut object_vote, P0, elves, &mut Vec::new());

    let (mut named_vote, spell) = board(3, "Expropriate", EXPROPRIATE);
    named_vote.cast(spell).resolve();

    let (mut labels, spell, _) = regnas_sanction_board();
    labels.cast(spell).resolve();

    let ballot = open_ballot_board();

    for (name, runner, tag, fields) in [
        ("object vote", &object_vote, "VoteChoice", VOTE_FIELDS),
        (
            "object vote without its filter",
            &object_vote,
            "VoteChoice",
            &["candidate_filter"],
        ),
        ("named vote", &named_vote, "VoteChoice", VOTE_FIELDS),
        ("friend or foe", &labels, "VoteChoice", VOTE_FIELDS),
        ("open ballot", &ballot, "VoteBallot", &["current_voter"]),
    ] {
        for mut save in saves(runner) {
            restore(&save).unwrap_or_else(|error| panic!("{name}: a current save: {error}"));
            assert!(strip(&mut save, tag, fields) > 0, "{name}");
            let error = restore(&save).expect_err(name);
            assert!(error.contains(OPEN_VOTE_REFUSAL), "{name}: {error}");
        }
    }
}

#[test]
fn v31_individual_ballot_restores_with_empty_ledger_and_slots() {
    let [_, mut save, _] = saves(&open_ballot_board());
    save["resolution_state_version"] = 31.into();
    assert!(strip(&mut save, "VoteBallot", &["ballots", "remaining_slots"]) > 0);
    let restored = restore(&save).expect("v31 recorded the individual voter");
    let ballot = restored
        .resolution_stack
        .iter()
        .find_map(|frame| match frame {
            ResolutionFrame::VoteBallot(ballot) => Some(ballot),
            ResolutionFrame::UnlessCompletion(_)
            | ResolutionFrame::AbilityContinuation(_)
            | ResolutionFrame::RepeatFor(_)
            | ResolutionFrame::RepeatUntil(_)
            | ResolutionFrame::RepeatedOptionalPayment(_)
            | ResolutionFrame::ChangeZone(_)
            | ResolutionFrame::BatchDelivery(_)
            | ResolutionFrame::CounterMoves(_)
            | ResolutionFrame::CounterRemovals(_)
            | ResolutionFrame::CounterAdditions(_)
            | ResolutionFrame::CopyToken(_)
            | ResolutionFrame::DebugCardEntries(_)
            | ResolutionFrame::EachPlayerCopyChosen(_)
            | ResolutionFrame::ChooseOneOf(_)
            | ResolutionFrame::PerPlayerZoneChoice(_)
            | ResolutionFrame::PerCategoryZoneChoice(_)
            | ResolutionFrame::OptionalEffect(_)
            | ResolutionFrame::CoinFlip(_)
            | ResolutionFrame::DieRoll(_)
            | ResolutionFrame::Proliferate(_)
            | ResolutionFrame::MultiDraw(_)
            | ResolutionFrame::Discard(_)
            | ResolutionFrame::ConniveReentry(_)
            | ResolutionFrame::LifeTotalAssignment(_)
            | ResolutionFrame::SpellResolution(_)
            | ResolutionFrame::MutateMerge(_)
            | ResolutionFrame::CipherEncode(_)
            | ResolutionFrame::EntryAttackSeat(_)
            | ResolutionFrame::PostReplacement(_) => None,
        })
        .expect("P1's ballot remains open");
    assert_eq!(ballot.current_voter, Some(P1));
    assert!(ballot.ballots.is_empty());
    assert!(ballot.remaining_slots.is_empty());
    permanent_choice(&GameRunner::from_state(restored));
}

#[test]
fn v31_open_ballot_without_an_individual_voter_is_refused() {
    let [_, mut save, _] = saves(&open_ballot_board());
    save["resolution_state_version"] = 31.into();
    assert!(strip(&mut save, "VoteBallot", &["ballots", "remaining_slots"]) > 0);
    let frame = save["resolution_frames"]["frames"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|frame| frame["type"] == "VoteBallot")
        .unwrap();
    frame["data"]["current_voter"] = serde_json::Value::Null;
    assert!(restore(&save).unwrap_err().contains(OPEN_VOTE_REFUSAL));
    assert!(strip(&mut save, "VoteBallot", &["current_voter"]) > 0);
    assert!(restore(&save).unwrap_err().contains(OPEN_VOTE_REFUSAL));
}

/// The resolution wire's first version kept the ballot being carried out in a
/// field of its own, not in a typed frame. Saved without its voter it is refused
/// too, by the reader of that version, for a save that declares the version and
/// for one that predates the declaration.
#[test]
fn a_version_1_save_with_an_open_ballot_needs_its_voter() {
    let runner = open_ballot_board();
    let mut v1 = serde_json::to_value(runner.state()).expect("the game serializes");
    let ballot = v1
        .as_object_mut()
        .and_then(|state| state.remove("resolution_stack"))
        .and_then(|stack| {
            stack["frames"]
                .as_array()?
                .iter()
                .find(|frame| frame["type"] == "VoteBallot")
                .map(|frame| frame["data"].clone())
        })
        .expect("the ballot is open");
    v1["pending_vote_ballot_iteration"] = ballot;

    for version in [Some(1), None] {
        let mut save = v1.clone();
        if let Some(version) = version {
            save["resolution_state_version"] = version.into();
        }
        let read = |save: &serde_json::Value| {
            serde_json::from_value::<PersistedGameState>(save.clone())
                .map_err(|error| error.to_string())
        };
        read(&save).unwrap_or_else(|error| panic!("{version:?} with its voter: {error}"));
        save["pending_vote_ballot_iteration"]
            .as_object_mut()
            .expect("the ballot is an object")
            .remove("current_voter")
            .expect("reach guard: this build records the voter");
        let error = read(&save).map(|_| ()).expect_err("no voter");
        assert!(error.contains(OPEN_VOTE_REFUSAL), "{version:?}: {error}");
    }
}

/// An object vote saved by this build and restored withdraws what leaves with a
/// departed player, exactly like one that was never saved.
#[test]
fn a_restored_object_vote_withdraws_what_a_departed_player_owned() {
    let (mut runner, spell, birds, elves) = councils_judgment_board();
    runner.cast(spell).resolve();
    vote_for(&mut runner, P0, elves, &mut Vec::new());
    for kept in [0, 1] {
        let [mut damaged, _, _] = saves(&runner);
        let candidates = &mut damaged["state"]["waiting_for"]["data"]["candidate_objects"];
        candidates.as_array_mut().unwrap().truncate(kept);
        let error = restore(&damaged).expect_err("a candidate is missing");
        assert!(error.contains("open vote cannot be restored"), "{error}");
    }
    for save in saves(&runner) {
        let mut restored = GameRunner::from_state(restore(&save).expect("a current save restores"));
        let mut log = Vec::new();
        concede(&mut restored, P1, &mut log);
        assert_eq!(vote_candidates(&restored), (vec![elves], vec![birds]));
        assert!(submit_candidate(&mut restored, birds, &mut log).is_err());
        vote_for(&mut restored, P2, elves, &mut log);
        vote_for(&mut restored, P3, elves, &mut log);
        assert_eq!(restored.state().objects[&elves].zone, Zone::Exile);
        assert_vote_finished(&restored);
    }
}

/// The election of a substitute labeler holds the open round. Saved and restored,
/// it still hands the remaining labels to the player elected.
#[test]
fn a_restored_labeler_election_still_holds_the_round() {
    let (mut runner, spell, _) = regnas_sanction_board();
    runner.cast(spell).resolve();
    vote(&mut runner, P0, "friend", &mut Vec::new());
    concede(&mut runner, P0, &mut Vec::new());
    assert_eq!(substitute_election(&runner), (P1, vec![P1, P2, P3]));
    let [mut damaged, _, _] = saves(&runner);
    damaged["state"]["waiting_for"]["data"]["suspended_vote"]["ballots"][0][1] = 2.into();
    let error = restore(&damaged).expect_err("the label names no choice");
    assert!(error.contains("open vote cannot be restored"), "{error}");
    for save in saves(&runner) {
        let mut restored = GameRunner::from_state(restore(&save).expect("a current save restores"));
        assert_eq!(restored.state().waiting_for, runner.state().waiting_for);
        elect(&mut restored, P3, &mut Vec::new());
        let (subject, labeler, queue, tallies, _) = vote_prompt(&restored);
        assert_eq!((subject, labeler, queue), (P1, P3, vec![P2, P3]));
        assert_eq!(tallies, vec![1, 0], "the label already made is kept");
    }
}

/// The journal keeps the prompts of a vote that is over. They ask nobody
/// anything, so a save an older build took after the vote still restores.
#[test]
fn a_save_an_older_build_took_after_a_vote_restores() {
    let (mut runner, spell, _, elves) = councils_judgment_board();
    runner.cast(spell).resolve();
    for voter in [P0, P1, P2, P3] {
        vote_for(&mut runner, voter, elves, &mut Vec::new());
    }
    assert_vote_finished(&runner);
    for mut save in saves(&runner) {
        assert!(
            strip(&mut save, "VoteChoice", VOTE_FIELDS) > 0,
            "reach guard: the journal still holds the vote's prompts"
        );
        restore(&save).expect("nothing is left to vote on");
    }
}
