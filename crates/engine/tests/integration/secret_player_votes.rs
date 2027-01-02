use crate::support::{
    assert_complete, draw_order, draws, pass_until_prompt, pick_drawer, restore, save,
};
use engine::game::combat::AttackTarget;
use engine::game::engine::apply;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::filter_state_for_viewer;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{PersistedRestoreError, WaitingFor, ZoneOpponentChooserPurpose};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);
const NAME: &str = "Círdan the Shipwright";
const CIRDAN: &str = "Vigilance\nSecret council — Whenever Círdan enters or attacks, each player secretly votes for a player, then those votes are revealed. Each player draws a card for each vote they received. Each player who received no votes may put a permanent card from their hand onto the battlefield.";
const TIVIT: &str = "Flying, ward {3}\nCouncil's dilemma — Whenever Tivit enters or deals combat damage to a player, starting with you, each player votes for evidence or bribery. For each evidence vote, investigate. For each bribery vote, create a Treasure token.\nWhile voting, you may vote an additional time. (The votes can be for different choices or for the same choice.)";
const KEEPER: &str = "Whenever players finish voting, each opponent who voted for a choice you didn't vote for loses 2 life.";
const TRUTH: &str = "Secret council — Each player secretly votes for truth or consequences, then those votes are revealed. You draw cards equal to the number of truth votes. Then choose an opponent at random. Truth or Consequences deals 3 damage to that player for each consequences vote.";
const SWORDS: &str = "Exile target creature. Its controller gains life equal to its power.";
const LEYLINE: &str = "If this card is in your opening hand, you may begin the game with it on the battlefield.\nYou may cast spells as though they had flash.";
const BREEDING_POOL: &str = "({T}: Add {G} or {U}.)\nAs this land enters, you may pay 2 life. If you don't, it enters tapped.";
const IMP: &str = "Flying\nWhenever this creature deals combat damage to a creature, destroy that creature.\nDredge 5 (If you would draw a card, you may mill five cards instead. If you do, return this card from your graveyard to your hand.)";

fn board(n: u8) -> GameScenario {
    let mut s = GameScenario::new_n_player(n, 42);
    s.at_phase(Phase::PreCombatMain);
    for p in (0..n).map(PlayerId) {
        s.add_land_to_hand(p, "Forest");
        s.add_land_to_hand(p, "Plains");
        for _ in 0..10 {
            s.add_land_to_library_top(p, "Island");
        }
    }
    s
}

fn in_hand(s: &mut GameScenario, p: PlayerId) -> ObjectId {
    s.add_creature_to_hand_from_oracle(p, NAME, 3, 4, CIRDAN)
        .id()
}

fn enter(mut s: GameScenario) -> GameRunner {
    let id = in_hand(&mut s, P0);
    let mut r = s.build();
    r.cast(id).commit();
    pass_until_prompt(&mut r);
    r
}

fn ballots(events: &[GameEvent]) -> Vec<(PlayerId, &str)> {
    events
        .iter()
        .filter_map(|e| match e {
            GameEvent::VoteCast { voter, choice, .. } => Some((*voter, choice.as_str())),
            _ => None,
        })
        .collect()
}

fn vote(r: &mut GameRunner, p: PlayerId, index: u32) -> Vec<GameEvent> {
    assert!(
        matches!(r.state().waiting_for, WaitingFor::VoteChoice { player, .. } if player == p),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::SubmitVoteCandidate {
        candidate_index: index,
    })
    .unwrap()
    .events
}

fn concede(r: &mut GameRunner, p: PlayerId) -> Vec<GameEvent> {
    apply(r.state_mut(), p, GameAction::Concede { player_id: p })
        .unwrap()
        .events
}

fn offer(r: &GameRunner, p: PlayerId) {
    assert!(
        matches!(r.state().waiting_for, WaitingFor::OptionalEffectChoice { player, .. } if player == p),
        "{:?}",
        r.state().waiting_for
    );
}

fn decide(r: &mut GameRunner, p: PlayerId, accept: bool) {
    offer(r, p);
    let card = r.state().players[p.0 as usize].hand[0];
    r.act(GameAction::DecideOptionalEffect { accept }).unwrap();
    if accept {
        assert!(
            matches!(&r.state().waiting_for, WaitingFor::EffectZoneChoice { player, cards, .. } if *player == p && cards.contains(&card))
        );
        r.act(GameAction::SelectCards { cards: vec![card] })
            .unwrap();
    }
    let destination = if accept {
        Zone::Battlefield
    } else {
        Zone::Hand
    };
    assert_eq!(r.state().objects[&card].zone, destination);
    assert_eq!(r.state().objects[&card].controller, p);
}

fn assert_reveal(events: &[GameEvent], expected: &[(&str, u32)]) -> usize {
    let mut reveals = events.iter().enumerate().filter_map(|(index, event)| {
        if let GameEvent::VoteResolved { tallies, .. } = event {
            Some((index, tallies))
        } else {
            None
        }
    });
    let (index, tallies) = reveals.next().expect("missing vote reveal");
    assert!(reveals.next().is_none(), "duplicate vote reveal");
    assert_eq!(
        tallies
            .iter()
            .map(|(name, count)| (name.as_str(), *count))
            .collect::<Vec<_>>(),
        expected
    );
    assert!(
        draws(&events[..index]).is_empty(),
        "revealed before any draw"
    );
    index
}

fn legal(r: &GameRunner) -> Vec<u32> {
    engine::ai_support::legal_actions(r.state())
        .into_iter()
        .filter_map(|a| {
            if let GameAction::SubmitVoteCandidate { candidate_index } = a {
                Some(candidate_index)
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn secret_ballots_reveal_assignments_and_pay_recipients() {
    for (a, c) in [(1, 0), (0, 1)] {
        let mut r = enter(board(3));
        let WaitingFor::VoteChoice {
            candidate_players, ..
        } = &r.state().waiting_for
        else {
            panic!("missing player vote")
        };
        assert_eq!(
            candidate_players.iter().copied().collect::<Vec<_>>(),
            [P0, P1, P2]
        );
        assert_eq!(legal(&r), [0, 1, 2]);
        let by_name = r.act(GameAction::ChooseOption {
            choice: "Player 1".into(),
        });
        assert!(by_name
            .unwrap_err()
            .to_string()
            .contains("require SubmitVoteCandidate"));
        assert!(r
            .act(GameAction::SubmitVoteCandidate { candidate_index: 3 })
            .is_err());
        for (p, index) in [(P0, a), (P1, 1)] {
            let events = vote(&mut r, p, index);
            assert!(!events.iter().any(|e| matches!(
                e,
                GameEvent::VoteCast { .. } | GameEvent::VoteResolved { .. }
            )));
            for viewer in [P0, P1, P2] {
                let view = filter_state_for_viewer(r.state(), viewer);
                assert!(
                    matches!(view.waiting_for, WaitingFor::VoteChoice { ballots, tallies, candidate_players, .. } if ballots.is_empty() && tallies == [0, 0, 0] && candidate_players.len() == 3)
                );
                assert!(view.votes_received_this_resolution.is_empty());
            }
        }
        let events = vote(&mut r, P2, c);
        let reveal = assert_reveal(
            &events,
            &[("Player 1", 1), ("Player 2", 2), ("Player 3", 0)],
        );
        for (e, (p, index)) in events[reveal - 3..reveal]
            .iter()
            .zip([(P0, a), (P1, 1), (P2, c)])
        {
            assert!(
                matches!(e, GameEvent::VoteCast { voter, choice, .. } if *voter == p && *choice == format!("Player {}", index + 1))
            );
        }
        assert_eq!(draws(&events), [P0, P1, P1]);
        assert_eq!(
            [0, 1, 2].map(|i| r.state().players[i].hand.len()),
            [3, 4, 2]
        );
        decide(&mut r, P2, false);
        assert_complete(r.state());
        assert!(r.state().votes_received_this_resolution.is_empty());
    }
}

// Círdan's ruling: "if the first player received no votes, they may put a permanent card
// from their hand onto the battlefield. Then each other player in turn order does the same."
#[test]
fn attack_draws_before_sequential_offers_and_delays_finish_trigger() {
    for accept in [false, true] {
        let mut s = board(4);
        let id = s.add_creature_from_oracle(P0, NAME, 3, 4, CIRDAN).id();
        let keeper = s
            .add_creature_from_oracle(P1, "Grudge Keeper", 2, 1, KEEPER)
            .id();
        let swords = s
            .add_spell_to_hand_from_oracle(P2, "Swords to Plowshares", true, SWORDS)
            .id();
        let elves = s.add_creature_to_hand(P2, "Llanowar Elves", 1, 1).id();
        let mut r = s.build();
        r.advance_to_combat();
        r.declare_attackers(&[(id, AttackTarget::Player(P1))])
            .unwrap();
        pass_until_prompt(&mut r);
        for p in [P0, P1, P2] {
            vote(&mut r, p, 3);
        }
        assert_eq!(draws(&vote(&mut r, P3, 1)), [P1, P3, P3, P3]);
        assert!(r.state().stack.is_empty());
        let first = r.state().players[0].hand[0];
        decide(&mut r, P0, accept);
        offer(&r, P2);
        assert_eq!(
            filter_state_for_viewer(r.state(), P2)
                .battlefield
                .contains(&first),
            accept
        );
        assert!(r.state().stack.is_empty());
        // CR 110.4a: an instant isn't a permanent card.
        let mut permanents = r.state().players[2].hand.clone();
        permanents.retain(|card| *card != swords);
        r.act(GameAction::DecideOptionalEffect { accept: true })
            .unwrap();
        assert!(
            matches!(&r.state().waiting_for, WaitingFor::EffectZoneChoice { player: P2, cards, .. } if cards.iter().eq(permanents.iter())),
            "{:?}",
            r.state().waiting_for
        );
        let put = |card| GameAction::SelectCards { cards: vec![card] };
        assert!(r.act(put(swords)).is_err());
        r.act(put(elves)).unwrap();
        assert_eq!(r.state().objects[&elves].zone, Zone::Battlefield);
        assert_eq!(r.state().objects[&elves].controller, P2);
        assert_eq!(
            r.state()
                .stack
                .iter()
                .filter(|entry| entry.source_id == keeper)
                .count(),
            1
        );
    }
}

/// On P1's turn the prompt lists P1 first and P0 last, so an index isn't a seat number, and
/// the draws and offers go around the table.
#[test]
fn ballots_draws_and_offers_follow_the_turn_order_from_the_active_player() {
    let mut s = board(4);
    let id = in_hand(&mut s, P1);
    let mut r = s.build();
    let state = r.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    r.cast(id).commit();
    pass_until_prompt(&mut r);
    assert!(matches!(
        &r.state().waiting_for,
        WaitingFor::VoteChoice { candidate_players, .. }
            if candidate_players.iter().eq(&[P1, P2, P3, P0])
    ));
    for (votes, drawn, offered) in [
        ([0, 0, 3, 3], [P1, P1, P0, P0], vec![P2, P3]),
        ([1, 1, 1, 1], [P2, P2, P2, P2], vec![P1, P3, P0]),
    ] {
        let mut r = GameRunner::from_state(r.state().clone());
        for (player, index) in [P1, P2, P3].into_iter().zip(votes) {
            vote(&mut r, player, index);
        }
        let events = vote(&mut r, P0, votes[3]);
        let name = |index: u32| ["Player 2", "Player 3", "Player 4", "Player 1"][index as usize];
        assert_eq!(
            ballots(&events),
            [P1, P2, P3, P0]
                .into_iter()
                .zip(votes.map(name))
                .collect::<Vec<_>>()
        );
        assert_eq!(draws(&events), drawn);
        for player in offered {
            decide(&mut r, player, false);
        }
        assert_complete(r.state());
    }
}

#[test]
fn nonactive_controller_and_removed_source_keep_turn_order() {
    let mut s = board(3);
    s.add_enchantment_from_oracle(P1, "Leyline of Anticipation", LEYLINE);
    let id = in_hand(&mut s, P1);
    let swords = s
        .add_spell_to_hand_from_oracle(P0, "Swords to Plowshares", true, SWORDS)
        .id();
    let mut r = s.build();
    r.act(GameAction::PassPriority).unwrap();
    r.cast(id).commit();
    for _ in 0..3 {
        r.act(GameAction::PassPriority).unwrap();
    }
    assert_eq!(r.state().stack.last().unwrap().source_id, id);
    r.cast(swords).target_object(id).commit();
    pass_until_prompt(&mut r);
    assert_eq!(r.state().objects[&id].zone, Zone::Exile);
    let mut offers = GameRunner::from_state(r.state().clone());
    vote(&mut offers, P0, 2);
    vote(&mut offers, P1, 2);
    assert_eq!(draws(&vote(&mut offers, P2, 2)), [P2, P2, P2]);
    decide(&mut offers, P0, false);
    decide(&mut offers, P1, false);
    assert_complete(offers.state());
    vote(&mut r, P0, 1);
    vote(&mut r, P1, 0);
    assert_eq!(draws(&vote(&mut r, P2, 2)), [P0, P1, P2]);
    assert_complete(r.state());
}

fn extra() -> GameRunner {
    let mut s = board(4);
    s.add_creature_from_oracle(P0, "Tivit, Seller of Secrets", 6, 6, TIVIT);
    enter(s)
}

const DECLINE: GameAction = GameAction::DecideOptionalEffect { accept: false };
const BROKER: &str = "While voting, you may vote an additional time. (The votes can be for different choices or for the same choice.)";

#[test]
fn restored_secret_vote_can_decline_only_after_the_required_ballot() {
    let mut r = extra();
    assert!(!engine::ai_support::legal_actions(r.state()).contains(&DECLINE));
    assert!(r.act(DECLINE).is_err());
    vote(&mut r, P0, 1);
    let mut r = GameRunner::from_state(restore(&save(&r)).unwrap());
    assert!(engine::ai_support::legal_actions(r.state()).contains(&DECLINE));
    assert!(matches!(filter_state_for_viewer(r.state(), P0).waiting_for,
        WaitingFor::VoteChoice { ballots, tallies, .. } if ballots.is_empty() && tallies == [0; 4]));
    assert!(apply(r.state_mut(), P1, DECLINE).is_err());
    assert!(r
        .act(GameAction::DecideOptionalEffect { accept: true })
        .is_err());
    assert!(ballots(&r.act(DECLINE).unwrap().events).is_empty());
    assert!(r.act(DECLINE).is_err());
    vote(&mut r, P1, 1);
    vote(&mut r, P2, 2);
    let events = vote(&mut r, P3, 3);
    assert_eq!(ballots(&events).len(), 4);
    assert_reveal(
        &events,
        &[
            ("Player 1", 0),
            ("Player 2", 2),
            ("Player 3", 1),
            ("Player 4", 1),
        ],
    );
    assert_eq!(draws(&events), [P1, P1, P2, P3]);
    decide(&mut r, P0, false);
    assert_complete(r.state());
}

#[test]
fn last_voter_can_use_any_number_of_two_extra_votes() {
    for count in 1..=3 {
        let mut s = board(2);
        for _ in 0..2 {
            s.add_creature_from_oracle(P1, "Ballot Broker", 2, 3, BROKER);
        }
        let mut r = enter(s);
        vote(&mut r, P0, 0);
        let mut events = vec![];
        for _ in 0..count {
            events.extend(vote(&mut r, P1, 1));
        }
        if count < 3 {
            assert!(ballots(&events).is_empty());
            events.extend(r.act(DECLINE).unwrap().events);
        }
        assert_reveal(&events, &[("Player 1", 1), ("Player 2", count)]);
        assert_eq!(ballots(&events).len(), 1 + count as usize);
        assert_complete(r.state());
    }
}

#[test]
fn unrelated_departure_keeps_the_extra_ballot_until_declined() {
    let mut r = extra();
    vote(&mut r, P0, 0);
    concede(&mut r, P3);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::VoteChoice {
            player: P0,
            remaining_votes: 1,
            ..
        }
    ));
    r.act(DECLINE).unwrap();
    vote(&mut r, P1, 1);
    assert_eq!(draws(&vote(&mut r, P2, 2)), [P0, P1, P2]);
    assert_complete(r.state());
}

#[test]
fn additional_ballots_count_and_freeze_only_the_current_offer() {
    let mut r = extra();
    vote(&mut r, P0, 1);
    vote(&mut r, P0, 1);
    vote(&mut r, P1, 0);
    vote(&mut r, P2, 2);
    let events = vote(&mut r, P3, 3);
    assert_eq!(
        ballots(&events),
        [
            (P0, "Player 2"),
            (P0, "Player 2"),
            (P1, "Player 1"),
            (P2, "Player 3"),
            (P3, "Player 4"),
        ]
    );
    assert_reveal(
        &events,
        &[
            ("Player 1", 1),
            ("Player 2", 2),
            ("Player 3", 1),
            ("Player 4", 1),
        ],
    );
    assert_eq!(draws(&events), [P0, P1, P1, P2, P3]);
    assert_complete(r.state());
    for started in [false, true] {
        let mut r = extra();
        if started {
            vote(&mut r, P0, 0);
        }
        concede(&mut r, P3);
        if started {
            assert_eq!(legal(&r), [0, 1, 2, 3]);
            vote(&mut r, P0, 3);
        } else {
            assert_eq!(legal(&r), [0, 1, 2]);
            vote(&mut r, P0, 0);
            vote(&mut r, P0, 1);
        }
        assert_eq!(legal(&r), [0, 1, 2]);
        assert!(r
            .act(GameAction::SubmitVoteCandidate { candidate_index: 3 })
            .is_err());
        vote(&mut r, P1, 1);
        let events = vote(&mut r, P2, 2);
        assert_eq!(
            draws(&events),
            if started {
                vec![P0, P1, P2]
            } else {
                vec![P0, P1, P1, P2]
            }
        );
        assert_complete(r.state());
    }
}

#[test]
fn departed_voter_and_recipient_do_not_end_the_round() {
    let mut r = enter(board(4));
    vote(&mut r, P0, 1);
    concede(&mut r, P1);
    vote(&mut r, P2, 3);
    concede(&mut r, P0);
    // CR 800.4i: the votes of and for a player who has left still count.
    let events = vote(&mut r, P3, 2);
    assert!(ballots(&events).contains(&(P0, "Player 2")));
    assert_reveal(
        &events,
        &[
            ("Player 1", 0),
            ("Player 2", 1),
            ("Player 3", 1),
            ("Player 4", 1),
        ],
    );
    assert_eq!(draws(&events), [P2, P3]);
    assert_complete(r.state());

    let mut r = enter(board(4));
    vote(&mut r, P0, 2);
    concede(&mut r, P0);
    vote(&mut r, P1, 2);
    vote(&mut r, P2, 3);
    let events = vote(&mut r, P3, 1);
    assert!(ballots(&events).contains(&(P0, "Player 3")));
    assert_eq!(draws(&events), [P1, P2, P2, P3]);
    assert_complete(r.state());
}

/// The last voter leaves without voting: the votes already cast are revealed and count.
#[test]
fn a_departure_that_ends_the_vote_reveals_it() {
    let mut r = enter(board(3));
    vote(&mut r, P0, 0);
    vote(&mut r, P1, 0);
    let events = concede(&mut r, P2);
    assert_eq!(ballots(&events), [(P0, "Player 1"), (P1, "Player 1")]);
    assert_reveal(
        &events,
        &[("Player 1", 2), ("Player 2", 0), ("Player 3", 0)],
    );
    assert_eq!(draws(&events), [P0, P0]);
    decide(&mut r, P1, false);
    assert_complete(r.state());
}

/// The choice Breeding Pool asks for as it enters doesn't end the offers.
#[test]
fn a_choice_as_the_card_enters_keeps_the_next_offer() {
    let mut s = board(3);
    let pool = s
        .add_land_to_hand(P1, "Breeding Pool")
        .from_oracle_text(BREEDING_POOL)
        .id();
    let mut r = enter(s);
    for p in [P0, P1, P2] {
        vote(&mut r, p, 0);
    }
    offer(&r, P1);
    r.act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    r.act(GameAction::SelectCards { cards: vec![pool] })
        .unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ReplacementChoice { player: P1, .. }
    ));
    r.act(GameAction::ChooseReplacement { index: 0 }).unwrap();
    assert_eq!(r.state().players[1].life, 18);
    assert_eq!(r.state().objects[&pool].zone, Zone::Battlefield);
    assert!(!r.state().objects[&pool].tapped);
    decide(&mut r, P2, false);
    assert_complete(r.state());
}

/// With a single permanent card in hand there is nothing to choose: it enters at once, under
/// its owner's control, and the next player still gets the offer.
#[test]
fn a_lone_permanent_card_enters_without_a_choice() {
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    for _ in 0..4 {
        s.add_land_to_library_top(P0, "Island");
    }
    let elves = s.add_creature_to_hand(P1, "Llanowar Elves", 1, 1).id();
    let swords = s
        .add_spell_to_hand_from_oracle(P1, "Swords to Plowshares", true, SWORDS)
        .id();
    s.add_land_to_hand(P2, "Forest");
    let mut r = enter(s);
    for p in [P0, P1, P2] {
        vote(&mut r, p, 0);
    }
    offer(&r, P1);
    r.act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    assert_eq!(r.state().objects[&elves].zone, Zone::Battlefield);
    assert_eq!(r.state().objects[&elves].controller, P1);
    assert_eq!(r.state().objects[&swords].zone, Zone::Hand);
    decide(&mut r, P2, false);
    assert_complete(r.state());
}

#[test]
fn conceding_after_accepting_continues_with_the_next_offer() {
    let mut r = enter(board(4));
    for (player, candidate) in [(P0, 0), (P1, 3), (P2, 0), (P3, 3)] {
        vote(&mut r, player, candidate);
    }
    offer(&r, P1);
    r.act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    assert!(matches!(
        &r.state().waiting_for,
        WaitingFor::EffectZoneChoice { player: P1, cards, count: 1, up_to: false, .. }
            if cards.len() == 2
    ));
    concede(&mut r, P1);
    decide(&mut r, P2, true);
    assert_complete(r.state());
}

#[test]
fn dredge_resumes_with_the_next_players_count() {
    let mut s = board(3);
    let imp = s
        .add_creature_to_graveyard(P0, "Stinkweed Imp", 1, 2)
        .from_oracle_text_with_keywords(&["Flying", "Dredge"], IMP)
        .id();
    let mut r = enter(s);
    vote(&mut r, P0, 0);
    vote(&mut r, P1, 1);
    vote(&mut r, P2, 1);
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::ReplacementChoice { candidates, .. } if candidates[0].source_id == imp && candidates[0].description == "Accept")
    );
    let result = r.act(GameAction::ChooseReplacement { index: 0 }).unwrap();
    assert_eq!(r.state().objects[&imp].zone, Zone::Hand);
    assert_eq!(r.state().players[0].graveyard.len(), 5);
    assert_eq!(draws(&result.events), [P1, P1]);
    decide(&mut r, P2, false);
    assert_complete(r.state());
}

#[test]
fn restore_at_ballot_and_offer_preserves_the_outcome() {
    let mut r = enter(board(4));
    vote(&mut r, P0, 1);
    let saved = save(&r);
    for field in ["candidate_players", "player_filter"] {
        let mut broken = saved.clone();
        assert!(broken["state"]["waiting_for"]["data"]
            .as_object_mut()
            .unwrap()
            .remove(field)
            .is_some());
        assert!(
            serde_json::from_value::<engine::types::game_state::PersistedGameState>(broken)
                .is_err()
        );
    }
    let mut mid = GameRunner::from_state(restore(&saved).unwrap());
    for game in [&mut r, &mut mid] {
        vote(game, P1, 1);
        vote(game, P2, 0);
        let events = vote(game, P3, 0);
        assert_eq!(
            ballots(&events),
            [
                (P0, "Player 2"),
                (P1, "Player 2"),
                (P2, "Player 1"),
                (P3, "Player 1"),
            ]
        );
        assert_reveal(
            &events,
            &[
                ("Player 1", 2),
                ("Player 2", 2),
                ("Player 3", 0),
                ("Player 4", 0),
            ],
        );
        offer(game, P2);
    }
    let mut at_offer = GameRunner::from_state(restore(&save(&r)).unwrap());
    assert_eq!(
        at_offer.state().votes_received_this_resolution,
        [P1, P1, P0, P0]
    );
    for game in [&mut r, &mut mid, &mut at_offer] {
        decide(game, P2, true);
        decide(game, P3, true);
        assert_complete(game.state());
    }
    // The rest of the state counts prompts, which a restore starts again.
    let outcome = |r: &GameRunner| (r.state().players.clone(), r.state().battlefield.clone());
    assert_eq!(outcome(&r), outcome(&mid));
    assert_eq!(outcome(&r), outcome(&at_offer));
}

#[test]
fn a_damaged_save_of_an_open_vote_is_refused() {
    let mut players = enter(board(2));
    vote(&mut players, P0, 1);

    let mut s = board(2);
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Truth or Consequences", false, TRUTH)
        .id();
    let mut named = s.build();
    named.cast(spell).commit();
    pass_until_prompt(&mut named);
    let choice = "truth".into();
    named.act(GameAction::ChooseOption { choice }).unwrap();

    for (r, lists) in [
        (
            &players,
            &["option_labels", "tallies", "candidate_players"][..],
        ),
        (&named, &["option_labels", "tallies", "per_choice_effect"]),
    ] {
        let saved = save(r);
        restore(&saved).expect("an undamaged save restores");
        let refused = |damage: &dyn Fn(&mut serde_json::Value)| {
            let mut broken = saved.clone();
            damage(&mut broken["state"]["waiting_for"]["data"]);
            assert!(matches!(
                restore(&broken),
                Err(PersistedRestoreError::InvalidVoteRound)
            ));
        };
        refused(&|vote| {
            assert!(vote["ballots"][0][1].is_u64());
            vote["ballots"][0][1] = 2.into();
        });
        for count in [0, 2, u32::MAX] {
            refused(&|vote| {
                let tallies = vote["tallies"].as_array_mut().unwrap();
                *tallies.iter_mut().find(|n| **n == 1).unwrap() = count.into();
            });
        }
        for list in lists {
            refused(&|vote| assert!(vote[list].as_array_mut().unwrap().pop().is_some()));
        }
    }
}

fn shared_board(format: FormatConfig) -> GameScenario {
    let mut s = GameScenario::new_with_format(format, 4, 42);
    s.at_phase(Phase::PreCombatMain);
    for _ in 0..8 {
        s.add_land_to_library_top(P0, "Island");
    }
    s
}

fn shared_council() -> GameScenario {
    let mut s = shared_board(FormatConfig::two_headed_giant());
    for p in [P0, P1, P2, P3] {
        s.add_land_to_hand(p, "Forest");
        s.add_land_to_hand(p, "Plains");
        if p != P0 {
            for _ in 0..8 {
                s.add_land_to_library_top(p, "Island");
            }
        }
    }
    s
}

fn council_draws(mut s: GameScenario, votes: &[u32]) -> (GameRunner, Vec<PlayerId>) {
    if votes.len() == 5 {
        s.add_creature_from_oracle(P0, "Tivit, Seller of Secrets", 6, 6, TIVIT);
    }
    let mut r = enter(s);
    choose_first(&mut r, P0);
    for &index in &votes[..votes.len() - 3] {
        vote(&mut r, P0, index);
    }
    vote(&mut r, P1, votes[votes.len() - 3]);
    choose_first(&mut r, P2);
    vote(&mut r, P2, votes[votes.len() - 2]);
    let mut r = GameRunner::from_state(restore(&save(&r)).unwrap());
    let events = vote(&mut r, P3, *votes.last().unwrap());
    assert_eq!(ballots(&events).len(), votes.len());
    (r, draws(&events))
}

// CR 121.2d + CR 608.2c: finish each drawer, then each team, before the offers.
#[test]
fn teams_order_only_positive_vote_counts_before_zero_vote_offers() {
    for (votes, first, active, other, offers) in [
        (
            &[0, 0, 1, 2][..],
            P0,
            &[P0, P0, P1][..],
            &[P2][..],
            &[P3][..],
        ),
        (&[0, 0, 1, 2], P1, &[P1, P0, P0], &[P2], &[P3]),
        (&[0, 1, 2, 3], P1, &[P1, P0], &[P3, P2], &[]),
        (&[0, 0, 1, 2, 3], P1, &[P1, P0, P0], &[P3, P2], &[]),
        (&[0, 0, 0, 2], P0, &[P0, P0, P0], &[P2], &[P1, P3]),
    ] {
        let (mut r, mut drawn) = council_draws(shared_council(), votes);
        if offers.len() != 2 {
            assert!(drawn.is_empty());
            assert!(r.state().players.iter().all(|p| p.hand.len() == 2));
            draw_order(&r, P0, &[P0, P1]);
            r = GameRunner::from_state(restore(&save(&r)).unwrap());
            draw_order(&r, P0, &[P0, P1]);
            assert!(apply(r.state_mut(), P1, pick_drawer(first)).is_err());
            assert!(apply(r.state_mut(), P0, pick_drawer(P2)).is_err());
            drawn = draws(&r.act(pick_drawer(first)).unwrap().events);
            if other.len() == 2 {
                assert_eq!(drawn, active);
                draw_order(&r, P2, &[P2, P3]);
                drawn.extend(draws(&r.act(pick_drawer(P3)).unwrap().events));
            }
        }
        assert_eq!(drawn, [active, other].concat());
        for p in &r.state().players {
            assert_eq!(
                p.hand.len(),
                2 + drawn.iter().filter(|&&id| id == p.id).count()
            );
        }
        for &p in offers {
            decide(&mut r, p, first == P1);
        }
        assert_complete(r.state());
    }
}

// CR 121.6b + CR 702.52a: finish dredge before the remaining draws.
#[test]
fn dredge_inside_an_ordered_draw_resumes_the_same_team() {
    for (index, votes) in [(0, &[0, 0, 1, 2, 3][..]), (1, &[0, 0, 1, 2])] {
        let mut s = shared_council();
        let imp = s
            .add_creature_to_graveyard(P0, "Stinkweed Imp", 1, 2)
            .from_oracle_text_with_keywords(&["Flying", "Dredge"], IMP)
            .id();
        let (mut r, drawn) = council_draws(s, votes);
        assert!(drawn.is_empty());
        draw_order(&r, P0, &[P0, P1]);
        assert!(draws(&r.act(pick_drawer(P0)).unwrap().events).is_empty());
        assert!(
            matches!(&r.state().waiting_for, WaitingFor::ReplacementChoice { candidates, .. } if candidates[0].source_id == imp)
        );
        let mut drawn = draws(
            &r.act(GameAction::ChooseReplacement { index })
                .unwrap()
                .events,
        );
        if index == 0 {
            assert_eq!(r.state().objects[&imp].zone, Zone::Hand);
            assert_eq!(r.state().players[0].graveyard.len(), 5);
            assert_eq!(drawn, [P0, P1]);
            draw_order(&r, P2, &[P2, P3]);
            assert_eq!(draws(&r.act(pick_drawer(P2)).unwrap().events), [P2, P3]);
        } else {
            drawn.extend(draws(
                &r.act(GameAction::ChooseReplacement { index })
                    .unwrap()
                    .events,
            ));
            assert_eq!(drawn, [P0, P0, P1, P2]);
            decide(&mut r, P3, false);
        }
        assert_complete(r.state());
    }
}

fn heroes() -> GameRunner {
    let mut s = shared_board(FormatConfig::archenemy());
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Truth or Consequences", false, TRUTH)
        .id();
    let mut r = s.build();
    r.cast(spell).commit();
    pass_until_prompt(&mut r);
    r
}

fn truth(r: &mut GameRunner, voter: PlayerId) -> Vec<GameEvent> {
    assert!(
        matches!(r.state().waiting_for, WaitingFor::VoteChoice { player, .. } if player == voter),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::ChooseOption {
        choice: "truth".into(),
    })
    .unwrap()
    .events
}

fn order(r: &GameRunner, representative: PlayerId, team: &[PlayerId]) {
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::ChooseFromZoneOpponentChooser {
        player, candidates, purpose: ZoneOpponentChooserPurpose::PerPlayerChoiceOrder, suspended_vote: Some(_), ..
    } if *player == representative && candidates == team),
        "{:?}",
        r.state().waiting_for
    );
}

fn choose_first(r: &mut GameRunner, opponent: PlayerId) {
    let events = r
        .act(GameAction::ChooseZoneOpponentChooser { opponent })
        .unwrap()
        .events;
    assert!(ballots(&events).is_empty());
}

#[test]
fn each_team_orders_its_secret_ballots_without_seeing_earlier_votes() {
    for (first, second) in [(P0, P1), (P1, P0)] {
        let mut r = enter(shared_board(FormatConfig::two_headed_giant()));
        order(&r, P0, &[P0, P1]);
        assert!(apply(
            r.state_mut(),
            P1,
            GameAction::ChooseZoneOpponentChooser { opponent: first }
        )
        .is_err());
        assert!(r
            .act(GameAction::ChooseZoneOpponentChooser { opponent: P2 })
            .is_err());
        choose_first(&mut r, first);
        assert!(ballots(&vote(&mut r, first, 0)).is_empty());
        assert!(ballots(&vote(&mut r, second, 0)).is_empty());
        order(&r, P2, &[P2, P3]);
        let mut r = GameRunner::from_state(restore(&save(&r)).unwrap());
        order(&r, P2, &[P2, P3]);
        for viewer in [P0, P1, P2, P3] {
            assert!(
                matches!(filter_state_for_viewer(r.state(), viewer).waiting_for,
                WaitingFor::ChooseFromZoneOpponentChooser { suspended_vote: Some(round), .. }
                    if round.ballots.is_empty() && round.tallies == [0;4])
            );
        }
        choose_first(&mut r, P3);
        assert!(ballots(&vote(&mut r, P3, 0)).is_empty());
        let events = vote(&mut r, P2, 0);
        assert_eq!(
            ballots(&events),
            [
                (first, "Player 1"),
                (second, "Player 1"),
                (P3, "Player 1"),
                (P2, "Player 1")
            ]
        );
        assert_reveal(
            &events,
            &[
                ("Player 1", 4),
                ("Player 2", 0),
                ("Player 3", 0),
                ("Player 4", 0),
            ],
        );
        assert_complete(r.state());
    }
}

#[test]
fn damaged_team_order_cannot_offer_an_outsider_or_a_previous_voter() {
    let mut r = heroes();
    truth(&mut r, P0);
    order(&r, P1, &[P1, P2, P3]);
    let saved = save(&r);
    restore(&saved).unwrap();
    for field in [
        "outsider",
        "voted",
        "empty",
        "representative",
        "round",
        "count",
    ] {
        let mut damaged = saved.clone();
        let data = &mut damaged["state"]["waiting_for"]["data"];
        match field {
            "outsider" => data["candidates"][1] = 0.into(),
            "voted" => data["suspended_vote"]["ballots"][0][0] = 2.into(),
            "round" => assert!(data
                .as_object_mut()
                .unwrap()
                .remove("suspended_vote")
                .is_some()),
            "count" => data["suspended_vote"]["tallies"][0] = 0.into(),
            "empty" => data["suspended_vote"]["remaining_voters"][0][1] = 0.into(),
            _ => data["player"] = 2.into(),
        }
        assert!(
            matches!(
                restore(&damaged),
                Err(PersistedRestoreError::InvalidVoteRound)
            ),
            "{field}"
        );
    }
}

#[test]
fn hero_departure_preserves_an_answered_order_and_refreshes_an_open_one() {
    for answered in [false, true] {
        let mut r = heroes();
        truth(&mut r, P0);
        order(&r, P1, &[P1, P2, P3]);
        if answered {
            choose_first(&mut r, P3);
        }
        concede(&mut r, P1);
        if !answered {
            order(&r, P2, &[P2, P3]);
            choose_first(&mut r, P3);
        }
        assert!(ballots(&truth(&mut r, P3)).is_empty());
        let events = truth(&mut r, P2);
        assert_reveal(&events, &[("truth", 3), ("consequences", 0)]);
        assert_complete(r.state());
    }
}

#[test]
fn restored_interleaved_secret_queue_finishes_the_heroes_first() {
    let mut r = heroes();
    truth(&mut r, P0);
    choose_first(&mut r, P2);
    let mut saved = save(&r);
    let data = &mut saved["state"]["waiting_for"]["data"];
    data["ballots"] = serde_json::json!([]);
    data["tallies"] = serde_json::json!([0, 0]);
    data["remaining_voters"] = serde_json::json!([[3, 1], [0, 1], [1, 1]]);
    for (first, second) in [(P3, P1), (P1, P3)] {
        let mut r = GameRunner::from_state(restore(&saved).unwrap());
        truth(&mut r, P2);
        order(&r, P1, &[P3, P1]);
        choose_first(&mut r, first);
        truth(&mut r, first);
        truth(&mut r, second);
        assert_reveal(&truth(&mut r, P0), &[("truth", 4), ("consequences", 0)]);
        assert_complete(r.state());
    }
    let data = &mut saved["state"]["waiting_for"]["data"];
    data["remaining_voters"] = serde_json::json!([[0, 1], [1, 1]]);
    data["ballots"] = serde_json::json!([[3, 0]]);
    data["tallies"] = serde_json::json!([1, 0]);
    let mut r = GameRunner::from_state(restore(&saved).unwrap());
    truth(&mut r, P2);
    truth(&mut r, P1);
    assert_reveal(&truth(&mut r, P0), &[("truth", 4), ("consequences", 0)]);
    assert_complete(r.state());
}

#[test]
fn truth_or_consequences_hides_every_ballot_until_the_reveal() {
    let mut s = board(2);
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Truth or Consequences", false, TRUTH)
        .id();
    let mut r = s.build();
    r.cast(spell).commit();
    pass_until_prompt(&mut r);
    let mut choose = |p: PlayerId, choice: &str| {
        assert!(
            matches!(r.state().waiting_for, WaitingFor::VoteChoice { player, .. } if player == p)
        );
        let choice = choice.into();
        let events = r.act(GameAction::ChooseOption { choice }).unwrap().events;
        (r.state().clone(), events)
    };
    let (state, events) = choose(P0, "truth");
    assert!(ballots(&events).is_empty());
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::VoteResolved { .. })));
    for viewer in [P0, P1] {
        assert!(matches!(
            filter_state_for_viewer(&state, viewer).waiting_for,
            WaitingFor::VoteChoice { ballots, tallies, .. } if ballots.is_empty() && tallies == [0, 0]
        ));
    }
    let hand = state.players[0].hand.len();
    let (state, events) = choose(P1, "consequences");
    assert_reveal(&events, &[("truth", 1), ("consequences", 1)]);
    assert_eq!(ballots(&events), [(P0, "truth"), (P1, "consequences")]);
    assert_eq!(state.players[0].hand.len(), hand + 1);
    assert_eq!(state.players[1].life, 17);
    assert_complete(&state);
}

#[test]
fn a_preview_of_the_last_vote_does_not_give_the_others_away() {
    use engine::game::interaction::{
        bind_interaction_authority, derive_viewer_interaction, preview_interaction,
    };
    use engine::game::preview::preview_action;
    use engine::types::interaction::{
        InteractionOpportunityResponse, InteractionOutcomeCode, InteractionPreviewRequest,
        InteractionResponse, InteractionSessionId, PreviewRequestId,
    };
    // P0 has no library, so its own vote for itself would lose it the game.
    let after_first_vote = |own_vote: bool| {
        let mut s = GameScenario::new_n_player(2, 42);
        s.at_phase(Phase::PreCombatMain);
        s.with_library_top(P1, &["Island"; 3]);
        let mut r = enter(s);
        vote(&mut r, P0, u32::from(!own_vote));
        r
    };
    for (own_vote, over) in [(true, true), (false, false)] {
        let mut r = after_first_vote(own_vote);
        let mut state = r.state().clone();
        bind_interaction_authority(&mut state, InteractionSessionId("vote".into())).unwrap();
        let view = derive_viewer_interaction(&state, &filter_state_for_viewer(&state, P1), P1);
        let InteractionOpportunityResponse::ExactChoices { choices } =
            &view.opportunities[0].response
        else {
            panic!("{:?}", view.opportunities);
        };
        assert_eq!(choices.len(), 2);
        for choice in choices {
            let request = InteractionPreviewRequest {
                request_id: PreviewRequestId("vote".into()),
                interaction_id: view.opportunities[0].interaction_id.clone(),
                response: InteractionResponse::Choose {
                    choice_id: choice.id.clone(),
                },
            };
            let preview = preview_interaction(&state, P1, &request);
            assert!(preview.progress.confirmable, "{preview:?}");
            assert_eq!(preview.outcome, InteractionOutcomeCode::Advanced);
        }
        vote(&mut r, P1, 1);
        assert_eq!(
            matches!(r.state().waiting_for, WaitingFor::GameOver { .. }),
            over
        );
    }
    // The damage would show how many votes consequences has.
    for (first, life) in [("truth", 17), ("consequences", 14)] {
        let mut s = board(2);
        let spell = s
            .add_spell_to_hand_from_oracle(P0, "Truth or Consequences", false, TRUTH)
            .id();
        let mut r = s.build();
        r.cast(spell).commit();
        pass_until_prompt(&mut r);
        let choose = |choice: &str| GameAction::ChooseOption {
            choice: choice.into(),
        };
        r.act(choose(first)).unwrap();
        let last = choose("consequences");
        let diff = preview_action(r.state(), P1, &last).unwrap();
        assert_eq!(diff, Default::default(), "{first}");
        r.act(last).unwrap();
        assert_eq!(r.life(P1), life);
    }
}

#[test]
fn successive_triggers_replace_the_result() {
    let mut s = board(3);
    let first = in_hand(&mut s, P0);
    let second = in_hand(&mut s, P0);
    let swords = s
        .add_spell_to_hand_from_oracle(P0, "Swords to Plowshares", true, SWORDS)
        .id();
    let mut r = s.build();
    r.cast(first).commit();
    pass_until_prompt(&mut r);
    for p in [P0, P1, P2] {
        vote(&mut r, p, 0);
    }
    decide(&mut r, P1, false);
    decide(&mut r, P2, false);
    assert_complete(r.state());
    r.cast(swords).target_object(first).resolve();
    r.cast(second).commit();
    pass_until_prompt(&mut r);
    vote(&mut r, P0, 2);
    vote(&mut r, P1, 2);
    assert_eq!(draws(&vote(&mut r, P2, 1)), [P1, P2, P2]);
    decide(&mut r, P0, false);
    assert_complete(r.state());
}

// CR 805.2 + CR 800.4a: a team's representative need not be drawing.
#[test]
fn heroes_replace_a_non_drawing_representative() {
    let mut s = shared_board(FormatConfig::archenemy());
    for p in [P2, P3] {
        s.add_land_to_library_top(p, "Island");
    }
    let mut r = enter(s);
    vote(&mut r, P0, 0);
    choose_first(&mut r, P1);
    vote(&mut r, P1, 0);
    choose_first(&mut r, P2);
    vote(&mut r, P2, 2);
    assert_eq!(draws(&vote(&mut r, P3, 3)), [P0, P0]);
    draw_order(&r, P1, &[P2, P3]);
    concede(&mut r, P1);
    draw_order(&r, P2, &[P2, P3]);
    assert_eq!(draws(&r.act(pick_drawer(P3)).unwrap().events), [P3, P2]);
    assert_complete(r.state());
}
