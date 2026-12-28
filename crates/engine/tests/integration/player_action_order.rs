use std::sync::Arc;

use engine::database::{CardDatabase, ComboTable};
use engine::game::combat::AttackTarget;
use engine::game::deck_loading::{DeckList, PlayerDeckList};
use engine::game::engine::apply;
use engine::game::replay::{reconstruct_initial_state, ReplayPlayer};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::EffectKind;
use engine::types::actions::{DebugAction, GameAction, MulliganChoice};
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::format::FormatConfig;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replay::{
    ReplayHeader, ReplayLog, REPLAY_FORMAT_VERSION, STACK_EXIT_EXILE_FORMAT_VERSION,
};
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture")
}

fn wheel_board(players: u8, spell: &str) -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, spell, Zone::Hand, db());
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 6],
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
    let (mut scenario, spell) = wheel_board(2, "Timetwister");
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
    let (mut scenario, spell) = wheel_board(players, "Timetwister");
    let seats: Vec<_> = (0..players).map(PlayerId).collect();
    for &seat in &seats {
        scenario.with_library_top(seat, &["Card"; 12]);
    }
    let mut runner = scenario.build();
    let outcome = runner.cast(spell).resolve();
    assert_settled(outcome.state());
    let events = outcome.events();
    assert_eq!(shuffle_order(events), seats);
    // CR 121.2c: each player finishes their draws in turn order.
    assert_eq!(
        draw_order(events),
        seats.iter().flat_map(|&seat| [seat; 7]).collect::<Vec<_>>()
    );
    // CR 608.2e: the last shuffle precedes the first draw.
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
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let zurzoth = scenario.add_real_card(P0, "Zurzoth, Chaos Rider", Zone::Battlefield, db());
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Card"; 10]);
    }
    scenario.with_cards_in_hand(P1, &["Hand"]);
    (scenario, zurzoth)
}

fn attack_with_zurzoth(runner: &mut GameRunner, zurzoth: ObjectId) -> Vec<GameEvent> {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(zurzoth, AttackTarget::Player(P1))])
        .expect("Zurzoth attacks P1");
    assert_eq!(runner.state().stack.back().unwrap().source_id, zurzoth);
    (0..2)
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
    let (mut scenario, spell) = wheel_board(2, "Time Spiral");
    let land = scenario.add_basic_land(P0, ManaColor::Blue);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Card"; 20]);
    }
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&land).unwrap().tapped = true;
    let outcome = runner.cast(spell).effect_zone(&[land]).resolve();
    assert_settled(outcome.state());
    let events = outcome.events();
    assert_eq!(draw_order(events).len(), 14);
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
    let (mut scenario, spell) = wheel_board(2, "Day's Undoing");
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Card"; 20]);
    }
    let mut runner = scenario.build();
    let outcome = runner.cast(spell).resolve();
    assert_settled(outcome.state());
    let events = outcome.events();
    assert_eq!(draw_order(events).len(), 14);
    // CR 724.1b: ending the turn exiles the resolving spell.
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

#[test]
fn timetwister_replay_preserves_the_recorded_order() {
    let cards = Arc::new(
        CardDatabase::from_integration_fixture_cached().expect("integration card fixture"),
    );
    let combos = ComboTable::default();
    let format_config = FormatConfig {
        allow_debug_actions: true,
        ..FormatConfig::freeform()
    };
    let header = ReplayHeader {
        format_config,
        match_config: Default::default(),
        player_count: 2,
        first_player: Some(0),
        seed: 42,
        deck_data: Some(DeckList {
            player: PlayerDeckList {
                main_deck: vec!["Timetwister".to_owned(); 27],
                ..Default::default()
            },
            opponent: PlayerDeckList {
                main_deck: vec!["Notion Thief".to_owned(); 27],
                ..Default::default()
            },
            ..Default::default()
        }),
        accepted_registrations: None,
    };
    let mut state = reconstruct_initial_state(&header, Some(&cards), &combos).unwrap();
    let mut log = ReplayLog::new(header);
    let submit = |state: &mut GameState, log: &mut ReplayLog, actor, action: GameAction| {
        let result = apply(state, actor, action.clone()).expect("recorded action is legal");
        assert!(result.disposition.is_applied());
        log.push_action_with_events(actor, action, &result.events);
    };
    for player in [P0, P1] {
        submit(
            &mut state,
            &mut log,
            player,
            GameAction::MulliganDecision {
                choice: MulliganChoice::Keep,
            },
        );
    }
    for _ in 0..8 {
        if state.phase == Phase::PreCombatMain {
            break;
        }
        let actor = state.waiting_for.acting_player().unwrap();
        submit(&mut state, &mut log, actor, GameAction::PassPriority);
    }
    assert_eq!(state.phase, Phase::PreCombatMain);

    let cast = |state: &GameState, player: PlayerId| {
        let object_id = state.players[player.0 as usize].hand[0];
        GameAction::CastSpell {
            object_id,
            card_id: state.objects[&object_id].card_id,
            targets: Vec::new(),
            payment_mode: Default::default(),
        }
    };
    submit(
        &mut state,
        &mut log,
        P0,
        GameAction::Debug(DebugAction::AddMana {
            player_id: P1,
            mana: vec![
                ManaType::Blue,
                ManaType::Black,
                ManaType::Blue,
                ManaType::Blue,
            ],
        }),
    );
    submit(&mut state, &mut log, P0, GameAction::PassPriority);
    let action = cast(&state, P1);
    submit(&mut state, &mut log, P1, action);
    for player in [P1, P0] {
        submit(&mut state, &mut log, player, GameAction::PassPriority);
    }
    assert_settled(&state);
    assert_eq!(state.battlefield.len(), 1);
    for object_id in state.players[1]
        .hand
        .iter()
        .copied()
        .take(3)
        .collect::<Vec<_>>()
    {
        submit(
            &mut state,
            &mut log,
            P0,
            GameAction::Debug(DebugAction::MoveToZone {
                object_id,
                to_zone: Zone::Exile,
                library_position: None,
                simulate: false,
            }),
        );
    }
    assert_eq!(state.players[1].hand.len(), 3);
    assert_eq!(state.players[1].library.len(), 20);
    submit(
        &mut state,
        &mut log,
        P0,
        GameAction::Debug(DebugAction::AddMana {
            player_id: P0,
            mana: vec![ManaType::Blue; 3],
        }),
    );
    let action = cast(&state, P0);
    submit(&mut state, &mut log, P0, action);
    assert_eq!(state.stack.len(), 1);
    for player in [P0, P1] {
        submit(&mut state, &mut log, player, GameAction::PassPriority);
    }
    assert_settled(&state);
    for (version, expected) in [
        (STACK_EXIT_EXILE_FORMAT_VERSION, [0, 7]),
        (REPLAY_FORMAT_VERSION, [0, 14]),
    ] {
        let mut versioned = log.clone();
        versioned.format_version = Some(version);
        let mut replay =
            ReplayPlayer::load(versioned, Some(&cards), &combos).expect("recording loads");
        let end = replay
            .seek(replay.len())
            .expect("recording reaches the end");
        assert_settled(end);
        assert_eq!(
            [P0, P1].map(|player| end.players[player.0 as usize].hand.len()),
            expected,
            "Timetwister, replay format {version}"
        );
    }
}
