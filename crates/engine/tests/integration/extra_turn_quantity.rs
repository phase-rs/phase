use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::EffectKind;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{ActionResult, ExtraTurn, WaitingFor};
use engine::types::identifiers::{ExtraTurnId, ObjectId};
use engine::types::log::{
    GameLogEntry, LogBoundary, LogCategory, LogImportance, LogSegment, LogVisibility,
};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

fn pass_to_event(
    runner: &mut GameRunner,
    matches_event: impl Fn(&GameEvent) -> bool,
) -> ActionResult {
    for _ in 0..64 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            waiting => panic!("unexpected prompt while advancing the turn: {waiting:?}"),
        };
        let result = runner.act(action).expect("advance the turn");
        if result.events.iter().any(&matches_event) {
            return result;
        }
    }
    panic!("expected event did not arrive");
}

fn extra_turn_rows(result: &ActionResult) -> impl Iterator<Item = &GameLogEntry> {
    result.log_entries.iter().filter(|entry| {
        entry.segments.iter().any(|segment| {
        matches!(segment, LogSegment::Text(text) if text.contains(" gets an extra turn after "))
    })
    })
}

fn turn_boundary_rows(result: &ActionResult) -> impl Iterator<Item = &GameLogEntry> {
    result
        .log_entries
        .iter()
        .filter(|entry| entry.presentation.boundary == LogBoundary::Turn)
}

fn assert_extra_turn_result(name: &str, expected: usize, team: bool) {
    let (mut scenario, seat_count, target, recipient) = if team {
        (
            GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42),
            4,
            P3,
            P2,
        )
    } else {
        (GameScenario::new(), 2, P1, P1)
    };
    scenario.at_phase(Phase::PreCombatMain);
    let db = crate::support::shared_card_db().expect("integration card fixture");
    let spell = scenario.add_real_card(P0, name, Zone::Hand, db);
    let mana_count = if expected == 1 { 5 } else { 10 };
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); mana_count],
    );
    for seat in 0..seat_count {
        for _ in 0..expected {
            scenario.add_card_to_library_top(PlayerId(seat), "Island");
        }
    }
    let mut runner = scenario.build();
    let initial_turn = runner.state().turn_number;
    let _ = runner.cast(spell).target_player(target).commit();
    let grant = pass_to_event(&mut runner, |event| {
        matches!(event, GameEvent::ExtraTurnCreated { .. })
    });

    // CR 500.7 + CR 805.8: grants enqueue distinct turns without starting one.
    // An individual teammate recipient becomes the team's turn representative.
    assert_eq!(
        runner.state().extra_turns,
        (1..=expected as u64)
            .map(|id| ExtraTurn {
                player: recipient,
                anchor: P0,
                id: ExtraTurnId(id),
            })
            .collect::<Vec<_>>()
    );
    assert_eq!(runner.state().turn_number, initial_turn);
    assert_eq!(runner.state().active_player, P0);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(grant.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(
        grant.events.iter().filter(|event| matches!(
            event,
            GameEvent::ExtraTurnCreated { player_id, anchor } if *player_id == recipient && *anchor == P0
        )).count(),
        expected
    );
    assert_eq!(
        grant
            .events
            .iter()
            .filter(|event| matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::ExtraTurn,
                    ..
                }
            ))
            .count(),
        1
    );
    assert!(!grant
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::TurnStarted { .. })));
    assert_eq!(turn_boundary_rows(&grant).count(), 0);

    let expected_action = if team {
        "'s team gets an extra turn after "
    } else {
        " gets an extra turn after "
    };
    let expected_anchor = if team { "'s team's turn" } else { "'s turn" };
    let rows: Vec<_> = extra_turn_rows(&grant).collect();
    assert_eq!(rows.len(), expected, "{:?}", grant.log_entries);
    for row in rows {
        assert_eq!(row.category, LogCategory::Turn);
        assert_eq!(row.presentation.importance, LogImportance::Context);
        assert_eq!(row.presentation.visibility, LogVisibility::Public);
        assert_eq!(row.presentation.boundary, LogBoundary::None);
        assert!(
            matches!(
                row.segments.as_slice(),
                [
                    LogSegment::PlayerName { player_id, .. },
                    LogSegment::Text(action),
                    LogSegment::PlayerName { player_id: anchor, .. },
                    LogSegment::Text(suffix),
                ] if *player_id == recipient && action == expected_action && *anchor == P0 && suffix == expected_anchor
            ),
            "{row:?}"
        );
    }

    for offset in 1..=expected as u32 {
        let start = pass_to_event(&mut runner, |event| {
            matches!(event, GameEvent::TurnStarted { .. })
        });
        let turn = initial_turn + offset;
        assert!(start.events.contains(&GameEvent::TurnStarted {
            player_id: recipient,
            turn_number: turn
        }));
        assert_eq!(runner.state().active_player, recipient);
        assert_eq!(extra_turn_rows(&start).count(), 0);
        let rows: Vec<_> = turn_boundary_rows(&start).collect();
        let [row] = rows.as_slice() else {
            panic!("expected one turn boundary, got {rows:?}");
        };
        assert_eq!(row.category, LogCategory::Turn);
        assert_eq!(row.presentation.importance, LogImportance::Essential);
        assert!(
            matches!(
                row.segments.as_slice(),
                [
                    LogSegment::Text(prefix),
                    LogSegment::Number(number),
                    LogSegment::Text(divider),
                    LogSegment::PlayerName { player_id, .. },
                ] if prefix == "Turn " && *number == turn as i32 && divider == " — " && *player_id == recipient
            ),
            "{row:?}"
        );
    }
}

#[test]
fn time_warp_creates_one_extra_turn() {
    assert_extra_turn_result("Time Warp", 1, false);
}

#[test]
fn time_stretch_creates_two_extra_turns() {
    assert_extra_turn_result("Time Stretch", 2, false);
}

#[test]
fn time_warp_creates_one_shared_team_turn() {
    assert_extra_turn_result("Time Warp", 1, true);
}
