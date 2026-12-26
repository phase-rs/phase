//! Fixture-backed private library piles through casts, ETBs and scheme entry.

use crate::support::{left_the_game, shared_card_db};
use engine::database::card_db::CardDatabase;
use engine::game::derived_views::derive_filtered_views;
use engine::game::match_flow::apply_trusted_match_forfeit;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{
    filter_events_for_viewer, filter_state_for_viewer, HIDDEN_CARD_NAME,
};
use engine::types::ability::{EffectKind, PileSource, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    GameState, LibraryPlacementContinuation, PersistedGameState, PileElectionPurpose, PileSide,
    StackEntryKind, WaitingFor,
};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::match_config::{MatchConfig, MatchForfeitCause, MatchPhase, MatchType};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::PlayerId;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

fn fixture() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture must be present")
}

fn seed(scenario: &mut GameScenario, count: usize) -> Vec<ObjectId> {
    (0..count)
        .rev()
        .map(|index| scenario.add_card_to_library_top(P0, &format!("Library card {index}")))
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

fn mana(scenario: &mut GameScenario) {
    scenario.with_mana_pool(
        P0,
        [ManaType::Blue, ManaType::Black, ManaType::Colorless]
            .into_iter()
            .flat_map(|mana| (0..7).map(move |_| ManaUnit::new(mana, ObjectId(0), false, vec![])))
            .collect(),
    );
}

fn partition(
    runner: &mut GameRunner,
    separator: PlayerId,
    cards: &[ObjectId],
    pile_a: &[ObjectId],
) -> Vec<GameEvent> {
    let WaitingFor::SeparatePilesPartition {
        player, eligible, ..
    } = &runner.state().waiting_for
    else {
        panic!("expected a partition, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(*player, separator);
    assert_eq!(eligible.iter().copied().collect::<Vec<_>>(), cards);
    runner
        .act(GameAction::SubmitPilePartition {
            pile_a: pile_a.to_vec(),
        })
        .expect("partition accepted")
        .events
}

fn choose(runner: &mut GameRunner, chooser: PlayerId, pile: PileSide) -> Vec<GameEvent> {
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::SeparatePilesChoice { player, .. } if player == chooser
    ));
    let mut events = runner
        .act(GameAction::ChoosePile { pile })
        .expect("pile choice accepted")
        .events;
    while let Some(cards) = staged_order(runner) {
        events.extend(
            runner
                .act(GameAction::SelectCards { cards })
                .unwrap()
                .events,
        );
    }
    events
}

fn staged_order(runner: &GameRunner) -> Option<Vec<ObjectId>> {
    match &runner.state().waiting_for {
        WaitingFor::DigRestSplitChoice {
            cards,
            completion: Some(LibraryPlacementContinuation::ApprovedBatch { .. }),
            ..
        } => Some(cards.clone()),
        _ => None,
    }
}

fn assert_zones(runner: &GameRunner, cards: &[ObjectId], zone: Zone) {
    for id in cards {
        assert_eq!(runner.state().objects[id].zone, zone, "{id:?}");
    }
}

/// CR 800.4a: the cards left the game with their owner.
fn assert_left_the_game(runner: &GameRunner, cards: &[ObjectId]) {
    for id in cards {
        assert!(left_the_game(runner.state(), *id), "{id:?}");
    }
}

fn finished(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().resolving_stack_entry.is_none());
    assert!(runner.state().private_library_piles.is_none());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn assert_rejected_pile_saves(state: &GameState, mutations: &[(&str, serde_json::Value)]) {
    let raw = serde_json::to_value(PersistedGameState::Raw(Box::new(state.clone()))).unwrap();
    let trusted = serde_json::to_value(PersistedGameState::capture(state.clone())).unwrap();
    for (save, prefix) in [(&raw, ""), (&trusted, "/state")] {
        for (path, value) in mutations {
            let mut mutated = save.clone();
            let slot = mutated
                .pointer_mut(&format!("{prefix}{path}"))
                .unwrap_or_else(|| panic!("missing mutation field {prefix}{path}"));
            *slot = value.clone();
            let error = serde_json::from_value::<PersistedGameState>(mutated)
                .expect_err("mismatched private library pile authority must fail at decode");
            assert!(
                error
                    .to_string()
                    .contains("private library pile resolution authority"),
                "{prefix}{path} rejected for the wrong reason: {error}"
            );
        }
    }
}

fn restore_pile_save(state: &GameState, trusted: bool) -> GameRunner {
    let save = if trusted {
        PersistedGameState::capture(state.clone())
    } else {
        PersistedGameState::Raw(Box::new(state.clone()))
    };
    let saved = serde_json::to_value(save).unwrap();
    let snapshot = serde_json::from_value::<PersistedGameState>(saved)
        .unwrap()
        .into_game_state()
        .unwrap();
    GameRunner::from_state(snapshot)
}

fn ransom_at_partition(match_type: MatchType) -> GameRunner {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Sauron's Ransom", Zone::Hand, fixture());
    let cards = seed(&mut scenario, 4);
    mana(&mut scenario);
    let mut runner = scenario.build();
    runner.state_mut().set_match_config(MatchConfig {
        match_type,
        ..Default::default()
    });
    runner.cast(spell).resolve();
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::SeparatePilesPartition { player: P1, eligible, .. }
            if eligible.iter().copied().eq(cards)
    ));
    assert!(runner.state().private_library_piles.is_some());
    runner
}

fn assert_terminal_pile_save(state: &GameState) {
    let terminal_wait = WaitingFor::GameOver { winner: Some(P0) };
    assert_eq!(state.waiting_for, terminal_wait);
    for trusted in [false, true] {
        let restored = restore_pile_save(state, trusted);
        assert_eq!(restored.state().waiting_for, terminal_wait);
        assert_eq!(
            restored.state().match_forfeit_result,
            state.match_forfeit_result
        );
        assert!(restored.state().private_library_piles.is_none());
    }
    assert!(state.private_library_piles.is_none());
}

#[test]
fn trusted_match_forfeit_during_private_partition_round_trips() {
    let mut runner = ransom_at_partition(MatchType::Bo3);
    let events =
        apply_trusted_match_forfeit(runner.state_mut(), P1, MatchForfeitCause::MatchConcede)
            .expect("trusted match forfeit at the private partition");
    assert_eq!(events, vec![GameEvent::GameOver { winner: Some(P0) }]);
    assert_eq!(runner.state().match_phase, MatchPhase::Completed);
    assert_terminal_pile_save(runner.state());
}

#[test]
fn concession_during_private_partition_round_trips() {
    let mut runner = ransom_at_partition(MatchType::Bo1);
    runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    assert!(!runner.state().players[0].is_eliminated);
    assert_terminal_pile_save(runner.state());
}

fn assert_retired_pile_reveals(state: &GameState, old: &[ObjectIncarnationRef]) {
    for card in old {
        assert_ne!(state.objects[&card.object_id].incarnation, card.incarnation);
        assert!(!state.revealed_cards.contains(&card.object_id));
        assert!(!state.public_revealed_cards.contains(&card.object_id));
        assert!(!state.holds_stack_bound_reveal(card.object_id));
    }
    let saves = serde_json::to_value(state).unwrap();
    let publications = saves["unindexed_library_pile_reveals"].as_object();
    assert!(
        publications.is_none_or(|publications| publications.values().all(|cards| {
            let cards: Vec<ObjectIncarnationRef> = serde_json::from_value(cards.clone()).unwrap();
            old.iter()
                .all(|old| !cards.iter().any(|card| card.object_id == old.object_id))
        }))
    );
}

fn replay_receipt(
    checkpoint: engine::types::game_state::GameState,
    actor: PlayerId,
    action: GameAction,
    events: &[GameEvent],
) -> engine::game::replay::ReplayPlayer {
    use engine::types::replay::{ReplayHeader, ReplayLog};
    let mut replay = ReplayLog::new(ReplayHeader {
        accepted_registrations: None,
        format_config: FormatConfig::standard(),
        match_config: Default::default(),
        player_count: checkpoint.players.len() as u8,
        first_player: Some(0),
        seed: 42,
        deck_data: None,
    });
    replay.push_action_with_events(actor, action, events);
    // Round-trip the persisted recording before inspecting its viewer-facing history.
    let wire = serde_json::to_string(&replay).unwrap();
    engine::game::replay::ReplayPlayer::from_test_checkpoint(
        serde_json::from_str(&wire).unwrap(),
        checkpoint,
    )
}

#[test]
fn historical_private_pile_partition_keeps_its_original_look_audience() {
    use engine::types::events::LibraryPileOperation;
    use engine::types::game_state::LoopDetectionMode;

    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Fortune's Favor", Zone::Hand, fixture());
    let cards = seed(&mut scenario, 4);
    mana(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(spell).target_player(P2).resolve();
    // Give P1 private-view access when the separator submits. Then let P3
    // control the same looker both while the choice is open and after it finishes.
    runner.state_mut().active_player = P2;
    runner.state_mut().turn_decision_controller = Some(P1);
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let submission = GameAction::SubmitPilePartition {
        pile_a: cards[..2].to_vec(),
    };
    let checkpoint = runner.state().clone();
    let events = partition(&mut runner, P2, &cards, &cards[..2]);
    let mut replay = replay_receipt(checkpoint, P1, submission, &events);
    assert!(matches!(
        replay.seek(1).unwrap().waiting_for,
        WaitingFor::SeparatePilesChoice { .. }
    ));
    let trace = engine::game::play_trace_view(runner.state()).expect("recorded play trace");
    let trace_entry = trace
        .entries
        .iter()
        .find(|entry| entry.pile_disclosure.is_some())
        .expect("trace recorded the partition");
    runner.state_mut().turn_decision_controller = Some(P3);
    let later_controller = filter_state_for_viewer(runner.state(), P3);
    assert!(matches!(
        later_controller.waiting_for,
        WaitingFor::SeparatePilesChoice { current, .. }
            if current.pile_a.iter().copied().eq([ObjectId(0); 2])
    ));
    let verify = |state: &engine::types::game_state::GameState| {
        for (viewer, expected) in [
            (P0, vec![ObjectId(0); 2]),
            (P1, cards[..2].to_vec()),
            (P2, cards[..2].to_vec()),
            (P3, vec![ObjectId(0); 2]),
        ] {
            let projected = filter_events_for_viewer(&events, state, viewer);
            let disclosure = projected
                .iter()
                .find_map(|event| match event {
                    GameEvent::LibraryPileDisclosed(disclosure)
                        if disclosure.operation == LibraryPileOperation::Partition =>
                    {
                        Some(disclosure.as_ref())
                    }
                    _ => None,
                })
                .expect("public partition receipt");
            assert_eq!(disclosure.private_cards, expected);
            assert_eq!(
                disclosure.face_up_names,
                ["Library card 2", "Library card 3"]
            );
            let replay_entry = replay.action_at_for_viewer(0, Some(viewer)).unwrap();
            assert_eq!(
                replay_entry.pile_disclosures,
                std::slice::from_ref(disclosure)
            );
            assert_eq!(
                replay_entry.action,
                GameAction::SubmitPilePartition { pile_a: expected }
            );
            assert_eq!(
                trace_entry
                    .for_viewer(Some(viewer))
                    .pile_disclosure
                    .as_deref(),
                Some(disclosure),
            );
        }
    };
    verify(runner.state());

    // The disposition has a separate audience: P3 now controls the owner,
    // and sees the hand arrivals while the original looker's controller doesn't.
    runner.state_mut().active_player = P0;
    runner
        .act(GameAction::ChoosePile { pile: PileSide::A })
        .unwrap();
    let order = staged_order(&runner).expect("the two graveyard arrivals must be ordered");
    let deliveries = runner
        .act(GameAction::SelectCards { cards: order })
        .unwrap();
    let log_json = serde_json::to_string(&deliveries.log_entries).unwrap();
    assert!(!log_json.contains("Library card 0"));
    assert!(!log_json.contains("Library card 1"));
    assert!(log_json.contains("Library card 2"));
    assert!(log_json.contains("Library card 3"));
    finished(&runner);
    runner.state_mut().turn_decision_controller = Some(P1);
    verify(runner.state());
    let historical_state = filter_state_for_viewer(runner.state(), P1);
    assert!(historical_state
        .zone_changes_this_turn
        .iter()
        .all(|record| { record.to_zone != Zone::Hand || !cards[..2].contains(&record.object_id) }));
    for (viewer, expected_in_hand) in [(P0, 2), (P1, 0), (P2, 0), (P3, 2)] {
        let projected = filter_events_for_viewer(&deliveries.events, runner.state(), viewer);
        assert_eq!(
            projected.iter().filter(|event| matches!(
                event, GameEvent::ZoneChanged { object_id, from: Some(Zone::Library), to: Zone::Hand, .. }
                if cards[..2].contains(object_id)
            )).count(),
            expected_in_hand,
            "hand arrival audience follows the owner at delivery"
        );
        assert_eq!(
            projected.iter().filter(|event| matches!(
                event, GameEvent::ZoneChanged { object_id, from: Some(Zone::Library), to: Zone::Graveyard, .. }
                if cards[2..].contains(object_id)
            )).count(),
            2,
            "graveyard arrivals are public"
        );
    }
}

#[test]
fn fortunes_favor_replacement_shuffle_keeps_approved_sibling_moves() {
    for colossus_first in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let spell = scenario.add_real_card(P0, "Fortune's Favor", Zone::Hand, fixture());
        let trickster =
            scenario.add_real_card(P1, "Cosi's Trickster", Zone::Battlefield, fixture());
        let names = if colossus_first {
            ["Darksteel Colossus", "Island"]
        } else {
            ["Island", "Darksteel Colossus"]
        };
        let first = scenario.add_real_card(P0, names[0], Zone::Library, fixture());
        let second = scenario.add_real_card(P0, names[1], Zone::Library, fixture());
        let hidden = seed(&mut scenario, 2);
        let (colossus, island) = if colossus_first {
            (first, second)
        } else {
            (second, first)
        };
        assert_eq!(colossus < island, colossus_first);
        mana(&mut scenario);
        let mut runner = scenario.build();
        runner.cast(spell).target_player(P1).resolve();
        let cards = runner
            .state()
            .library_of(P0)
            .iter()
            .copied()
            .collect::<Vec<_>>();
        partition(&mut runner, P1, &cards, &hidden);
        let events = runner
            .act(GameAction::ChoosePile { pile: PileSide::A })
            .unwrap()
            .events;
        assert!(
            staged_order(&runner).is_none(),
            "only Island still goes to the graveyard"
        );
        assert_one_colossus_shuffle(&events, colossus);
        assert_eq!(
            runner
                .state()
                .stack
                .iter()
                .filter(|entry| {
                    entry.source_id == trickster
                        && entry.controller == P1
                        && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
                })
                .count(),
            1,
            "one shuffle triggers Trickster once"
        );
        assert_zones(&runner, &[colossus], Zone::Library);
        assert_zones(&runner, &[island], Zone::Graveyard);
        assert_zones(&runner, &hidden, Zone::Hand);
        assert!(runner.state().private_library_piles.is_none());
    }
}

fn assert_one_colossus_shuffle(events: &[GameEvent], colossus: ObjectId) {
    let reveal = events
        .iter()
        .position(|event| {
            matches!(
                event, GameEvent::CardsRevealed { card_ids, .. } if card_ids.contains(&colossus)
            )
        })
        .expect("Colossus is revealed");
    let shuffle = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| {
            matches!(
                event,
                GameEvent::PlayerPerformedAction {
                    player_id: P0,
                    action: engine::types::events::PlayerActionKind::ShuffledLibrary,
                    ..
                }
            )
            .then_some(index)
        })
        .collect::<Vec<_>>();
    assert_eq!(
        shuffle.len(),
        1,
        "one replacement instruction shuffles once"
    );
    assert!(
        reveal < shuffle[0],
        "Colossus is revealed before the shuffle"
    );
}

#[test]
fn darksteel_colossus_lone_discard_shuffles_once() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let colossus = scenario.add_real_card(P0, "Darksteel Colossus", Zone::Hand, fixture());
    let trickster = scenario.add_real_card(P1, "Cosi's Trickster", Zone::Battlefield, fixture());
    let discard = scenario.add_real_card(P0, "Raven's Crime", Zone::Hand, fixture());
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![])],
    );
    let mut runner = scenario.build();
    let mut cast = runner.cast(discard).target_player(P0).commit();
    let caster = &cast.state().players[P0.0 as usize];
    assert!(
        caster.mana_pool.is_empty(),
        "Raven's Crime costs the one black mana"
    );
    assert!(caster.hand.iter().copied().eq([colossus]));
    cast.act(GameAction::PassPriority).unwrap();
    let events = cast.act(GameAction::PassPriority).unwrap().events;
    assert_one_colossus_shuffle(&events, colossus);
    assert_eq!(
        cast.state().stack.len(),
        1,
        "one shuffle triggers Trickster once"
    );
    let trigger = cast.state().stack.back().unwrap();
    assert!(matches!(
        trigger.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    assert_eq!(trigger.source_id, trickster);
    assert_eq!(trigger.controller, P1);
    let outcome = cast.accept_optional().resolve();
    outcome.assert_counters(trickster, CounterType::Plus1Plus1, 1);
    assert!(runner.state().library_of(P0).contains(&colossus));
    finished(&runner);
}

fn pending_fortunes_favor_graveyard_order() -> (GameRunner, Vec<ObjectId>) {
    pending_fortunes_favor_graveyard_order_with_positions(false)
}

fn pending_fortunes_favor_graveyard_order_with_positions(
    swap_library_positions: bool,
) -> (GameRunner, Vec<ObjectId>) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Fortune's Favor", Zone::Hand, fixture());
    let cards = seed(&mut scenario, 4);
    mana(&mut scenario);
    let mut runner = scenario.build();
    let mut library_order = cards.clone();
    if swap_library_positions {
        library_order.swap(0, 1);
        library_order.swap(1, 2);
        // allow-raw-zone: test setup permutes the same card objects before the cast.
        *runner.state_mut().library_of_mut(P0) = library_order.iter().copied().collect();
    }
    let hidden_in_library_order = library_order
        .iter()
        .copied()
        .filter(|id| cards[..2].contains(id))
        .collect::<Vec<_>>();
    runner.cast(spell).target_player(P1).resolve();
    partition(&mut runner, P1, &library_order, &hidden_in_library_order);
    runner
        .act(GameAction::ChoosePile { pile: PileSide::B })
        .unwrap();
    (runner, cards)
}

#[test]
fn fortunes_favor_orders_approved_graveyard_arrivals_after_restore() {
    let (runner, cards) = pending_fortunes_favor_graveyard_order();
    let hidden = &cards[..2];
    let order = staged_order(&runner).expect("two approved arrivals need an order");
    assert_eq!(order.len(), 2);
    assert!(hidden.iter().all(|card| order.contains(card)));
    assert_zones(&runner, &cards, Zone::Library);

    let state = runner.state();
    let arranger = filter_state_for_viewer(state, P0);
    let bystander = filter_state_for_viewer(state, P2);
    let arranger_views = derive_filtered_views(state, &arranger, Some(P0));
    assert_eq!(
        arranger_views.arrangement_destination,
        Some(Zone::Graveyard)
    );
    assert_eq!(
        arranger_views.graveyard_arrangement_names.len(),
        hidden.len()
    );
    for id in hidden {
        assert_eq!(arranger.objects[id].name, HIDDEN_CARD_NAME);
        assert_eq!(
            arranger_views.graveyard_arrangement_names[id],
            state.objects[id].name
        );
        assert_eq!(bystander.objects[id].name, HIDDEN_CARD_NAME);
    }
    assert!(derive_filtered_views(state, &bystander, Some(P2))
        .graveyard_arrangement_names
        .is_empty());
    for reverse in [false, true] {
        let mut runner = restore_pile_save(state, reverse);
        let mut chosen = order.clone();
        if reverse {
            chosen.reverse();
        }
        runner
            .act(GameAction::SelectCards {
                cards: chosen.clone(),
            })
            .unwrap();
        assert_eq!(
            runner
                .state()
                .graveyard_of(P0)
                .iter()
                .copied()
                .filter(|id| hidden.contains(id))
                .collect::<Vec<_>>(),
            chosen,
        );
        assert_zones(&runner, &cards[2..], Zone::Hand);
        finished(&runner);
    }
}

#[test]
fn fortunes_favor_graveyard_arrangement_hides_original_library_positions() {
    let (original, cards) = pending_fortunes_favor_graveyard_order_with_positions(false);
    let (permuted, _) = pending_fortunes_favor_graveyard_order_with_positions(true);
    assert_ne!(
        original.state().library_of(P0),
        permuted.state().library_of(P0)
    );
    let project = |runner: &GameRunner| {
        let state = runner.state();
        let filtered = filter_state_for_viewer(state, P0);
        let views = derive_filtered_views(state, &filtered, Some(P0));
        assert_eq!(views.graveyard_arrangement_names.len(), 2);
        for id in &cards[..2] {
            assert_eq!(
                views.graveyard_arrangement_names[id],
                state.objects[id].name
            );
        }
        assert!(
            matches!(&filtered.waiting_for, WaitingFor::DigRestSplitChoice { cards: offered, .. }
            if offered.as_slice() == &cards[..2])
        );
        serde_json::to_value((&filtered, &views)).unwrap()
    };
    assert_eq!(project(&original), project(&permuted));

    let mut chosen = cards[..2].to_vec();
    for mut runner in [original, permuted] {
        runner
            .act(GameAction::SelectCards {
                cards: chosen.clone(),
            })
            .unwrap();
        assert_eq!(
            runner
                .state()
                .graveyard_of(P0)
                .iter()
                .copied()
                .filter(|id| cards[..2].contains(id))
                .collect::<Vec<_>>(),
            chosen
        );
        finished(&runner);
        chosen.reverse();
    }
}

#[test]
fn fortunes_favor_graveyard_arranger_can_concede_in_a_three_player_game() {
    let (mut runner, cards) = pending_fortunes_favor_graveyard_order();
    assert!(staged_order(&runner).is_some());
    runner.act(GameAction::Concede { player_id: P0 }).unwrap();
    assert!(runner.state().private_library_piles.is_none());
    assert!(runner.state().active_batch_delivery().is_none());
    assert_left_the_game(&runner, &cards);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player != P0
    ));
}

#[test]
fn fortunes_favor_ai_graveyard_order_is_private_in_bystander_replay() {
    use engine::types::events::LibraryPileOperation;

    let (mut runner, _) = pending_fortunes_favor_graveyard_order();
    let expected = staged_order(&runner).expect("an actual order prompt");
    let candidates = engine::ai_support::validated_candidate_actions(runner.state());
    assert_eq!(candidates.len(), 1);
    let action = candidates.into_iter().next().unwrap().action;
    assert_eq!(
        action,
        GameAction::SelectCards {
            cards: expected.clone()
        }
    );
    let checkpoint = runner.state().clone();
    let events = runner.act(action.clone()).unwrap().events;
    let replay = replay_receipt(checkpoint, P0, action.clone(), &events);
    let owner = replay.action_at_for_viewer(0, Some(P0)).unwrap();
    let bystander = replay.action_at_for_viewer(0, Some(P2)).unwrap();
    assert_eq!(owner.action, action);
    assert_eq!(
        bystander.action,
        GameAction::SelectCards {
            cards: vec![ObjectId(0); expected.len()]
        }
    );
    let order = bystander
        .pile_disclosures
        .iter()
        .find(|disclosure| disclosure.operation == LibraryPileOperation::GraveyardOrder)
        .expect("the recording retains a projected arrangement event");
    assert_eq!(order.private_cards, vec![ObjectId(0); expected.len()]);
    assert_eq!(
        runner
            .state()
            .graveyard_of(P0)
            .iter()
            .copied()
            .filter(|id| expected.contains(id))
            .collect::<Vec<_>>(),
        expected
    );
    finished(&runner);
}

#[test]
fn fortunes_favor_reads_the_announced_separator_and_allows_both_empty_sides() {
    for (all_face_down, choose_empty) in
        [(true, false), (true, true), (false, false), (false, true)]
    {
        let mut scenario = GameScenario::new_n_player(4, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let spell = scenario.add_real_card(P0, "Fortune's Favor", Zone::Hand, fixture());
        let cards = seed(&mut scenario, 4);
        mana(&mut scenario);
        let mut runner = scenario.build();
        runner.cast(spell).target_player(P2).resolve();

        let pile_a = if all_face_down { cards.as_slice() } else { &[] };
        partition(&mut runner, P2, &cards, pile_a);
        let side = if all_face_down != choose_empty {
            PileSide::A
        } else {
            PileSide::B
        };
        choose(&mut runner, P0, side);
        assert_zones(
            &runner,
            &cards,
            if choose_empty {
                Zone::Graveyard
            } else {
                Zone::Hand
            },
        );
        finished(&runner);
    }
}

#[test]
fn sauron_elects_the_separator_and_tempts_once_after_the_piles_settle() {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Sauron's Ransom", Zone::Hand, fixture());
    let library = seed(&mut scenario, 5);
    let cards = &library[..4];
    mana(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(spell).resolve();
    let WaitingFor::SeparatePilesChooseOpponent {
        player,
        purpose,
        candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("Sauron's Ransom must ask its controller to elect a separator");
    };
    assert_eq!(*player, P0);
    assert_eq!(*purpose, Some(PileElectionPurpose::Separator));
    assert_eq!(candidates, &[P1, P2, P3]);
    runner
        .act(GameAction::ChoosePileOpponent { opponent: P3 })
        .unwrap();
    use serde_json::{json, Value};

    let mut stale_frame = runner.state().private_library_piles.clone().unwrap();
    stale_frame.cards[0].incarnation += 1;
    stale_frame
        .look
        .as_mut()
        .unwrap()
        .cards
        .clone_from(&stale_frame.cards);
    assert_rejected_pile_saves(
        runner.state(),
        &[
            ("/private_library_piles", Value::Null),
            ("/waiting_for/data/player", json!(P2)),
            ("/waiting_for/data/eligible", json!(&cards[..3])),
            ("/private_library_piles", json!(stale_frame)),
            ("/private_library_piles/look/cards", json!([])),
        ],
    );
    let mut off_cohort = runner.state().clone();
    let fifth = off_cohort.disclosed_occurrences(&library[4..])[0];
    let frame = off_cohort.private_library_piles.as_mut().unwrap();
    frame.cards[0] = fifth;
    frame.look.as_mut().unwrap().cards[0] = fifth;
    let WaitingFor::SeparatePilesPartition { eligible, .. } = &mut off_cohort.waiting_for else {
        panic!("expected a live partition prompt");
    };
    eligible.set(0, fifth.object_id);
    for save in [
        PersistedGameState::Raw(Box::new(off_cohort.clone())),
        PersistedGameState::capture(off_cohort),
    ] {
        assert!(serde_json::from_value::<PersistedGameState>(json!(save))
            .unwrap_err()
            .to_string()
            .contains("private library pile resolution authority"));
    }
    let mut over_count = runner.state().clone();
    let frame = over_count.private_library_piles.as_mut().unwrap();
    let PileSource::RevealedFromLibraryTop { count, .. } = &mut frame.source else {
        panic!("Ransom looks at the top of the library");
    };
    *count = 3;
    let WaitingFor::SeparatePilesPartition { pile_source, .. } = &mut over_count.waiting_for else {
        panic!("the partition prompt must still be live");
    };
    *pile_source = frame.source;
    let save = serde_json::to_value(PersistedGameState::Raw(Box::new(over_count))).unwrap();
    assert!(serde_json::from_value::<PersistedGameState>(save)
        .unwrap_err()
        .to_string()
        .contains("private library pile resolution authority"));

    for trusted in [false, true] {
        let mut restored = restore_pile_save(runner.state(), trusted);
        partition(&mut restored, P3, cards, &cards[..2]);
        assert_eq!(restored.state().ring_level.get(&P0), None);
        assert_rejected_pile_saves(
            restored.state(),
            &[
                ("/private_library_piles", Value::Null),
                ("/waiting_for/data/player", json!(P1)),
                ("/waiting_for/data/current/pile_a", json!([])),
                ("/private_library_piles/partition_audience", json!([P3, P1])),
            ],
        );
        let mut restored = restore_pile_save(restored.state(), trusted);
        let events = choose(&mut restored, P0, PileSide::A);
        assert_zones(&restored, &cards[..2], Zone::Hand);
        assert_zones(&restored, &cards[2..], Zone::Graveyard);
        assert_eq!(restored.state().ring_level.get(&P0), Some(&1));
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, GameEvent::RingTemptsYou { .. }))
                .count(),
            1
        );
        finished(&restored);
    }
}

#[test]
fn real_private_pile_partition_prompts_publish_the_authoritative_chooser_role() {
    use engine::types::game_state::PileChooserRole;
    use serde_json::json;

    for (name, separator, role, wire) in [
        (
            "Riddles in the Dark",
            None,
            PileChooserRole::Opponent,
            json!({"kind": "Opponent"}),
        ),
        (
            "Fortune's Favor",
            Some(P2),
            PileChooserRole::Seat(P0),
            json!({"kind": "Seat", "player": P0}),
        ),
    ] {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let spell = scenario.add_real_card(P0, name, Zone::Hand, fixture());
        seed(&mut scenario, 4);
        mana(&mut scenario);
        let mut runner = scenario.build();
        if let Some(separator) = separator {
            runner.cast(spell).target_player(separator).resolve();
        } else {
            runner.cast(spell).resolve();
        }
        let prompt = &runner.state().waiting_for;
        assert!(
            matches!(prompt, WaitingFor::SeparatePilesPartition { chooser, .. } if *chooser == role)
        );
        assert_eq!(json!(prompt)["data"]["chooser"], wire);
        if role == PileChooserRole::Opponent {
            runner
                .act(GameAction::SubmitPilePartition { pile_a: Vec::new() })
                .unwrap();
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::SeparatePilesChooseOpponent {
                    purpose: Some(PileElectionPurpose::Chooser),
                    ..
                }
            ));
        }
    }
}

#[test]
fn riddles_elects_a_chooser_then_preserves_the_partition_when_the_chooser_leaves() {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Riddles in the Dark", Zone::Hand, fixture());
    let cards = seed(&mut scenario, 4);
    mana(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(spell).resolve();
    partition(&mut runner, P0, &cards, &cards[..3]);
    runner
        .act(GameAction::ChoosePileOpponent { opponent: P1 })
        .unwrap();
    engine::game::engine::apply(
        runner.state_mut(),
        P1,
        GameAction::Concede { player_id: P1 },
    )
    .unwrap();
    let WaitingFor::SeparatePilesChooseOpponent {
        purpose,
        candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("the departed chooser must be replaced through an election");
    };
    assert_eq!(*purpose, Some(PileElectionPurpose::Chooser));
    assert_eq!(candidates, &[P2, P3]);
    runner
        .act(GameAction::ChoosePileOpponent { opponent: P3 })
        .unwrap();
    choose(&mut runner, P3, PileSide::B);
    assert_zones(&runner, &cards[..3], Zone::Graveyard);
    assert_zones(&runner, &cards[3..], Zone::Hand);
    finished(&runner);
}

#[test]
fn riddles_publishes_both_printed_faces_to_the_chooser() {
    assert_riddles_printed_faces("Bala Ged Recovery", "Bala Ged Sanctuary", None);
}

#[test]
fn riddles_publishes_the_standalone_meld_back_to_the_chooser() {
    assert_riddles_printed_faces(
        "Bruna, the Fading Light",
        "Brisela, Voice of Nightmares",
        Some("Brisela, Voice of Nightmares"),
    );
}

fn assert_riddles_printed_faces(front: &str, back: &str, back_catalog_name: Option<&str>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Riddles in the Dark", Zone::Hand, fixture());
    let revealed = scenario.add_real_card(P0, front, Zone::Library, fixture());
    let gisela = scenario.add_real_card(P0, "Gisela, the Broken Blade", Zone::Library, fixture());
    let mut concealed = seed(&mut scenario, 2);
    concealed.push(gisela);
    mana(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(spell).resolve();
    let cards = runner
        .state()
        .library_of(P0)
        .iter()
        .copied()
        .collect::<Vec<_>>();
    partition(&mut runner, P0, &cards, &concealed);

    let state = runner.state();
    let projected = filter_state_for_viewer(state, P1);
    assert!(matches!(
        &projected.waiting_for,
        WaitingFor::SeparatePilesChoice { player, current, .. }
            if *player == P1 && current.pile_a.iter().copied().eq([ObjectId(0); 3])
    ));
    for id in &cards {
        assert_eq!(projected.objects[id].name, HIDDEN_CARD_NAME);
    }
    assert!(!projected.public_revealed_cards.contains(&revealed));

    let views = derive_filtered_views(state, &projected, Some(P1));
    let display = views.private_library_pile.expect("chooser's pile display");
    let name = format!("{front} // {back}");
    let identity = [name.as_str()];
    assert_eq!(
        views
            .public_pile_back_catalog_names
            .get(&name)
            .map(String::as_str),
        back_catalog_name,
    );
    assert!(!views
        .public_pile_back_catalog_names
        .contains_key("Gisela, the Broken Blade // Brisela, Voice of Nightmares"));
    assert_eq!(
        views.public_pile_back_catalog_names.len(),
        usize::from(back_catalog_name.is_some())
    );
    assert_eq!(display.face_down_count, 3);
    assert_eq!(display.face_up_names, identity);
    assert_eq!(
        views
            .stack_revealed_cards
            .values()
            .flatten()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        identity,
    );
    choose(&mut runner, P1, PileSide::B);
    assert_zones(&runner, &[revealed], Zone::Hand);
    finished(&runner);
}

#[test]
fn stack_pile_publication_sorts_names_independently_of_object_ids() {
    for names in [["Island", "Mountain"], ["Mountain", "Island"]] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let spell = scenario.add_real_card(P0, "Riddles in the Dark", Zone::Hand, fixture());
        let first = scenario.add_real_card(P0, names[0], Zone::Library, fixture());
        let second = scenario.add_real_card(P0, names[1], Zone::Library, fixture());
        assert!(first < second);
        mana(&mut scenario);
        let mut runner = scenario.build();
        runner.cast(spell).resolve();
        let cards = runner
            .state()
            .library_of(P0)
            .iter()
            .copied()
            .collect::<Vec<_>>();
        partition(&mut runner, P0, &cards, &[]);
        let state = runner.state();
        let projected = filter_state_for_viewer(state, P1);
        let views = derive_filtered_views(state, &projected, Some(P1));
        assert_eq!(
            views
                .stack_revealed_cards
                .values()
                .flatten()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["Island", "Mountain"],
        );
    }
}

#[test]
fn face_up_pile_reveals_names_without_positions_even_when_the_chooser_election_ends() {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Riddles in the Dark", Zone::Hand, fixture());
    let cards = seed(&mut scenario, 4);
    mana(&mut scenario);
    let initial = scenario.build();
    let face_down = [cards[0], cards[2]];
    let face_up = [cards[1], cards[3]];
    let expected_names = ["Library card 1", "Library card 3"];
    let mut first_observations = None;

    for library in [cards.clone(), vec![cards[1], cards[0], cards[3], cards[2]]] {
        let mut runner = GameRunner::from_state(initial.state().clone());
        *runner.state_mut().library_of_mut(P0) = library.iter().copied().collect();
        let cast = runner.cast(spell).resolve();
        let assert_separator_view = |runner: &GameRunner| {
            let separator = filter_state_for_viewer(runner.state(), P0);
            assert_eq!(
                separator.library_of(P0).iter().copied().collect::<Vec<_>>(),
                library
            );
            for (index, id) in cards.iter().enumerate() {
                assert_eq!(separator.objects[id].name, format!("Library card {index}"));
            }
        };
        assert_separator_view(&runner);
        let before = (
            serde_json::to_value(filter_state_for_viewer(runner.state(), P1)).unwrap(),
            filter_events_for_viewer(cast.events(), runner.state(), P1),
        );

        let partition_events = partition(&mut runner, P0, &library, &face_down);
        let WaitingFor::SeparatePilesChooseOpponent {
            purpose,
            candidates,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("partition must start a chooser election");
        };
        assert_eq!(*purpose, Some(PileElectionPurpose::Chooser));
        assert_eq!(candidates, &[P1, P2, P3]);
        assert_separator_view(&runner);

        let observe = |runner: &GameRunner, events: &[GameEvent]| {
            let state = runner.state();
            let projected = filter_state_for_viewer(state, P1);
            for id in &face_up {
                assert!(
                    !projected.public_revealed_cards.contains(id)
                        && !projected.revealed_cards.contains(id),
                    "the viewer's reveal sets must not identify a library occurrence"
                );
                assert_eq!(projected.objects[id].name, HIDDEN_CARD_NAME);
            }
            let views = derive_filtered_views(state, &projected, Some(P1));
            let names: Vec<_> = views
                .stack_revealed_cards
                .values()
                .flatten()
                .map(String::as_str)
                .collect();
            assert_eq!(names, expected_names);
            (
                serde_json::to_value(projected).unwrap(),
                filter_events_for_viewer(events, state, P1),
                views.stack_revealed_cards,
            )
        };
        let during = observe(&runner, &partition_events);
        assert!(during.1.iter().any(|event| matches!(
            event,
            GameEvent::CardsRevealed { card_ids, card_names, occurrences, .. }
                if card_ids.is_empty() && card_names == &expected_names && occurrences.is_empty()
        )));

        let mut choice = GameRunner::from_state(runner.state().clone());
        let choice_events = choice
            .act(GameAction::ChoosePileOpponent { opponent: P1 })
            .unwrap()
            .events;
        let projection = filter_state_for_viewer(choice.state(), P1);
        let WaitingFor::SeparatePilesChoice {
            player, current, ..
        } = projection.waiting_for
        else {
            panic!("the elected opponent must get the pile choice");
        };
        assert_eq!(player, P1);
        assert_eq!(
            current.pile_a.iter().copied().collect::<Vec<_>>(),
            [ObjectId(0); 2]
        );
        assert_eq!(
            current.pile_b.iter().copied().collect::<Vec<_>>(),
            [ObjectId(0); 2]
        );
        let at_choice = observe(&choice, &choice_events);

        let mut events = Vec::new();
        for player in [P2, P3] {
            engine::game::phasing::phase_out_player(runner.state_mut(), player, &mut events);
        }
        events.extend(
            engine::game::engine::apply(
                runner.state_mut(),
                P1,
                GameAction::Concede { player_id: P1 },
            )
            .unwrap()
            .events,
        );
        assert_zones(&runner, &cards, Zone::Library);
        finished(&runner);
        let after = observe(&runner, &events);

        if let Some((first_before, first_during, first_choice, first_after)) = &first_observations {
            assert!(
                first_before == &before,
                "viewer state disclosed the positions during partition"
            );
            assert!(
                first_during == &during,
                "viewer state or events disclosed the positions during the election"
            );
            assert!(
                first_choice == &at_choice,
                "viewer state or events disclosed the positions during the choice"
            );
            assert!(
                first_after == &after,
                "viewer state or events disclosed the positions after completion"
            );
        } else {
            first_observations = Some((before, during, at_choice, after));
        }
        let old: Vec<_> = face_up
            .iter()
            .map(|&id| ObjectIncarnationRef::of(id, runner.state().objects[&id].incarnation))
            .collect();
        engine::game::library::resolve_and_apply_library_shuffle(
            runner.state_mut(),
            P0,
            &mut Vec::new(),
        )
        .unwrap();
        assert_retired_pile_reveals(runner.state(), &old);
        let projected = filter_state_for_viewer(runner.state(), P1);
        assert!(derive_filtered_views(runner.state(), &projected, Some(P1))
            .stack_revealed_cards
            .values()
            .flatten()
            .all(|name| !expected_names.contains(&name.as_str())));
    }
}

fn atris_with_announced_target() -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let atris = scenario.add_real_card(P0, "Atris, Oracle of Half-Truths", Zone::Hand, fixture());
    let cards = seed(&mut scenario, 3);
    mana(&mut scenario);
    let mut runner = scenario.build();
    let _ = runner.cast(atris).commit();
    runner.resolve_top();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { player: P0, .. }
    ));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P2)),
        })
        .unwrap();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "only one target slot"
    );
    (runner, atris, cards)
}

#[test]
fn atris_uses_the_trigger_controller_after_its_source_changes_control() {
    for all_face_down in [true, false] {
        let (mut runner, atris, cards) = atris_with_announced_target();
        let trigger = runner.state().stack.back().unwrap();
        assert!(matches!(
            trigger.kind,
            StackEntryKind::TriggeredAbility { .. }
        ));
        assert_eq!(trigger.source_id, atris);
        assert_eq!(trigger.controller, P0);
        // Change the ETB source's controller after announcing the trigger.
        let source = runner.state_mut().objects.get_mut(&atris).unwrap();
        source.base_controller = Some(P1);
        source.controller = P1;
        runner.resolve_top();
        let pile_a = if all_face_down { cards.as_slice() } else { &[] };
        partition(&mut runner, P2, &cards, pile_a);
        choose(
            &mut runner,
            P0,
            if all_face_down {
                PileSide::B
            } else {
                PileSide::A
            },
        );
        assert_zones(&runner, &cards, Zone::Graveyard);
        finished(&runner);
    }
}

#[test]
fn four_card_spells_allow_either_empty_pile_to_be_chosen() {
    for (name, separator, chooser) in [("Riddles in the Dark", P0, P1), ("Sauron's Ransom", P1, P0)]
    {
        for all_face_down in [true, false] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let spell = scenario.add_real_card(P0, name, Zone::Hand, fixture());
            let cards = seed(&mut scenario, 4);
            mana(&mut scenario);
            let mut runner = scenario.build();
            runner.cast(spell).resolve();

            let (pile_a, empty_side) = if all_face_down {
                (cards.as_slice(), PileSide::B)
            } else {
                (&[][..], PileSide::A)
            };
            partition(&mut runner, separator, &cards, pile_a);
            choose(&mut runner, chooser, empty_side);
            assert_zones(&runner, &cards, Zone::Graveyard);
            finished(&runner);
        }
    }
}

#[test]
fn atris_does_nothing_when_its_only_announced_target_leaves() {
    let (mut runner, atris, cards) = atris_with_announced_target();
    runner.act(GameAction::Concede { player_id: P2 }).unwrap();
    runner.resolve_top();
    assert_zones(&runner, &cards, Zone::Library);
    assert_zones(&runner, &[atris], Zone::Battlefield);
    finished(&runner);
}

#[test]
fn curator_waits_for_both_replacements_then_commits_the_mixed_batch_after_restore() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let db = fixture();
    let rest = scenario.add_real_card(P0, "Rest in Peace", Zone::Battlefield, db);
    let leyline = scenario.add_real_card(P1, "Leyline of the Void", Zone::Battlefield, db);
    let curator = scenario.add_real_card(P0, "Curator of Destinies", Zone::Hand, db);
    let cards = seed(&mut scenario, 5);
    mana(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(curator).resolve();
    if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        runner.resolve_top();
    }
    partition(&mut runner, P0, &cards, &cards[..4]);
    choose(&mut runner, P1, PileSide::A);
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &runner.state().waiting_for
    else {
        panic!("the graveyard member requires both redirects");
    };
    assert_eq!(*player, P0);
    assert!(candidates
        .iter()
        .any(|candidate| candidate.source_id == leyline));
    let answer = candidates
        .iter()
        .position(|candidate| candidate.source_id == rest)
        .unwrap();
    assert_zones(&runner, &cards, Zone::Library);

    assert_rejected_pile_saves(
        runner.state(),
        &[
            ("/private_library_piles", serde_json::Value::Null),
            (
                "/private_library_piles/partition/pile_b",
                serde_json::json!([]),
            ),
            ("/private_library_piles/look/looker", serde_json::json!(P1)),
        ],
    );
    for trusted in [false, true] {
        let mut restored = restore_pile_save(runner.state(), trusted);
        let result = restored
            .act(GameAction::ChooseReplacement { index: answer })
            .unwrap();
        assert_zones(&restored, &cards[..4], Zone::Hand);
        assert_zones(&restored, &cards[4..], Zone::Exile);
        assert_eq!(
            result
                .events
                .iter()
                .filter(|event| matches!(
                    event,
                    GameEvent::EffectResolved {
                        kind: EffectKind::SeparateIntoPiles,
                        ..
                    }
                ))
                .count(),
            1
        );
        finished(&restored);
    }
}

#[test]
fn choose_your_demise_sets_in_motion_and_commits_either_private_bottom_order() {
    let mut first_observation = None;
    let mut first_authorized_replay = None;
    for (reverse, face_down_count, hand_side) in [
        (false, 0, PileSide::A),
        (true, 0, PileSide::A),
        (true, 4, PileSide::B),
        (true, 2, PileSide::A),
        (true, 2, PileSide::B),
        (true, 1, PileSide::A),
        (true, 3, PileSide::B),
        (false, 3, PileSide::A),
    ] {
        let mut format = FormatConfig::archenemy();
        format.archenemy_player = Some(P0);
        let mut scenario = GameScenario::new_with_format(format, 2, 42);
        scenario.at_phase(Phase::Draw);
        let scheme = scenario.add_real_card(P0, "Choose Your Demise", Zone::Command, fixture());
        let cards = seed(&mut scenario, 6);
        let mut runner = scenario.build();
        let state = runner.state_mut();
        state.archenemy = Some(P0);
        state.objects.get_mut(&scheme).unwrap().face_down = true;
        state.command_zone.retain(|id| *id != scheme);
        state.scheme_deck.push_back(scheme);

        let events = runner.advance_to_phase_collecting_events(Phase::PreCombatMain);
        assert!(events.iter().any(|event| matches!(event, GameEvent::SchemeSetInMotion { scheme_id, .. } if *scheme_id == scheme)));
        engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
        runner.resolve_top();
        // A draw (if already pending) leaves exactly the four cards inspected by the scheme.
        assert!(runner.state().library_of(P0).len() >= 4);
        let top = runner
            .state()
            .library_of(P0)
            .iter()
            .copied()
            .take(4)
            .collect::<Vec<_>>();
        assert!(top.iter().all(|id| cards.contains(id)));
        let (pile_a, pile_b) = top.split_at(face_down_count);
        let (hand, bottom) = match hand_side {
            PileSide::A => (pile_a, pile_b),
            PileSide::B => (pile_b, pile_a),
        };
        partition(&mut runner, P0, &top, pile_a);
        let old_face_up_bottom: Vec<_> = runner
            .state()
            .private_library_piles
            .as_ref()
            .unwrap()
            .face_up
            .iter()
            .copied()
            .filter(|card| bottom.contains(&card.object_id))
            .collect();
        let old_bottom: Vec<_> = bottom
            .iter()
            .map(|id| ObjectIncarnationRef::of(*id, runner.state().objects[id].incarnation))
            .collect();
        choose(&mut runner, P1, hand_side);
        if let [single] = bottom {
            assert_eq!(old_face_up_bottom.len(), 1);
            assert_eq!(runner.state().library_of(P0).back(), Some(single));
            assert_zones(&runner, hand, Zone::Hand);
            assert_retired_pile_reveals(runner.state(), &old_face_up_bottom);
            finished(&runner);
            continue;
        }
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::DigRestSplitChoice {
                player: P0,
                bottom_count,
                ..
            } if bottom_count == bottom.len()
        ));
        assert_zones(&runner, &top, Zone::Library);
        assert_rejected_pile_saves(
            runner.state(),
            &[
                ("/private_library_piles", serde_json::Value::Null),
                ("/waiting_for/data/player", serde_json::json!(P1)),
                ("/waiting_for/data/cards/0", serde_json::json!(scheme)),
                (
                    "/private_library_piles/bottom_hand",
                    serde_json::json!([scheme]),
                ),
            ],
        );
        let mut runner = restore_pile_save(runner.state(), reverse);
        let mut order = bottom.to_vec();
        if reverse {
            order.reverse();
        }
        let checkpoint = runner.state().clone();
        let outcome = runner
            .act(GameAction::SelectCards {
                cards: order.clone(),
            })
            .unwrap();
        assert_eq!(
            outcome
                .events
                .iter()
                .filter(|event| matches!(
                    event,
                    GameEvent::EffectResolved {
                        kind: EffectKind::SeparateIntoPiles,
                        ..
                    }
                ))
                .count(),
            1
        );
        if face_down_count == 0 {
            let state = runner.state();
            let action = GameAction::SelectCards {
                cards: order.clone(),
            };
            let mut replay = replay_receipt(checkpoint, P0, action.clone(), &outcome.events);
            let replayed = replay.seek(1).expect("recorded order replays");
            assert_eq!(replayed.library_of(P0), state.library_of(P0));
            assert_eq!(
                filter_state_for_viewer(replayed, P1).library_of(P0),
                filter_state_for_viewer(state, P1).library_of(P0)
            );
            let public_replay = replay.action_at_for_viewer(0, Some(P1)).unwrap();
            let authorized_replay = replay.action_at_for_viewer(0, Some(P0)).unwrap();
            assert_eq!(authorized_replay.action, action);
            assert_eq!(
                public_replay.action,
                GameAction::SelectCards {
                    cards: vec![ObjectId(0); order.len()],
                }
            );
            assert_eq!(
                public_replay.pile_disclosures[0].face_up_names.len(),
                order.len()
            );
            let observation = (
                serde_json::to_value(filter_state_for_viewer(state, P1)).unwrap(),
                filter_events_for_viewer(&outcome.events, state, P1),
                serde_json::to_value(public_replay).unwrap(),
                outcome.log_entries.clone(),
            );
            if let Some(expected) = &first_observation {
                assert!(
                    expected == &observation,
                    "unauthorized viewer distinguished the bottom orders"
                );
                assert_ne!(
                    first_authorized_replay.as_ref(),
                    Some(&authorized_replay.action)
                );
            } else {
                first_observation = Some(observation);
                first_authorized_replay = Some(authorized_replay.action);
            }
        }
        if face_down_count == 2 {
            assert_retired_pile_reveals(runner.state(), &old_bottom);
        }
        assert_retired_pile_reveals(runner.state(), &old_face_up_bottom);
        assert_zones(&runner, hand, Zone::Hand);
        let bottom = runner
            .state()
            .library_of(P0)
            .iter()
            .copied()
            .rev()
            .take(order.len())
            .collect::<Vec<_>>();
        assert_eq!(bottom, order.into_iter().rev().collect::<Vec<_>>());
        finished(&runner);
    }
}

#[test]
fn restores_a_legacy_fact_or_fiction_pile_choice() {
    // Captured from upstream/main 681529a720, immediately after the opponent
    // submitted the first three of five revealed cards as pile A.
    let saved = include_str!("../fixtures/fact_or_fiction_pile_choice_681529a.json");
    let persisted: PersistedGameState = serde_json::from_str(saved).unwrap();
    let mut runner = GameRunner::from_state(persisted.into_game_state().unwrap());
    assert!(runner.state().private_library_piles.is_none());
    let WaitingFor::SeparatePilesChoice {
        current,
        source_id,
        pending,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("legacy save must restore directly at the pile choice");
    };
    assert_eq!(runner.state().objects[source_id].name, "Fact or Fiction");
    assert_eq!(current.subject, P1);
    assert!(pending.is_empty());
    let cards = runner
        .state()
        .library_of(P0)
        .iter()
        .copied()
        .collect::<Vec<_>>();
    assert_eq!(cards.len(), 5);
    assert_eq!(
        current.pile_a.iter().copied().collect::<Vec<_>>(),
        cards[..3]
    );
    assert_eq!(
        current.pile_b.iter().copied().collect::<Vec<_>>(),
        cards[3..]
    );
    choose(&mut runner, P0, PileSide::A);
    assert_zones(&runner, &cards[..3], Zone::Hand);
    assert_zones(&runner, &cards[3..], Zone::Graveyard);
    finished(&runner);
}

#[test]
fn fortunes_favor_does_nothing_when_its_only_announced_target_leaves() {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Fortune's Favor", Zone::Hand, fixture());
    let cards = seed(&mut scenario, 4);
    mana(&mut scenario);
    let mut runner = scenario.build();
    let _ = runner.cast(spell).target_player(P2).commit();
    let ability = runner.state().stack.back().unwrap().ability().unwrap();
    assert_eq!(ability.targets, [TargetRef::Player(P2)]);
    runner.act(GameAction::Concede { player_id: P2 }).unwrap();
    runner.resolve_top();
    assert_zones(&runner, &cards, Zone::Library);
    assert_zones(&runner, &[spell], Zone::Graveyard);
    finished(&runner);
}

#[test]
fn sauron_replaces_a_bound_separator_and_moves_the_look_grant() {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Sauron's Ransom", Zone::Hand, fixture());
    let cards = seed(&mut scenario, 4);
    mana(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(spell).resolve();
    runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    let WaitingFor::SeparatePilesChooseOpponent { candidates, .. } = &runner.state().waiting_for
    else {
        panic!("the departure must preserve the initial election");
    };
    assert_eq!(candidates, &[P2, P3]);
    runner
        .act(GameAction::ChoosePileOpponent { opponent: P2 })
        .unwrap();
    let first_look = runner
        .state()
        .private_library_piles
        .as_ref()
        .unwrap()
        .look
        .as_ref()
        .unwrap()
        .clone();
    assert_eq!(first_look.looker, P2);
    runner.act(GameAction::Concede { player_id: P2 }).unwrap();
    let new_look = runner
        .state()
        .private_library_piles
        .as_ref()
        .unwrap()
        .look
        .as_ref()
        .unwrap();
    assert_eq!(new_look.looker, P3);
    assert_eq!(first_look.cards, new_look.cards);
    partition(&mut runner, P3, &cards, &cards);
    choose(&mut runner, P0, PileSide::B);
    assert_zones(&runner, &cards, Zone::Graveyard);
    assert_eq!(runner.state().ring_level.get(&P0), Some(&1));
    finished(&runner);
}

#[test]
fn stolen_ransom_tempts_the_live_controller_when_the_library_owner_leaves() {
    use engine::types::game_state::CastPaymentMode;

    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let ransom = scenario.add_real_card(P0, "Sauron's Ransom", Zone::Hand, fixture());
    let commandeer = scenario.add_real_card(P1, "Commandeer", Zone::Hand, fixture());
    let p0_library = seed(&mut scenario, 4);
    let p1_library = [
        scenario.add_card_to_library_top(P1, "First"),
        scenario.add_card_to_library_top(P1, "Second"),
        scenario.add_card_to_library_top(P1, "Third"),
        scenario.add_card_to_library_top(P1, "Fourth"),
    ];
    mana(&mut scenario);
    scenario.with_mana_pool(
        P1,
        [ManaType::Blue, ManaType::Colorless]
            .into_iter()
            .flat_map(|color| (0..7).map(move |_| ManaUnit::new(color, ObjectId(0), false, vec![])))
            .collect(),
    );
    let mut runner = scenario.build();
    let _ = runner.cast(ransom).commit();
    runner.act(GameAction::PassPriority).unwrap();
    let card_id = runner.state().objects[&commandeer].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: commandeer,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    for _ in 0..20 {
        match &runner.state().waiting_for {
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(ransom)),
                    })
                    .unwrap();
            }
            WaitingFor::Priority { .. } | WaitingFor::ManaPayment { .. } => {
                runner.act(GameAction::PassPriority).unwrap();
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: false })
                    .unwrap();
            }
            WaitingFor::SeparatePilesChooseOpponent { player: P1, .. } => break,
            other => panic!("unexpected prompt resolving the stolen Ransom: {other:?}"),
        }
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::SeparatePilesChooseOpponent { player: P1, .. }
    ));
    runner
        .act(GameAction::ChoosePileOpponent { opponent: P2 })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::SeparatePilesPartition { player: P2, .. }
    ));
    let outcome = runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    assert!(runner.state().library_of(P1).is_empty());
    assert_left_the_game(&runner, &p1_library);
    assert_eq!(
        runner
            .state()
            .library_of(P0)
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        p0_library,
    );
    assert_eq!(runner.state().ring_level.get(&P0), Some(&1));
    assert_eq!(
        outcome
            .events
            .iter()
            .filter(|event| matches!(event, GameEvent::RingTemptsYou { .. }))
            .count(),
        1,
    );
    finished(&runner);
}

#[test]
fn departed_ransom_controller_drops_its_look_and_is_never_tempted() {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Sauron's Ransom", Zone::Hand, fixture());
    let cards = seed(&mut scenario, 4);
    mana(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(spell).resolve();
    runner
        .act(GameAction::ChoosePileOpponent { opponent: P1 })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::SeparatePilesPartition { player: P1, .. }
    ));

    let outcome = runner.act(GameAction::Concede { player_id: P0 }).unwrap();
    assert!(runner.state().library_of(P0).is_empty());
    assert_left_the_game(&runner, &cards);
    for id in &cards {
        assert!(outcome.events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { object_id, record, .. }
                if object_id == id
                    && record.departure == engine::types::game_state::ZoneDeparture::LeftGame
        )));
    }
    assert!(!runner.state().ring_level.contains_key(&P0));
    assert!(!outcome
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::RingTemptsYou { .. })));
    finished(&runner);
}

#[test]
fn elected_separator_cannot_be_the_controllers_teammate() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Sauron's Ransom", Zone::Hand, fixture());
    let cards = seed(&mut scenario, 4);
    mana(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(spell).resolve();
    let WaitingFor::SeparatePilesChooseOpponent { candidates, .. } = &runner.state().waiting_for
    else {
        panic!("two opposing players should require an election");
    };
    assert_eq!(candidates, &[P2, P3]);
    assert!(runner
        .act(GameAction::ChoosePileOpponent { opponent: P1 })
        .is_err());
    runner
        .act(GameAction::ChoosePileOpponent { opponent: P2 })
        .unwrap();
    partition(&mut runner, P2, &cards, &cards);
    choose(&mut runner, P0, PileSide::A);
    assert_zones(&runner, &cards, Zone::Hand);
    finished(&runner);
}

#[test]
fn curator_allows_either_empty_pile_after_its_trigger_source_leaves() {
    for all_face_down in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let curator = scenario.add_real_card(P0, "Curator of Destinies", Zone::Hand, fixture());
        let cards = seed(&mut scenario, 5);
        mana(&mut scenario);
        let mut runner = scenario.build();
        let _ = runner.cast(curator).commit();
        runner.act(GameAction::PassPriority).unwrap();
        runner.act(GameAction::PassPriority).unwrap();
        assert_zones(&runner, &[curator], Zone::Battlefield);
        let trigger = runner.state().stack.back().unwrap();
        assert!(matches!(
            trigger.kind,
            StackEntryKind::TriggeredAbility { .. }
        ));
        assert_eq!(trigger.source_id, curator);
        assert_eq!(trigger.controller, P0);
        use engine::game::zone_pipeline::{move_object_for_test, ZoneMoveRequest};
        assert!(!move_object_for_test(
            runner.state_mut(),
            ZoneMoveRequest::effect(curator, Zone::Exile, curator),
            &mut Vec::new(),
        ));
        assert_zones(&runner, &[curator], Zone::Exile);
        runner.resolve_top();
        let pile_a = if all_face_down { cards.as_slice() } else { &[] };
        partition(&mut runner, P0, &cards, pile_a);
        choose(
            &mut runner,
            P1,
            if all_face_down {
                PileSide::B
            } else {
                PileSide::A
            },
        );
        assert_zones(&runner, &cards, Zone::Graveyard);
        finished(&runner);
    }
}

#[test]
fn exhausted_initial_election_keeps_the_library_intact_and_resumes_the_ring_rider() {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Sauron's Ransom", Zone::Hand, fixture());
    let cards = seed(&mut scenario, 4);
    mana(&mut scenario);
    let mut runner = scenario.build();
    let mut setup_events = Vec::new();
    engine::game::phasing::phase_out_player(runner.state_mut(), P3, &mut setup_events);
    runner.cast(spell).resolve();
    let WaitingFor::SeparatePilesChooseOpponent { candidates, .. } = &runner.state().waiting_for
    else {
        panic!("the initial election must offer both choosable opponents");
    };
    assert_eq!(candidates, &[P1, P2]);
    engine::game::phasing::phase_out_player(runner.state_mut(), P2, &mut setup_events);

    let outcome = runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    assert!(outcome
        .events
        .iter()
        .all(|event| !matches!(event, GameEvent::CardsRevealed { .. })));
    assert_zones(&runner, &cards, Zone::Library);
    assert_eq!(runner.state().ring_level.get(&P0), Some(&1));
    finished(&runner);
}
