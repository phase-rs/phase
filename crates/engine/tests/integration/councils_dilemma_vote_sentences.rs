//! Council's dilemma, printed cards and rulings from MTGJSON 5.3.0+20261204.
//! Fateful Tempest (2026-03-20) retains normal timing and costs. Lieutenants
//! of the Guard (2016-08-23) still offers both choices after leaving play.
//! Both ballots happen during resolution, in turn order, without abstention.

use engine::ai_support::{legal_actions, legal_actions_full};
use engine::game::casting::can_cast_object_now;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::proposed_event::ProposedEvent;
use engine::types::resolution::{
    ResolutionFrame, ResolutionStateWire, RESOLUTION_STATE_WIRE_VERSION,
};
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const BEARS: &str = "Grizzly Bears";
const COURSER: &str = "Centaur Courser";

fn table() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn finished(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

// CR 701.38a + CR 117.2e: each vote passes directly to the next voter.
// The last answer must finish both instructions before priority returns.
fn vote(runner: &mut GameRunner, labels: [&str; 2], ballots: [&str; 3]) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for (voter, choice) in [P0, P1, P2].into_iter().zip(ballots) {
        let WaitingFor::VoteChoice {
            player,
            options,
            remaining_votes,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected {voter:?}'s ballot, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*player, voter);
        assert_eq!(*remaining_votes, 1);
        assert_eq!(options.as_slice(), labels);
        let result = runner
            .act(GameAction::ChooseOption {
                choice: choice.into(),
            })
            .unwrap();
        if voter != P2 {
            assert!(!result.events.iter().any(|event| matches!(
                event,
                GameEvent::VoteResolved { .. } | GameEvent::DamageDealt { .. }
            )));
        }
        events.extend(result.events);
    }
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, GameEvent::VoteResolved { .. }))
            .count(),
        1
    );
    events
}

#[test]
fn capital_punishment_waits_for_all_sacrifices_before_discarding() {
    let db = crate::support::shared_card_db().unwrap();
    let mut scenario = table();
    let spell = scenario.add_real_card(P0, "Capital Punishment", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]); 6],
    );
    let opponents = [P1, P2].map(|player| {
        let creatures = [BEARS, COURSER]
            .map(|name| scenario.add_real_card(player, name, Zone::Battlefield, db));
        let hand = ["Forest", BEARS, COURSER]
            .map(|name| scenario.add_real_card(player, name, Zone::Hand, db));
        (player, creatures, hand)
    });
    let mut runner = scenario.build();
    runner.cast(spell).resolve();
    vote(&mut runner, ["death", "taxes"], ["taxes", "death", "taxes"]);

    // CR 101.4 + CR 608.2c: both opponents choose before either sacrifices.
    // The taxes instruction must wait even while the last choice is open.
    for (chooser, creatures, _) in opponents {
        let state = runner.state();
        assert!(
            matches!(
                &state.waiting_for,
                WaitingFor::EffectZoneChoice {
                    player, effect_kind: EffectKind::Sacrifice, count: 1, cards, ..
                } if *player == chooser && cards.len() == 2 && creatures.iter().all(|id| cards.contains(id))
            ),
            "expected {chooser:?}'s sacrifice, got {:?}",
            state.waiting_for
        );
        for (opponent, _, hand) in opponents {
            let seat = &state.players[usize::from(opponent.0)];
            assert_eq!(seat.hand.len(), 3);
            assert!(hand.iter().all(|id| seat.hand.contains(id)));
            assert!(seat.graveyard.is_empty());
        }
        runner
            .act(GameAction::SelectCards {
                cards: vec![creatures[1]],
            })
            .unwrap();
    }

    for (_, [survivor, sacrificed], _) in opponents {
        assert_eq!(runner.state().objects[&survivor].zone, Zone::Battlefield);
        assert_eq!(runner.state().objects[&sacrificed].zone, Zone::Graveyard);
    }
    for (chooser, _, hand) in opponents {
        assert!(
            matches!(
                &runner.state().waiting_for,
                WaitingFor::DiscardChoice { player, count: 2, cards, .. }
                    if *player == chooser && cards.len() == 3 && hand.iter().all(|id| cards.contains(id))
            ),
            "expected {chooser:?}'s discard, got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::SelectCards {
                cards: vec![hand[2], hand[1]],
            })
            .unwrap();
    }
    finished(&runner);
    for (opponent, [survivor, sacrificed], [kept, first, second]) in opponents {
        let seat = &runner.state().players[usize::from(opponent.0)];
        assert_eq!(runner.state().objects[&survivor].zone, Zone::Battlefield);
        assert_eq!(seat.hand.len(), 1);
        assert!(seat.hand.contains(&kept));
        assert_eq!(seat.graveyard.len(), 3);
        for id in [sacrificed, first, second] {
            assert!(seat.graveyard.contains(&id));
        }
    }
}

fn cast_tempest(
    mut scenario: GameScenario,
    top: [&str; 3],
) -> (GameRunner, ObjectId, [ObjectId; 3]) {
    let db = crate::support::shared_card_db().unwrap();
    let spell = scenario.add_real_card(P0, "Fateful Tempest", Zone::Hand, db);
    let cards = top.map(|name| scenario.add_real_card(P0, name, Zone::Library, db));
    for player in [P0, P1, P2] {
        for _ in 0..4 {
            scenario.add_real_card(player, "Forest", Zone::Library, db);
        }
    }
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Green);
    }
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 3],
    );
    let mut runner = scenario.build();
    runner.cast(spell).resolve();
    assert_eq!(runner.state().players[0].library.front(), Some(&cards[0]));
    (runner, spell, cards)
}

fn tempest(
    top: [&str; 3],
    ballots: [&str; 3],
    milled: usize,
    damage: u32,
) -> (GameRunner, [ObjectId; 3], ObjectId) {
    let db = crate::support::shared_card_db().unwrap();
    let mut scenario = table();
    let prior = scenario.add_real_card(P0, COURSER, Zone::Graveyard, db);
    let unrelated = scenario.add_real_card(P0, BEARS, Zone::Exile, db);
    let (mut runner, spell, cards) = cast_tempest(scenario, top);
    let events = vote(&mut runner, ["past", "present"], ballots);
    finished(&runner);
    let state = runner.state();
    // CR 608.2c + CR 701.17c: mill first, then exile from the new top.
    assert_eq!(state.players[0].library.len(), 4);
    assert_eq!(state.players[0].graveyard.len(), milled + 2);
    assert_eq!(state.objects[&prior].zone, Zone::Graveyard);
    assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
    assert_eq!(state.exile.len(), 1 + cards.len() - milled);
    assert_eq!(state.objects[&unrelated].zone, Zone::Exile);
    for (i, id) in cards.iter().enumerate() {
        assert_eq!(
            state.objects[id].zone,
            if i < milled {
                Zone::Graveyard
            } else {
                Zone::Exile
            }
        );
    }
    assert_tempest_damage(&runner, spell, events, damage);
    assert!(!can_cast_object_now(state, P0, unrelated));
    (runner, cards, unrelated)
}

fn assert_tempest_damage(
    runner: &GameRunner,
    spell: ObjectId,
    events: Vec<GameEvent>,
    damage: u32,
) {
    // CR 608.2c + CR 120.2b: Tempest's single damage instruction deals
    // the aggregate to each opponent once, regardless of the ballot count.
    let mut hits = Vec::new();
    for event in events {
        if let GameEvent::DamageDealt {
            source_id,
            target,
            amount,
            is_combat,
            ..
        } = event
        {
            assert_eq!(source_id, spell);
            assert!(!is_combat);
            let TargetRef::Player(player) = target else {
                panic!("damage to a nonplayer")
            };
            hits.push((player, amount));
        }
    }
    hits.sort_by_key(|(player, _)| player.0);
    let expected = if damage == 0 {
        vec![]
    } else {
        vec![(P1, damage), (P2, damage)]
    };
    assert_eq!(hits, expected);
    // CR 120.3a: each opponent loses life equal to the damage dealt.
    let state = runner.state();
    assert_eq!(state.players[0].life, 20);
    for opponent in [1, 2] {
        assert_eq!(state.players[opponent].life, 20 - damage as i32);
    }
}

#[test]
fn tempest_waits_for_mill_replacements_before_exiling_present() {
    let db = crate::support::shared_card_db().unwrap();
    let mut scenario = table();
    for name in ["Rest in Peace", "Leyline of the Void"] {
        scenario.add_real_card(P1, name, Zone::Battlefield, db);
    }
    let (mut runner, spell, [first, second, present]) =
        cast_tempest(scenario, [BEARS, COURSER, BEARS]);
    let mut events = vote(
        &mut runner,
        ["past", "present"],
        ["past", "present", "past"],
    );
    // CR 101.4c: both milled cards need a decision. P0 chooses which
    // decision to make first while all three cards are still in the library.
    let WaitingFor::ReplacementDecisionOrder {
        player: P0,
        objects,
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected a choice of milled card, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(objects.len(), 2);
    assert!(objects.contains(&first) && objects.contains(&second));
    for id in [first, second, present] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Library);
    }
    // The aggregate slot has no individual voter. Its parked tally must
    // survive the save reader's checks for incomplete legacy ballots.
    let saved = serde_json::to_value(runner.state()).unwrap();
    let bare = serde_json::from_value::<GameState>(saved).unwrap();
    let wire = serde_json::to_value(ResolutionStateWire::from_game_state(bare)).unwrap();
    assert_eq!(
        wire["resolution_state_version"],
        RESOLUTION_STATE_WIRE_VERSION
    );
    let frame = wire["resolution_frames"]["frames"]
        .as_array()
        .unwrap()
        .iter()
        .find(|frame| frame["type"] == "VoteBallot")
        .expect("aggregate vote is paused");
    assert_eq!(
        frame["data"].get("current_voter"),
        Some(&serde_json::Value::Null)
    );
    let restored = serde_json::from_value::<ResolutionStateWire>(wire)
        .unwrap()
        .into_game_state();
    let ballot = restored
        .resolution_stack
        .iter()
        .find_map(|frame| match frame {
            ResolutionFrame::VoteBallot(ballot) => Some(ballot),
            _ => None,
        })
        .expect("aggregate vote survives restore");
    assert_eq!(ballot.current_voter, None);
    assert_eq!(
        ballot.ballots.iter().copied().collect::<Vec<_>>(),
        [(P0, 0), (P1, 1), (P2, 0)]
    );
    assert_eq!(ballot.remaining_slots.len(), 1);
    assert_eq!(ballot.remaining_slots[0].0, 1);
    runner = GameRunner::from_state(restored);
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    events.extend(
        runner
            .act(GameAction::SelectCards { cards: vec![first] })
            .unwrap()
            .events,
    );

    // CR 616.1 + CR 608.2c: P0 must order the two replacements for each
    // milled card before the damage and the separate present instruction.
    for milled in [first, second] {
        let state = runner.state();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { player: P0, .. }
        ));
        let pending = state
            .pending_replacement
            .as_ref()
            .expect("mill replacement");
        assert_eq!(pending.candidates.len(), 2);
        assert!(matches!(&pending.proposed, ProposedEvent::ZoneChange {
            object_id, from: Zone::Library, to: Zone::Graveyard, ..
        } if *object_id == milled));
        assert_eq!(state.objects[&present].zone, Zone::Library);
        assert_eq!(state.objects[&milled].zone, Zone::Library);
        assert!(!events
            .iter()
            .any(|e| matches!(e, GameEvent::DamageDealt { .. })));
        events.extend(
            runner
                .act(GameAction::ChooseReplacement { index: 0 })
                .unwrap()
                .events,
        );
    }
    // The resolving spell's own trip to the graveyard can also be replaced.
    if matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ) {
        let pending = runner.state().pending_replacement.as_ref().unwrap();
        assert_eq!(pending.proposed.affected_object_id(), Some(spell));
        events.extend(
            runner
                .act(GameAction::ChooseReplacement { index: 0 })
                .unwrap()
                .events,
        );
    }
    finished(&runner);
    // CR 701.17c: the milled cards contribute 2 + 3 even in exile. Only
    // the next card was exiled by the present instruction.
    assert_tempest_damage(&runner, spell, events, 5);
    for milled in [first, second] {
        assert_eq!(runner.state().objects[&milled].zone, Zone::Exile);
        assert!(!can_cast_object_now(runner.state(), P0, milled));
    }
    assert_eq!(runner.state().objects[&present].zone, Zone::Exile);
    assert_paid_cast(&runner, present, 2);
}

#[test]
fn tempest_sums_only_the_two_milled_cards_once_per_opponent() {
    // CR 202.3: two different positive values distinguish the sum from either card.
    let (runner, cards, _) = tempest([BEARS, COURSER, BEARS], ["past", "present", "past"], 2, 5);
    assert!(can_cast_object_now(runner.state(), P0, cards[2]));
}

#[test]
fn tempest_all_past_counts_a_land_as_zero_and_exiles_nothing() {
    // CR 202.3a: a basic land has no mana cost and contributes zero.
    tempest([BEARS, "Forest", COURSER], ["past"; 3], 3, 5);
}

#[test]
fn tempest_all_present_skips_mill_and_damage() {
    let (runner, cards, _) = tempest([BEARS, COURSER, BEARS], ["present"; 3], 0, 0);
    assert!(cards
        .iter()
        .all(|&id| can_cast_object_now(runner.state(), P0, id)));
}

#[test]
fn tempest_exiled_lands_obey_main_phase_timing_and_land_limit() {
    let (mut runner, [_, first, second], _) = tempest(
        [BEARS, "Forest", "Forest"],
        ["past", "present", "present"],
        1,
        2,
    );
    // CR 701.18b + CR 305.1: both exiled Forests have a land special
    // action in our main phase. Check combat before spending the land play.
    let play = |id| {
        legal_actions(runner.state())
            .into_iter()
            .find(|a| matches!(a, GameAction::PlayLand { object_id, .. } if *object_id == id))
            .expect("exiled Forest is playable")
    };
    let play_first = play(first);
    let play_second = play(second);
    let mut combat = GameRunner::from_state(runner.state().clone());
    combat.advance_to_phase(Phase::BeginCombat);
    assert_eq!(combat.state().phase, Phase::BeginCombat);
    finished(&combat);
    assert!(combat.act(play_first.clone()).is_err());
    assert_eq!(combat.state().objects[&first].zone, Zone::Exile);

    runner.act(play_first).unwrap();
    finished(&runner);
    assert_eq!(runner.state().objects[&first].zone, Zone::Battlefield);
    // CR 305.2 + CR 305.2b: the first play used this turn's allowance.
    assert!(runner.act(play_second).is_err());
    assert_eq!(runner.state().objects[&second].zone, Zone::Exile);
}

// CR 601.2h: cast each card independently from the same main phase. Spending
// its printed cost distinguishes the permission from a free cast.
fn assert_paid_cast(runner: &GameRunner, card: ObjectId, cost: u32) {
    assert!(can_cast_object_now(runner.state(), P0, card));
    let mut branch = GameRunner::from_state(runner.state().clone());
    for _ in 0..cost {
        let (_, _, grouped) = legal_actions_full(branch.state());
        let tap = grouped
            .values()
            .flatten()
            .find(|a| matches!(a, GameAction::TapLandForMana { .. }))
            .expect("untapped Forest")
            .clone();
        branch.act(tap).unwrap();
    }
    let committed = branch.cast(card).commit();
    assert!(
        matches!(committed.state().stack[0].kind, StackEntryKind::Spell { actual_mana_spent, .. } if actual_mana_spent == cost)
    );
    let outcome = committed.resolve();
    outcome.assert_zone(&[card], Zone::Battlefield);
    assert_eq!(outcome.mana_pool_total(P0), 0);
    finished(&branch);
}

fn next_main(runner: &mut GameRunner, active: PlayerId) {
    runner.advance_to_end_step();
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ) {
        runner.declare_attackers(&[]).unwrap();
        runner.advance_to_end_step();
    }
    assert_eq!(runner.state().phase, Phase::End);
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, active);
}

#[test]
fn tempest_two_present_permissions_obey_cost_timing_and_expiration() {
    let (mut runner, [_, bears, courser], unrelated) = tempest(
        [BEARS, BEARS, COURSER],
        ["present", "past", "present"],
        1,
        2,
    );
    // CR 302.1 + CR 611.2a: both creatures are available in each main
    // phase of ours, but neither becomes an instant during combat.
    for _ in 0..2 {
        finished(&runner);
        assert_paid_cast(&runner, bears, 2);
        assert_paid_cast(&runner, courser, 3);
        assert!(!can_cast_object_now(runner.state(), P0, unrelated));
        runner.advance_to_phase(Phase::BeginCombat);
        assert_eq!(runner.state().phase, Phase::BeginCombat);
        for id in [bears, courser] {
            assert!(!can_cast_object_now(runner.state(), P0, id));
        }
        for seat in [P1, P2, P0] {
            next_main(&mut runner, seat);
        }
    }
    // CR 514.2: after the next turn's cleanup, the cards remain in exile.
    finished(&runner);
    for id in [bears, courser] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Exile);
        assert!(!can_cast_object_now(runner.state(), P0, id));
    }
}

fn lieutenants(ballots: [&str; 3], response: Option<&str>, counters: u32, soldiers: usize) {
    let db = crate::support::shared_card_db().unwrap();
    let mut scenario = table();
    let source = scenario.add_real_card(P0, "Lieutenants of the Guard", Zone::Hand, db);
    let bounce = response.map(|name| scenario.add_real_card(P0, name, Zone::Hand, db));
    let mut mana = vec![ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]); 5];
    if bounce.is_some() {
        // Leave blue available regardless of how the generic cost was paid.
        mana.extend(vec![
            ManaUnit::new(
                ManaType::Blue,
                ObjectId(0),
                false,
                vec![]
            );
            5
        ]);
    }
    scenario.with_mana_pool(P0, mana);
    let mut runner = scenario.build();
    // CR 117.4 + CR 603.6a: resolve only the creature, leaving the ETB on the stack.
    runner.cast(source).commit();
    for _ in 0..3 {
        runner.pass_holding_team().unwrap();
    }
    assert_eq!(runner.state().objects[&source].zone, Zone::Battlefield);
    assert_eq!(runner.state().stack.len(), 1);
    assert!(
        matches!(runner.state().stack[0].kind,StackEntryKind::TriggeredAbility { source_id, .. } if source_id == source)
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    if let Some(spell) = bounce {
        runner.cast(spell).target_object(source).resolve();
        assert_eq!(runner.state().objects[&source].zone, Zone::Hand);
        assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    } else {
        runner.resolve_top();
    }
    vote(&mut runner, ["strength", "numbers"], ballots);
    finished(&runner);
    let state = runner.state();
    // CR 113.7a + CR 400.7: the trigger survives, but the card in hand
    // is a new object and cannot receive the original creature's counters.
    let guard = &state.objects[&source];
    assert_eq!(
        guard.zone,
        if bounce.is_some() {
            Zone::Hand
        } else {
            Zone::Battlefield
        }
    );
    assert_eq!(
        guard
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        counters
    );
    // CR 111.2: every Soldier belongs to the trigger's controller.
    let tokens: Vec<_> = state
        .battlefield
        .iter()
        .map(|id| &state.objects[id])
        .filter(|obj| obj.is_token)
        .collect();
    assert_eq!(tokens.len(), soldiers);
    for token in tokens {
        assert_eq!(token.controller, P0);
        assert_eq!(token.owner, P0);
        assert!(token.card_types.core_types.contains(&CoreType::Creature));
        assert!(token.card_types.subtypes.iter().any(|s| s == "Soldier"));
        assert_eq!(token.color, vec![ManaColor::White]);
        assert_eq!(
            (
                token.power(Reader::Outside),
                token.toughness(Reader::Outside)
            ),
            (Some(1), Some(1))
        );
    }
}

#[test]
fn lieutenants_counts_each_imperative_independently() {
    lieutenants(["strength", "numbers", "strength"], None, 2, 1);
    lieutenants(["strength"; 3], None, 3, 0);
    lieutenants(["numbers"; 3], None, 0, 3);
}

#[test]
fn lieutenants_leaving_before_the_vote_still_creates_soldiers() {
    lieutenants(["numbers", "strength", "numbers"], Some("Unsummon"), 0, 2);
}
