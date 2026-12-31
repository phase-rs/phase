//! The engine-authored life projection (tier and bar numbers) that `LifeChanged.new_total`
//! and `DerivedViews::life_projections` publish. The shared contract rows are also read by
//! `client/src/viewmodel/__tests__/lifeBar.test.ts`.

use engine::game::derived_views::derive_views;
use engine::game::engine::{apply, start_game_with_starting_player};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::{
    GameEvent, LifeBarView, LifeProjection, LifeTier, ReportedLife, MAX_LIFE_BAR_LAYERS,
};
use engine::types::format::FormatConfig;
use engine::types::game_state::{GameState, PersistedGameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::{json, Value};

fn projection(
    tier: LifeTier,
    starting: i32,
    filled: i32,
    layer: u8,
    layer_filled: i32,
    surplus: i32,
) -> LifeProjection {
    LifeProjection {
        tier,
        bar: Some(LifeBarView {
            starting,
            filled,
            layer,
            layer_filled,
            surplus,
        }),
    }
}

/// Thresholds (above half, above a quarter), the layers and their cap, odd starting
/// totals and the `i32` extremes.
#[test]
fn contract_rows_pin_the_projection_arithmetic() {
    let rows: Vec<Value> = serde_json::from_str(include_str!(
        "../../../../fixtures/adapter-contract/life_projection.json"
    ))
    .unwrap();
    let mut max_layer = 0;
    for row in &rows {
        let life = i32::try_from(row["life"].as_i64().unwrap()).unwrap();
        let starting = i32::try_from(row["starting"].as_i64().unwrap()).unwrap();
        let computed = LifeProjection::of(life, starting);
        assert_eq!(
            serde_json::to_value(computed).unwrap(),
            row["projection"],
            "{life} of {starting}"
        );
        if let Some(bar) = computed.and_then(|projection| projection.bar) {
            max_layer = max_layer.max(bar.layer);
        }
    }
    assert_eq!(max_layer, MAX_LIFE_BAR_LAYERS);
}

/// Beacon of Immortality: "Double target player's life total. Shuffle Beacon of
/// Immortality into its owner's library."
#[test]
fn doubling_climbs_the_layers_and_stops_at_the_cap() {
    let db = crate::support::shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let beacons: Vec<_> = (0..4)
        .map(|_| scenario.add_real_card(P0, "Beacon of Immortality", Zone::Hand, db))
        .collect();
    scenario.with_mana_pool(
        P0,
        (0..24)
            .map(|_| ManaUnit::new(ManaType::White, ObjectId(999), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    for (beacon, (total, layer, surplus)) in
        beacons
            .into_iter()
            .zip([(40, 1, 20), (80, 3, 60), (160, 7, 140), (320, 9, 300)])
    {
        let expected = projection(LifeTier::High, 20, 20, layer, 20, surplus);
        let outcome = runner.cast(beacon).target_player(P0).resolve();
        let readings: Vec<_> = outcome
            .events()
            .iter()
            .filter_map(|event| match event {
                GameEvent::LifeChanged { new_total, .. } => new_total.0,
                _ => None,
            })
            .collect();
        assert_eq!(
            readings,
            [ReportedLife {
                total,
                projection: Some(expected),
            }]
        );
        assert_eq!(
            derive_views(runner.state(), None).life_projections[&P0],
            expected
        );
        assert_eq!(runner.state().objects[&beacon].zone, Zone::Library);
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }
}

#[test]
fn life_changed_decodes_absent_bare_and_projected_totals() {
    let wire = |new_total: Option<Value>| {
        let mut data = json!({ "player_id": 0, "amount": -3 });
        if let Some(new_total) = new_total {
            data["new_total"] = new_total;
        }
        json!({ "type": "LifeChanged", "data": data })
    };
    let reading = |value: &Value| match serde_json::from_value::<GameEvent>(value.clone()) {
        Ok(GameEvent::LifeChanged { new_total, .. }) => new_total.0,
        other => panic!("{value}: {other:?}"),
    };
    let reencoded = |value: &Value| {
        serde_json::to_value(serde_json::from_value::<GameEvent>(value.clone()).unwrap()).unwrap()
    };

    let absent = wire(None);
    assert_eq!(reading(&absent), None);
    assert_eq!(reencoded(&absent), absent);

    let bare = ReportedLife {
        total: 17,
        projection: None,
    };
    for number in [json!(17), json!(17.0)] {
        assert_eq!(reading(&wire(Some(number))), Some(bare));
    }
    let unprojected = wire(Some(json!({ "total": 17 })));
    assert_eq!(reading(&unprojected), Some(bare));
    assert_eq!(reencoded(&unprojected), unprojected);

    let projected = wire(Some(json!({
        "total": 17,
        "projection": {
            "tier": "High",
            "bar": { "starting": 20, "filled": 17, "layer": 0, "layer_filled": 0, "surplus": 0 },
        },
    })));
    assert_eq!(
        reading(&projected),
        Some(ReportedLife {
            total: 17,
            projection: Some(projection(LifeTier::High, 20, 17, 0, 0, 0)),
        })
    );
    assert_eq!(reencoded(&projected), projected);

    for refused in [json!(17.5), json!(i64::from(i32::MAX) + 1), json!("17")] {
        assert!(serde_json::from_value::<GameEvent>(wire(Some(refused))).is_err());
    }
}

/// Replaces every projected `new_total` with the bare integer an older writer stored,
/// returning how many were rewritten.
fn strip_to_bare_totals(value: &mut Value) -> usize {
    match value {
        Value::Object(map) => map
            .iter_mut()
            .map(|(key, child)| {
                if key == "new_total" && child.is_object() {
                    let total = child["total"].clone();
                    assert!(total.is_i64(), "a projected reading: {child}");
                    *child = total;
                    1
                } else {
                    strip_to_bare_totals(child)
                }
            })
            .sum(),
        Value::Array(items) => items.iter_mut().map(strip_to_bare_totals).sum(),
        _ => 0,
    }
}

/// Revitalize: "You gain 3 life.\nDraw a card." Nykthos Paragon: "Whenever you gain life,
/// you may put that many +1/+1 counters on each creature you control. Do this only once
/// each turn." The Paragon's parked "may" (CR 603.5) is a resolution frame that holds the
/// gain's `LifeChanged` event, so a version 23 save of it carries a bare integer through
/// persisted-state ingress, and "that many" must still read 3 after the restore.
#[test]
fn a_parked_resolution_frame_with_a_bare_total_restores() {
    let db = crate::support::shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let paragon = scenario.add_real_card(P0, "Nykthos Paragon", Zone::Battlefield, db);
    let ally = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let opponent = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let revitalize = scenario.add_real_card(P0, "Revitalize", Zone::Hand, db);
    scenario.with_library_top(P0, &["Forest"; 10]);
    scenario.with_mana_pool(
        P0,
        (0..2)
            .map(|_| ManaUnit::new(ManaType::White, ObjectId(999), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    runner.cast(revitalize).commit();
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ) {
            break;
        }
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, source_id, .. }
                if source_id == paragon
        ),
        "expected P0's Paragon choice, got {:?}",
        runner.state().waiting_for
    );

    let mut saved =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    assert!(strip_to_bare_totals(&mut saved["state"]["resolution_frames"]) > 0);
    // The ambient trigger context and any other copy, as that writer stored them.
    strip_to_bare_totals(&mut saved["state"]);
    saved["state"]["resolution_state_version"] = json!(23);
    let restored: GameState = serde_json::from_value::<PersistedGameState>(saved)
        .unwrap()
        .into_game_state()
        .unwrap();

    let rewritten = serde_json::to_value(PersistedGameState::capture(restored.clone())).unwrap();
    let frames = rewritten["state"]["resolution_frames"].to_string();
    assert!(frames.contains(r#""new_total":{"total":23}"#), "{frames}");

    let mut runner = GameRunner::from_state(restored);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    for (creature, expected) in [(paragon, 3), (ally, 3), (opponent, 0)] {
        let counters = runner.state().objects[&creature].counters(Reader::Outside);
        assert_eq!(
            counters.get(&CounterType::Plus1Plus1).copied().unwrap_or(0),
            expected,
            "counters on {creature:?}"
        );
    }
    assert_eq!(runner.state().players[0].life, 23);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// CR 103.4 + CR 810.9a: the four tables `stateDisplay.realEngine.test.ts` draws.
#[test]
fn client_display_tables_publish_these_projections() {
    let full = |starting| projection(LifeTier::High, starting, starting, 0, 0, 0);
    let published = |state: &GameState| {
        derive_views(state, None)
            .life_projections
            .into_iter()
            .collect::<Vec<_>>()
    };
    let seats = |entries: &[LifeProjection]| {
        entries
            .iter()
            .enumerate()
            .map(|(seat, entry)| (PlayerId(seat as u8), *entry))
            .collect::<Vec<_>>()
    };

    assert_eq!(
        published(&GameState::new(FormatConfig::standard(), 2, 7)),
        seats(&[full(20); 2])
    );
    assert_eq!(
        published(&GameState::new(FormatConfig::commander(), 4, 7)),
        seats(&[full(40); 4])
    );

    let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 7);
    start_game_with_starting_player(&mut state, P0);
    for (seat, life) in [15, 7, 4, 4].into_iter().enumerate() {
        state.players[seat].life = life;
    }
    let ahead = projection(LifeTier::High, 30, 22, 0, 0, 0);
    let behind = projection(LifeTier::Mid, 30, 8, 0, 0, 0);
    assert_eq!(published(&state), seats(&[ahead, ahead, behind, behind]));

    apply(
        &mut state,
        PlayerId(2),
        GameAction::Concede {
            player_id: PlayerId(2),
        },
    )
    .unwrap();
    let departed = LifeProjection {
        tier: LifeTier::Low,
        bar: None,
    };
    assert_eq!(
        published(&state),
        seats(&[ahead, ahead, departed, departed])
    );
}
