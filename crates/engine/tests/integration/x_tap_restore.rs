use engine::database::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::engine::EngineError;
use engine::game::mana_sources::activatable_mana_source_selections;
use engine::game::object_reads::Reader;
use engine::game::printed_cards::{
    rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::AbilityKind;
use engine::types::ability::TapCreaturesSelectionMode::{Fixed, VariableX};
use engine::types::actions::GameAction;
use engine::types::casting_costs::{ActivationCostLock, ActivationCostLockPoint};
use engine::types::game_state::{
    ActivationResidual, CastPaymentMode, CostResume, ManaChoice, PayCostKind, PayableResource,
    PersistedGameState, PersistedRestoreError, PersistedRestoreFinalization, StackEntryKind,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use serde_json::{json, Value};

use crate::support::shared_card_db;

fn fixtures() -> &'static CardDatabase {
    shared_card_db().expect("printed fixture")
}

fn restore(wire: Value) -> GameRunner {
    let state = serde_json::from_value::<PersistedGameState>(wire)
        .expect("compatible checkpoint")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("prepare checkpoint")
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                fixtures(),
                CardDbRehydrationFinalization::Defer,
            );
            Ok(())
        })
        .expect("finish checkpoint");
    GameRunner::from_state(state)
}

fn historical_face(name: &str, numeric: bool) -> Value {
    let mut face = serde_json::to_value(fixtures().get_face_by_name(name).unwrap()).unwrap();
    let leg = if name == "Merchant's Dockhand" {
        &mut face["abilities"][0]["cost"]["costs"][2]
    } else {
        &mut face["triggers"][1]["execute"]["effect"]["cost"]
    };
    assert_eq!(leg["type"], "TapCreatures");
    if numeric {
        let fields = leg.as_object_mut().unwrap();
        fields.remove("requirement");
        fields.insert("count".into(), json!(4294967295u64));
    } else {
        leg["requirement"] = json!({"requirement": "count", "count": 4294967295u64});
    }
    face
}

fn ingest(name: &str, face: Value) -> Result<CardDatabase, serde_json::Error> {
    CardDatabase::from_json_str(&json!({(name.to_lowercase()): face}).to_string())
}

/// Simulates the released v0.146 writer for activation commitment: every
/// serialized `activation_cost_committed` marker is written as `false` even
/// after a cost component was paid. Returns whether any `true` marker was
/// rewritten.
fn downgrade_activation_commitment_to_legacy_writer(value: &mut Value) -> bool {
    match value {
        Value::Object(map) => {
            let mut changed = false;
            if let Some(flag) = map.get_mut("activation_cost_committed") {
                if *flag == json!(true) {
                    *flag = json!(false);
                    changed = true;
                }
            }
            for child in map.values_mut() {
                changed |= downgrade_activation_commitment_to_legacy_writer(child);
            }
            changed
        }
        Value::Array(items) => {
            let mut changed = false;
            for item in items {
                changed |= downgrade_activation_commitment_to_legacy_writer(item);
            }
            changed
        }
        _ => false,
    }
}

/// Removes every serialized `activation_cost_snapshot` carrier, simulating a
/// pre-snapshot legacy save. Returns whether any key was removed.
fn remove_activation_cost_snapshots(value: &mut Value) -> bool {
    match value {
        Value::Object(map) => {
            let mut changed = map.remove("activation_cost_snapshot").is_some();
            for child in map.values_mut() {
                changed |= remove_activation_cost_snapshots(child);
            }
            changed
        }
        Value::Array(items) => {
            let mut changed = false;
            for item in items {
                changed |= remove_activation_cost_snapshots(item);
            }
            changed
        }
        _ => false,
    }
}

fn recorded_prompt(state: &mut Value) -> &mut Value {
    let prompt = state["waiting_for"].clone();
    state["resolved_rules_journal"]["entries"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .filter_map(|entry| {
            entry.pointer_mut("/command/PromptTransition/transition/Prompt/resulting")
        })
        .find(|resulting| **resulting == prompt)
        .expect("the journal records the tap X prompt")
}

fn dockhand_at_tap_prompt(db: &CardDatabase) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario.add_real_card(P0, "Merchant's Dockhand", Zone::Battlefield, db);
    let helpers = (0..2)
        .map(|_| scenario.add_real_card(P0, "Ornithopter", Zone::Battlefield, fixtures()))
        .collect::<Vec<_>>();
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    for _ in 0..3 {
        scenario.add_card_to_library_top(P0, "Plains");
    }
    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseXValue { player: P0, .. }
    ));
    runner.act(GameAction::ChooseX { value: 2 }).unwrap();
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::PayCost {
            player: P0,
            kind: PayCostKind::TapCreatures { mode: Fixed, .. },
            count: 2,
            min_count: 2,
            choices,
            ..
        } if choices.len() == 2 && helpers.iter().all(|helper| choices.contains(helper))
    ));
    (runner, source, helpers)
}

#[test]
fn dockhand_historical_card_costs_restore_as_exact_announced_payment() {
    for numeric in [false, true] {
        let face = historical_face("Merchant's Dockhand", numeric);
        let mut malformed = face.clone();
        malformed["abilities"][0]["kind"] = json!("Spell");
        let Err(error) = ingest("Merchant's Dockhand", malformed) else {
            panic!("legacy tap X under a spell cost must fail");
        };
        assert!(error
            .to_string()
            .contains("AbilityDefinition.cost.costs[2]"));
        let db = ingest("Merchant's Dockhand", face).unwrap();
        let (mut uninterrupted, source, helpers) = dockhand_at_tap_prompt(&db);
        let snapshot =
            serde_json::to_value(PersistedGameState::capture(uninterrupted.state().clone()))
                .unwrap();

        let mut unbound = snapshot.clone();
        unbound["state"]["waiting_for"]["data"]["kind"]["mode"] = json!("VariableX");
        assert!(serde_json::from_value::<PersistedGameState>(unbound)
            .err()
            .unwrap()
            .to_string()
            .contains("tap X prompt"));

        let mut cancelled = restore(snapshot.clone());
        let before_cancel = cancelled.state().clone();
        assert!(matches!(
            cancelled.act(GameAction::CancelCast),
            Err(EngineError::ActionNotAllowed(message))
                if message == "Cannot cancel an activation after a cost is paid"
        ));
        assert_eq!(cancelled.state().waiting_for, before_cancel.waiting_for);
        assert!(matches!(
            cancelled.state().waiting_for,
            WaitingFor::PayCost {
                player: P0,
                kind: PayCostKind::TapCreatures { mode: Fixed, .. },
                count: 2,
                min_count: 2,
                ..
            }
        ));
        assert!(cancelled.state().stack.is_empty());
        assert!(!cancelled.state().objects[&source].tapped);
        assert!(helpers
            .iter()
            .all(|id| !cancelled.state().objects[id].tapped));
        assert_eq!(
            cancelled.state().players[P0.0 as usize].mana_pool,
            before_cancel.players[P0.0 as usize].mana_pool
        );
        assert_eq!(
            cancelled.state().players[P0.0 as usize].life,
            before_cancel.players[P0.0 as usize].life
        );
        for (id, object) in &before_cancel.objects {
            assert_eq!(
                cancelled.state().objects[id].tapped,
                object.tapped,
                "rejected cancel must not change tapped state of {id:?}"
            );
        }

        let mut legacy_committed = snapshot.clone();
        assert!(
            downgrade_activation_commitment_to_legacy_writer(&mut legacy_committed),
            "the current writer must persist at least one committed activation marker"
        );
        let mut legacy_without_snapshot = legacy_committed.clone();
        assert!(
            remove_activation_cost_snapshots(&mut legacy_without_snapshot),
            "the current writer must persist the activation cost snapshot"
        );
        let restore_err = serde_json::from_value::<PersistedGameState>(legacy_without_snapshot)
            .expect("legacy wire still decodes")
            .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
            .expect_err(
                "an ambiguous legacy activation without its cost snapshot must refuse restore",
            );
        assert!(
            matches!(
                restore_err,
                PersistedRestoreError::AmbiguousLegacyActivationCommitment { object_id }
                    if object_id == source
            ),
            "{restore_err:?}"
        );
        let mut legacy_restored = restore(legacy_committed);
        let before_legacy_cancel = legacy_restored.state().clone();
        assert!(matches!(
            legacy_restored.act(GameAction::CancelCast),
            Err(EngineError::ActionNotAllowed(message))
                if message == "Cannot cancel an activation after a cost is paid"
        ));
        assert_eq!(
            legacy_restored.state().waiting_for,
            before_legacy_cancel.waiting_for,
            "a restored legacy save must refuse CancelCast once its paid mana leg is recovered"
        );
        assert!(matches!(
            legacy_restored.state().waiting_for,
            WaitingFor::PayCost {
                player: P0,
                kind: PayCostKind::TapCreatures { mode: Fixed, .. },
                count: 2,
                min_count: 2,
                ..
            }
        ));
        assert!(
            legacy_restored
                .state()
                .pending_cast
                .as_deref()
                .or_else(|| legacy_restored.state().waiting_for.pending_cast_ref())
                .is_some_and(|pending| pending.activation_cost_committed),
            "restore must recover the committed activation marker from the cost snapshot"
        );

        let mut restored = restore(snapshot);
        assert_eq!(
            restored.state().waiting_for,
            uninterrupted.state().waiting_for
        );
        let before = restored.state().clone();
        assert!(restored
            .act(GameAction::SelectCards {
                cards: vec![helpers[0]]
            })
            .is_err());
        assert_eq!(restored.state().waiting_for, before.waiting_for);
        for helper in &helpers {
            assert_eq!(
                restored.state().objects[helper].tapped,
                before.objects[helper].tapped
            );
        }
        for runner in [&mut uninterrupted, &mut restored, &mut legacy_restored] {
            runner
                .act(GameAction::SelectCards {
                    cards: helpers.clone(),
                })
                .unwrap();
            assert!(runner.state().objects[&source].tapped);
            assert!(helpers
                .iter()
                .all(|helper| runner.state().objects[helper].tapped));
            assert_eq!(runner.state().stack.len(), 1);
            assert!(matches!(
                &runner.state().stack[0].kind,
                StackEntryKind::ActivatedAbility { source_id, ability, .. }
                    if *source_id == source && ability.chosen_x == Some(2)
            ));
        }
        assert_eq!(restored.state().stack, uninterrupted.state().stack);
    }
}

#[test]
fn battlesphere_historical_resolution_cost_and_checkpoint_allow_underfill() {
    for numeric in [false, true] {
        let db = ingest(
            "Myr Battlesphere",
            historical_face("Myr Battlesphere", numeric),
        )
        .unwrap();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario.add_real_card(P0, "Myr Battlesphere", Zone::Battlefield, &db);
        let helpers = (0..3)
            .map(|_| scenario.add_real_card(P0, "Myr Retriever", Zone::Battlefield, fixtures()))
            .collect::<Vec<_>>();
        let mut runner = scenario.build();
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(source, AttackTarget::Player(P1))])
            .unwrap();
        runner.resolve_top();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ));
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .unwrap();
        assert!(matches!(
            &runner.state().waiting_for,
            WaitingFor::PayCost {
                player: P0,
                kind: PayCostKind::TapCreatures { mode: VariableX, .. },
                count: 3,
                min_count: 0,
                resume: CostResume::Resolution,
                choices,
                ..
            } if choices.len() == 3 && helpers.iter().all(|helper| choices.contains(helper))
        ));

        let snapshot =
            serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
        let mut raw = snapshot["state"].clone();
        let saved_cost = &mut raw["objects"][source.0.to_string()]["trigger_definitions"][1]
            ["definition"]["execute"]["effect"]["cost"];
        assert_eq!(saved_cost["requirement"]["requirement"], "resolution_x");
        *saved_cost = historical_face("Myr Battlesphere", numeric)["triggers"][1]["execute"]
            ["effect"]["cost"]
            .clone();
        let mut fabricated = raw.clone();
        fabricated["resolution_frames"]["frames"] = json!([]);
        assert!(serde_json::from_value::<PersistedGameState>(fabricated)
            .err()
            .unwrap()
            .to_string()
            .contains("$.waiting_for: tap X prompt has no compatible payment authority"));
        let mut malformed_record = raw.clone();
        recorded_prompt(&mut malformed_record)["data"]["min_count"] = json!(1);
        let error = serde_json::from_value::<PersistedGameState>(malformed_record)
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("$.resolved_rules_journal.entries[")
                && error.contains("tap X prompt has no compatible payment authority"),
            "{error}"
        );
        let mut no_mode = raw.clone();
        no_mode["waiting_for"]["data"]["kind"]
            .as_object_mut()
            .unwrap()
            .remove("mode");
        assert!(serde_json::from_value::<PersistedGameState>(no_mode).is_err());

        let mut zero = restore(raw.clone());
        zero.state_mut()
            .objects
            .get_mut(&source)
            .unwrap()
            .cost_x_paid = Some(5);
        zero.act(GameAction::SelectCards { cards: Vec::new() })
            .unwrap();
        assert_eq!(
            zero.state().objects[&source].power(Reader::Outside),
            Some(4)
        );
        assert_eq!(zero.life(P1), 20);

        let mut trusted = restore(snapshot);
        let mut raw = restore(raw);
        for restored in [&mut trusted, &mut raw] {
            assert_eq!(restored.state().waiting_for, runner.state().waiting_for);
            restored
                .act(GameAction::SelectCards {
                    cards: vec![helpers[0]],
                })
                .unwrap();
            assert_eq!(restored.life(P1), 19);
            assert_eq!(
                restored.state().objects[&source].power(Reader::Outside),
                Some(5)
            );
            assert!(restored.state().objects[&helpers[0]].tapped);
            assert!(helpers[1..]
                .iter()
                .all(|helper| !restored.state().objects[helper].tapped));
        }
    }
}

#[test]
fn hazel_round_trips_the_announcement_and_the_bound_tap_cursor() {
    let db = fixtures();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let hazel = scenario.add_real_card(P0, "Hazel of the Rootbloom", Zone::Battlefield, db);
    let goose = scenario.add_real_card(P0, "Gilded Goose", Zone::Hand, db);
    let chatter = scenario.add_real_card(P0, "Chatter of the Squirrel", Zone::Hand, db);
    let first = scenario.add_basic_land(P0, ManaColor::Green);
    let second = scenario.add_basic_land(P0, ManaColor::Green);
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Green, first, false, vec![]),
            ManaUnit::new(ManaType::Green, second, false, vec![]),
        ],
    );
    let mut uninterrupted = scenario.build();
    uninterrupted.cast(goose).resolve();
    uninterrupted.cast(chatter).resolve();
    let selection = activatable_mana_source_selections(uninterrupted.state(), P0)
        .into_iter()
        .find(|selection| selection.source.object_id == hazel)
        .unwrap_or_else(|| {
            panic!(
                "Hazel has no mana action at {:?}",
                uninterrupted.state().waiting_for
            )
        });
    uninterrupted
        .act(GameAction::ActivateManaSource { selection })
        .unwrap();
    assert!(matches!(
        uninterrupted.state().waiting_for,
        WaitingFor::PayAmountChoice {
            player: P0, resource: PayableResource::TapCountX, source_id, min: 0, max: 2, ..
        } if source_id == hazel
    ));

    let amount_snapshot =
        serde_json::to_value(PersistedGameState::capture(uninterrupted.state().clone())).unwrap();
    let mut resumed = restore(amount_snapshot);
    assert_eq!(
        resumed.state().waiting_for,
        uninterrupted.state().waiting_for
    );
    for runner in [&mut uninterrupted, &mut resumed] {
        runner
            .act(GameAction::SubmitPayAmount { amount: 2 })
            .unwrap();
    }
    assert_eq!(
        resumed.state().waiting_for,
        uninterrupted.state().waiting_for
    );

    let WaitingFor::PayCost {
        player: P0,
        kind: PayCostKind::TapCreatures { mode: Fixed, .. },
        min_count: 2,
        count: 2,
        choices,
        ..
    } = &resumed.state().waiting_for
    else {
        panic!("expected Hazel's exact tap prompt")
    };
    let tokens = choices.clone();
    assert_eq!(tokens.len(), 2);

    let tap_snapshot =
        serde_json::to_value(PersistedGameState::capture(resumed.state().clone())).unwrap();
    let mut resumed = restore(tap_snapshot);
    assert!(resumed
        .act(GameAction::SelectCards {
            cards: vec![tokens[0]]
        })
        .is_err());
    assert_eq!(
        resumed.state().waiting_for,
        uninterrupted.state().waiting_for
    );
    for runner in [&mut uninterrupted, &mut resumed] {
        runner
            .act(GameAction::SelectCards {
                cards: tokens.clone(),
            })
            .unwrap();
        runner
            .act(GameAction::ChooseManaColor {
                choice: ManaChoice::Combination(vec![ManaType::White, ManaType::Blue]),
                count: 1,
            })
            .unwrap();
        assert_eq!(runner.life(P0), 18);
        assert!(runner.state().stack.is_empty());
        assert!(runner.state().objects[&hazel].tapped);
        assert!(tokens.iter().all(|id| runner.state().objects[id].tapped));
        assert_eq!(
            runner.state().players[0]
                .mana_pool
                .count_color(ManaType::White),
            1
        );
        assert_eq!(
            runner.state().players[0]
                .mana_pool
                .count_color(ManaType::Blue),
            1
        );
    }
}

#[test]
fn chthonian_legacy_false_commitment_restores_uncommitted_and_cancellable() {
    let db = fixtures();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let nightmare = scenario.add_real_card(P0, "Chthonian Nightmare", Zone::Battlefield, db);
    let sacrifice = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let _returned = scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);
    let mut runner = scenario.build();
    runner.state_mut().players[P0.0 as usize].energy = 3;
    let ability_index = runner.state().objects[&nightmare]
        .abilities
        .iter()
        .position(|ability| matches!(ability.kind, AbilityKind::Activated))
        .expect("Chthonian Nightmare activated ability");

    let mut waiting = runner
        .act(GameAction::ActivateAbility {
            source_id: nightmare,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap()
        .waiting_for;
    for _ in 0..16 {
        match waiting.clone() {
            WaitingFor::ChooseXValue { .. } => {
                waiting = runner
                    .act(GameAction::ChooseX { value: 2 })
                    .unwrap()
                    .waiting_for;
            }
            WaitingFor::ManaPayment { .. } => {
                waiting = runner.act(GameAction::PassPriority).unwrap().waiting_for;
            }
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                ..
            } => break,
            other => panic!("unexpected waiting state before sacrifice: {other:?}"),
        }
    }
    assert!(matches!(
        waiting,
        WaitingFor::PayCost {
            kind: PayCostKind::Sacrifice,
            ..
        }
    ));
    let live_pending = runner
        .state()
        .pending_cast
        .as_deref()
        .or_else(|| runner.state().waiting_for.pending_cast_ref())
        .expect("pending activation root");
    assert!(live_pending.activation_cost_snapshot.is_some());
    assert!(!live_pending.activation_cost_committed);

    let mut snapshot =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    downgrade_activation_commitment_to_legacy_writer(&mut snapshot);
    let mut restored = restore(snapshot);
    assert_eq!(restored.state().waiting_for, waiting);
    let restored_pending = restored
        .state()
        .pending_cast
        .as_deref()
        .or_else(|| restored.state().waiting_for.pending_cast_ref())
        .expect("pending activation root after restore");
    assert!(
        !restored_pending.activation_cost_committed,
        "a zero-obligation activation must not be over-committed on restore"
    );

    let next = restored
        .act(GameAction::CancelCast)
        .expect("an uncommitted zero-obligation activation remains cancellable");
    assert!(matches!(next.waiting_for, WaitingFor::Priority { player } if player == P0));
    assert_eq!(restored.state().players[P0.0 as usize].energy, 3);
    assert_eq!(restored.state().objects[&nightmare].zone, Zone::Battlefield);
    assert_eq!(restored.state().objects[&sacrifice].zone, Zone::Battlefield);
    assert!(restored.state().stack.is_empty());
}

const MINSC_BELOVED_RANGER_ORACLE: &str = "When Minsc enters, create Boo, a legendary 1/1 red Hamster creature token with trample and haste.\n{X}: Until end of turn, target creature you control has base power and toughness X/X and becomes a Giant in addition to its other types. Activate only as a sorcery.";

/// CR 601.2c + CR 601.2f + CR 602.2b: Minsc's `{X}` activation chooses X = 0
/// before targets, so its target-settlement carrier is still Open and its live
/// cost is concretized while `activation_residual` records the X detour. That
/// pre-cost state is not payment evidence: restoring at the target prompt must
/// leave the activation uncommitted and cancellable, exactly like the
/// uninterrupted game.
#[test]
fn minsc_zero_x_target_settlement_restores_uncommitted_and_cancellable() {
    let db = fixtures();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..3 {
        scenario.add_card_to_library_top(P0, "Plains");
        scenario.add_card_to_library_top(P1, "Plains");
    }
    let minsc = scenario
        .add_creature_from_oracle(
            P0,
            "Minsc, Beloved Ranger",
            3,
            3,
            MINSC_BELOVED_RANGER_ORACLE,
        )
        .id();
    let _hojo = scenario.add_real_card(P0, "Professor Hojo", Zone::Battlefield, db);
    let _bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let _bystander = scenario.add_creature(P0, "Bystander", 1, 1).id();
    let mut uninterrupted = scenario.build();

    let ability_index = uninterrupted.state().objects[&minsc]
        .abilities
        .iter()
        .position(|ability| matches!(ability.kind, AbilityKind::Activated))
        .expect("Minsc activated ability");
    uninterrupted
        .act(GameAction::ActivateAbility {
            source_id: minsc,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert!(matches!(
        uninterrupted.state().waiting_for,
        WaitingFor::ChooseXValue { player: P0, .. }
    ));
    uninterrupted.act(GameAction::ChooseX { value: 0 }).unwrap();

    let WaitingFor::TargetSelection {
        player: P0,
        pending_cast,
        target_slots,
        ..
    } = &uninterrupted.state().waiting_for
    else {
        panic!(
            "expected TargetSelection, got {:?}",
            uninterrupted.state().waiting_for
        );
    };
    assert_eq!(target_slots.len(), 1);
    assert!(!pending_cast.activation_cost_committed);
    assert_eq!(
        pending_cast.activation_residual,
        ActivationResidual::XMana,
        "reach guard: the X detour recorded its residual marker"
    );
    let snapshot = pending_cast
        .activation_cost_snapshot
        .as_deref()
        .expect("target-settlement cost snapshot");
    assert!(matches!(
        snapshot.lock,
        ActivationCostLock::Open {
            point: ActivationCostLockPoint::TargetSettlement
        }
    ));

    let wire =
        serde_json::to_value(PersistedGameState::capture(uninterrupted.state().clone())).unwrap();
    let mut restored = restore(wire);
    let restored_pending = restored
        .state()
        .waiting_for
        .pending_cast_ref()
        .expect("restored target prompt carries the pending activation");
    assert!(
        !restored_pending.activation_cost_committed,
        "an open target-settlement snapshot is pre-cost state, not payment evidence"
    );
    assert!(matches!(
        restored_pending.activation_cost_snapshot.as_deref(),
        Some(snapshot)
            if matches!(
                snapshot.lock,
                ActivationCostLock::Open {
                    point: ActivationCostLockPoint::TargetSettlement
                }
            )
    ));
    assert!(matches!(
        restored.state().waiting_for,
        WaitingFor::TargetSelection { player: P0, .. }
    ));
    assert!(uninterrupted.state().stack.is_empty());
    assert!(restored.state().stack.is_empty());

    let uninterrupted_cancel = uninterrupted
        .act(GameAction::CancelCast)
        .expect("the uninterrupted target prompt is cancellable");
    assert_eq!(
        uninterrupted_cancel.waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    let restored_cancel = restored
        .act(GameAction::CancelCast)
        .expect("the restored target prompt is cancellable too");
    assert_eq!(
        restored_cancel.waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(
        restored.state().waiting_for,
        uninterrupted.state().waiting_for
    );
    assert_eq!(restored.state().stack, uninterrupted.state().stack);
    assert!(restored.state().stack.is_empty());
    assert_eq!(restored.state().objects[&minsc].zone, Zone::Battlefield);
}
