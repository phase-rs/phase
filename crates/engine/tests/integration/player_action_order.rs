use engine::database::{CardDatabase, ComboTable};
use engine::game::combat::AttackTarget;
use engine::game::engine::apply;
use engine::game::mana_sources::activatable_mana_source_selections;
use engine::game::replay::ReplayPlayer;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::EffectKind;
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    GameState, PersistedGameState, PlayerActionOrder, ReplacementChoiceKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replay::{
    ReplayHeader, ReplayLog, LIFE_AUCTION_FORMAT_VERSION, REPLAY_FORMAT_VERSION,
    STACK_EXIT_EXILE_FORMAT_VERSION,
};
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

fn db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture")
}

fn wheel_board(players: u8, spell: &str, mana: usize) -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, spell, Zone::Hand, db());
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); mana],
    );
    (scenario, spell)
}

fn draw_order(events: &[GameEvent]) -> Vec<PlayerId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CardDrawn { player_id, .. } => Some(*player_id),
            _ => None,
        })
        .collect()
}

fn shuffle_order(events: &[GameEvent]) -> Vec<PlayerId> {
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

fn assert_settled(state: &GameState) {
    assert!(state.stack.is_empty());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
}

fn timetwister_with_thief(library: usize, graveyard: usize) -> (GameRunner, ObjectId) {
    let (mut scenario, spell) = wheel_board(2, "Timetwister", 3);
    scenario.add_real_card(P1, "Notion Thief", Zone::Battlefield, db());
    scenario.with_library_top(P0, &["Card"; 20]);
    scenario.with_library_top(P1, &vec!["Card"; library]);
    scenario.with_graveyard(P1, &vec!["Card"; graveyard]);
    scenario.with_cards_in_hand(P1, &["Hand"; 3]);
    (scenario.build(), spell)
}

#[test]
fn timetwister_preserves_all_fourteen_draws_for_notion_thief() {
    let (mut runner, spell) = timetwister_with_thief(20, 0);
    let outcome = runner.cast(spell).resolve();
    assert_settled(outcome.state());
    assert_eq!(shuffle_order(outcome.events()), [P0, P1]);
    assert_eq!(draw_order(outcome.events()), [P1; 14]);
    assert!(outcome.state().players[0].hand.is_empty());
    // CR 608.2e: both players shuffle before the replacement can draw any cards.
    assert_eq!(outcome.state().players[1].hand.len(), 14);
}

#[test]
fn timetwister_refills_library_before_notion_thief_draws() {
    let (mut runner, spell) = timetwister_with_thief(5, 20);
    let outcome = runner.cast(spell).resolve();
    let state = outcome.state();
    assert!(state.stack.is_empty());
    assert!(state.players[1].graveyard.is_empty());
    // CR 608.2e + CR 704.5b: the refill precedes all draws, so no draw fails.
    assert!(!state.eliminated_players.contains(&P1));
    assert_eq!(state.players[1].hand.len(), 14);
    assert_settled(state);
}

fn assert_timetwister_rounds(players: u8) {
    let (mut scenario, spell) = wheel_board(players, "Timetwister", 3);
    let seats: Vec<_> = (0..players).map(PlayerId).collect();
    for &seat in &seats {
        scenario.with_library_top(seat, &["Card"; 12]);
    }
    let mut runner = scenario.build();
    let outcome = runner.cast(spell).resolve();
    assert_settled(outcome.state());
    let events = outcome.events();
    assert_seven_draws_after_shuffles(events, &seats);
}

/// CR 608.2e + CR 121.2c: the shuffle round finishes before the first draw,
/// and each player finishes their draws in turn order.
fn assert_seven_draws_after_shuffles(events: &[GameEvent], seats: &[PlayerId]) {
    assert_eq!(shuffle_order(events).as_slice(), seats);
    assert_eq!(
        draw_order(events),
        seats.iter().flat_map(|&seat| [seat; 7]).collect::<Vec<_>>()
    );
    let last_shuffle = events.iter().rposition(|event| {
        matches!(
            event,
            GameEvent::PlayerPerformedAction {
                action: PlayerActionKind::ShuffledLibrary,
                ..
            }
        )
    });
    let first_draw = events
        .iter()
        .position(|event| matches!(event, GameEvent::CardDrawn { .. }));
    assert!(last_shuffle.unwrap() < first_draw.unwrap());
}

#[test]
fn timetwister_two_players_finish_shuffling_before_drawing() {
    assert_timetwister_rounds(2);
}

#[test]
fn timetwister_four_players_finish_shuffling_before_drawing() {
    assert_timetwister_rounds(4);
}

fn zurzoth_attack_board() -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let zurzoth = scenario.add_real_card(P0, "Zurzoth, Chaos Rider", Zone::Battlefield, db());
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Card"; 10]);
    }
    for player in [P1, P2] {
        scenario.with_cards_in_hand(player, &["Hand"]);
    }
    (scenario, zurzoth)
}

fn attack_with_zurzoth(runner: &mut GameRunner, zurzoth: ObjectId) -> Vec<GameEvent> {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(zurzoth, AttackTarget::Player(P1))])
        .expect("Zurzoth attacks P1");
    assert_eq!(runner.state().stack.back().unwrap().source_id, zurzoth);
    (0..3)
        .flat_map(|_| {
            runner
                .act(GameAction::PassPriority)
                .expect("pass priority")
                .events
        })
        .collect()
}

/// CR 608.2e: P0 and P1 each discard once, after the last draw.
fn assert_discards_follow_draws(events: &[GameEvent]) {
    let discarded: Vec<_> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            GameEvent::Discarded { player_id, .. } => Some((index, *player_id)),
            _ => None,
        })
        .collect();
    let mut discarders: Vec<_> = discarded.iter().map(|&(_, player)| player).collect();
    discarders.sort_unstable_by_key(|player| player.0);
    assert_eq!(discarders, [P0, P1]);
    let last_draw = events
        .iter()
        .rposition(|event| matches!(event, GameEvent::CardDrawn { .. }))
        .unwrap();
    assert!(
        last_draw < discarded[0].0,
        "last draw at {last_draw}, discards at {discarded:?}"
    );
}

#[test]
fn zurzoth_finishes_replaced_draw_before_random_discard() {
    let (mut scenario, zurzoth) = zurzoth_attack_board();
    scenario.add_real_card(P0, "Notion Thief", Zone::Battlefield, db());
    let mut runner = scenario.build();
    let events = attack_with_zurzoth(&mut runner, zurzoth);
    assert_settled(runner.state());
    assert_eq!(draw_order(&events), [P0, P0]);
    assert_discards_follow_draws(&events);
}

/// The discard round finds "those players" again after the dredge prompt.
#[test]
fn zurzoth_resumes_after_dredge_before_either_player_discards() {
    let (mut scenario, zurzoth) = zurzoth_attack_board();
    let imp = scenario.add_real_card(P0, "Stinkweed Imp", Zone::Graveyard, db());
    let mut runner = scenario.build();
    let before = attack_with_zurzoth(&mut runner, zurzoth);
    let WaitingFor::ReplacementChoice {
        player: P0,
        candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected P0's dredge prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(candidates
        .iter()
        .all(|candidate| candidate.source_id == imp));
    assert!(!before
        .iter()
        .any(|event| matches!(event, GameEvent::Discarded { .. })));

    let events = runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("accept dredge")
        .events;
    // P1's first draw on P0's turn triggers Zurzoth's Devil ability, which waits on the stack.
    let state = runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    let waiting: Vec<_> = state.stack.iter().map(|entry| entry.source_id).collect();
    assert_eq!(waiting, [zurzoth]);
    // CR 702.52a: dredge mills five cards and returns the Imp to hand.
    assert_eq!(runner.state().players[0].library.len(), 5);
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::ZoneChanged {
            object_id,
            from: Some(Zone::Graveyard),
            to: Zone::Hand,
            ..
        } if *object_id == imp
    )));
    assert_eq!(draw_order(&events), [P1]);
    assert_discards_follow_draws(&events);
}

#[test]
fn time_spiral_untaps_once_after_the_last_draw() {
    let (mut scenario, spell) = wheel_board(2, "Time Spiral", 6);
    let land = scenario.add_basic_land(P0, ManaColor::Blue);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Card"; 20]);
    }
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&land).unwrap().tapped = true;
    let outcome = runner.cast(spell).effect_zone(&[land]).resolve();
    assert_settled(outcome.state());
    let events = outcome.events();
    assert_seven_draws_after_shuffles(events, &[P0, P1]);
    let exile = events
        .iter()
        .position(|event| {
            matches!(
                event,
                GameEvent::ZoneChanged { object_id, from: Some(Zone::Stack), to: Zone::Exile, .. }
                    if *object_id == spell
            )
        })
        .expect("Time Spiral exiles itself");
    let first_shuffle = events
        .iter()
        .position(|event| {
            matches!(
                event,
                GameEvent::PlayerPerformedAction {
                    action: PlayerActionKind::ShuffledLibrary,
                    ..
                }
            )
        })
        .unwrap();
    assert!(exile < first_shuffle);
    outcome.assert_zone(&[spell], Zone::Exile);
    // CR 608.2e: the untap follows the draw round.
    let last_draw = events
        .iter()
        .rposition(|event| matches!(event, GameEvent::CardDrawn { .. }))
        .unwrap();
    let untaps: Vec<_> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| {
            matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == land)
                .then_some(index)
        })
        .collect();
    assert_eq!(untaps.len(), 1);
    assert!(last_draw < untaps[0]);
}

#[test]
fn days_undoing_ends_the_turn_once_after_the_last_draw() {
    let (mut scenario, spell) = wheel_board(2, "Day's Undoing", 3);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Card"; 20]);
    }
    let mut runner = scenario.build();
    let outcome = runner.cast(spell).resolve();
    assert_settled(outcome.state());
    let events = outcome.events();
    assert_seven_draws_after_shuffles(events, &[P0, P1]);
    // CR 725.1b: ending the turn exiles the resolving spell.
    let last_draw = events
        .iter()
        .rposition(|event| matches!(event, GameEvent::CardDrawn { .. }))
        .unwrap();
    let end_turn: Vec<_> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| {
            matches!(event, GameEvent::EffectResolved {
            kind: EffectKind::EndTheTurn,
            source_id,
            ..
        } if *source_id == spell)
            .then_some(index)
        })
        .collect();
    assert_eq!(end_turn.len(), 1);
    assert!(last_draw < end_turn[0]);
    outcome.assert_zone(&[spell], Zone::Exile);
}

fn timetwister_commander_board() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Timetwister", Zone::Hand, db());
    scenario.add_real_card(P1, "Notion Thief", Zone::Battlefield, db());
    let commander = scenario.add_real_card(P1, "The Scarab God", Zone::Hand, db());
    for _ in 0..3 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
    }
    for seat in [P0, P1] {
        for _ in 0..20 {
            scenario.add_real_card(seat, "Island", Zone::Library, db());
        }
    }
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&commander)
        .unwrap()
        .is_commander = true;
    let mana_sources = activatable_mana_source_selections(runner.state(), P0);
    assert_eq!(mana_sources.len(), 3);
    for selection in mana_sources {
        runner
            .act(GameAction::TapLandForMana {
                selection,
                payment_mode: Default::default(),
            })
            .expect("tap an Island for Timetwister");
    }
    (runner, spell, commander)
}

fn assert_commander_prompt(state: &GameState, commander: ObjectId) {
    let WaitingFor::ReplacementChoice {
        player: P1,
        kind: ReplacementChoiceKind::OptionalBranch,
        candidates,
        ..
    } = &state.waiting_for
    else {
        panic!(
            "expected P1's commander choice, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(candidates[0].source_id, commander);
}

#[test]
fn timetwister_replay_preserves_the_recorded_order() {
    let (runner, spell, commander) = timetwister_commander_board();
    for (version, before_answer, final_hand) in [
        (STACK_EXIT_EXILE_FORMAT_VERSION, 7, 7),
        (LIFE_AUCTION_FORMAT_VERSION, 7, 7),
        (REPLAY_FORMAT_VERSION, 0, 14),
    ] {
        let mut log = ReplayLog::new(ReplayHeader {
            format_config: runner.state().format_config.clone(),
            match_config: runner.state().match_config,
            player_count: 2,
            first_player: Some(0),
            seed: runner.state().rng_seed,
            deck_data: None,
            accepted_registrations: None,
        });
        log.format_version = Some(version);
        // Read the order selected by the log loader, then start recording at
        // the arranged midgame board where the next spell reaches the choice.
        let mut loaded = ReplayPlayer::load(log.clone(), None, &ComboTable::default())
            .expect("the recording header loads");
        let mut checkpoint = runner.state().clone();
        checkpoint.player_action_order = loaded.seek(0).unwrap().player_action_order;
        let mut state = checkpoint.clone();

        for (actor, action) in [
            (
                P0,
                GameAction::CastSpell {
                    object_id: spell,
                    card_id: checkpoint.objects[&spell].card_id,
                    targets: Vec::new(),
                    payment_mode: Default::default(),
                },
            ),
            (P0, GameAction::PassPriority),
            (P1, GameAction::PassPriority),
            (P1, GameAction::ChooseReplacement { index: 0 }),
        ] {
            if matches!(&action, GameAction::ChooseReplacement { .. }) {
                assert_commander_prompt(&state, commander);
            }
            let result =
                apply(&mut state, actor, action.clone()).expect("recorded action is legal");
            assert!(result.disposition.is_applied());
            log.push_action_with_events(actor, action, &result.events);
        }

        let mut replay = ReplayPlayer::from_test_checkpoint(log, checkpoint);
        let pending = replay
            .seek(replay.len() - 1)
            .expect("recording reaches the choice");
        assert_commander_prompt(pending, commander);
        assert_eq!(pending.players[1].cards_drawn_this_turn, before_answer);
        let end = replay
            .seek(replay.len())
            .expect("recording reaches the end");
        assert_settled(end);
        assert_eq!(end.objects[&commander].zone, Zone::Command);
        assert_eq!(end.objects[&spell].zone, Zone::Graveyard);
        assert_eq!(end.players[0].hand.len(), 0);
        assert_eq!(end.players[1].hand.len(), final_hand);
    }
}

#[test]
fn a_saved_replay_continues_with_todays_player_action_order() {
    let (mut runner, spell, commander) = timetwister_commander_board();
    runner.state_mut().player_action_order = PlayerActionOrder::EachSeat;
    runner.cast(spell).resolve();
    assert_commander_prompt(runner.state(), commander);

    let save = serde_json::to_vec(&PersistedGameState::capture(runner.state().clone()))
        .expect("save the paused game");
    let restored = serde_json::from_slice::<PersistedGameState>(&save)
        .expect("read the saved game")
        .into_game_state()
        .expect("the saved game restores");
    assert_eq!(restored.player_action_order, PlayerActionOrder::EachAction);
    assert_commander_prompt(&restored, commander);

    let mut resumed = GameRunner::from_state(restored);
    resumed
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("the restored commander prompt accepts an answer");
    let end = resumed.state();
    assert_settled(end);
    assert_eq!(end.objects[&commander].zone, Zone::Command);
    assert_eq!(end.objects[&spell].zone, Zone::Graveyard);
    assert_eq!(end.players[0].hand.len(), 0);
    assert_eq!(end.players[1].hand.len(), 7);
}
