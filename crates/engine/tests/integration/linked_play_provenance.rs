use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::game_object::{ExileSupplier, LinkedAbilitySource};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{
    filter_events_for_viewer, filter_state_for_unseated_viewer, filter_state_for_viewer,
};
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::{CastChoice, GameAction};
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastOfferKind, CastPaymentMode, GameState, PersistedGameState, PersistedRestoreFinalization,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolved_commands::{ResolvedLedgerEdit, ResolvedRulesCommand};
use engine::types::zones::Zone;

fn mana(color: ManaType, n: usize) -> Vec<ManaUnit> {
    (0..n)
        .map(|_| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect()
}

fn cast(runner: &mut GameRunner, object_id: ObjectId, mode: CastPaymentMode) -> Vec<GameEvent> {
    let card_id = runner.state().objects[&object_id].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id,
            card_id,
            targets: vec![],
            payment_mode: mode,
        })
        .expect("announce cast")
        .events
}

fn restore(runner: &mut GameRunner) {
    let encoded = serde_json::to_vec(&PersistedGameState::capture(runner.state().clone()))
        .expect("serialize authoritative pause");
    let persisted: PersistedGameState =
        serde_json::from_slice(&encoded).expect("deserialize authoritative pause");
    let restored = persisted
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("prepare restore")
        .finalize_after_rehydration(|state| {
            engine::game::rehydrate_game_from_card_db_with_finalization(
                state,
                shared_card_db().unwrap(),
                engine::game::CardDbRehydrationFinalization::Defer,
            );
            Ok(())
        })
        .expect("finish restore");
    *runner = GameRunner::from_state(restored);
}

fn assert_no_wire_provenance(value: impl serde::Serialize) {
    let wire = serde_json::to_string(&value).expect("serialize projection");
    assert!(!wire.contains("\"linked_exile\":"));
}

fn assert_projected(state: &GameState, events: &[GameEvent]) {
    for viewer in [P0, P1, PlayerId(u8::MAX)] {
        assert_no_wire_provenance(filter_state_for_viewer(state, viewer));
        assert_no_wire_provenance(filter_events_for_viewer(events, state, viewer));
    }
    assert_no_wire_provenance(filter_state_for_unseated_viewer(state));
}

fn paired_link(state: &GameState, source: ObjectId, card: ObjectId) -> LinkedAbilitySource {
    assert_eq!(state.objects[&card].zone, Zone::Exile);
    let link = state
        .exile_links
        .iter()
        .find(|link| link.exiled_id == card && link.source_id == source)
        .expect("the printed ability created the exile link");
    let Some(ExileSupplier::Paired(pair)) = link.supplier else {
        panic!("expected a characteristic supplier, got {link:?}");
    };
    assert_eq!(pair.creator.object_id, source);
    assert_eq!(pair.creator.incarnation, state.objects[&source].incarnation);
    pair
}

fn cast_event(events: &[GameEvent], object: ObjectId) -> &GameEvent {
    let mut found = events.iter().filter(
        |event| matches!(event, GameEvent::SpellCast { object_id, .. } if *object_id == object),
    );
    let event = found.next().expect("the cast published a SpellCast");
    assert!(found.next().is_none());
    event
}

fn assert_cast_pair(event: &GameEvent, expected: &[LinkedAbilitySource]) {
    let GameEvent::SpellCast { linked_exile, .. } = event else {
        panic!("expected SpellCast, got {event:?}");
    };
    assert_eq!(linked_exile, expected);
}

/// CR 601.2a + CR 601.2i + CR 607.2a: The pending cast survives a pause,
/// commits its exact pair, and can reconstruct the same event after exile.
#[test]
fn intrepid_cast_cancels_restores_and_recasts_by_occurrence() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let intrepid = scenario.add_real_card(P0, "Intrepid Paleontologist", Zone::Battlefield, db);
    let dinosaur = scenario.add_real_card(P0, "Colossal Dreadmaw", Zone::Graveyard, db);
    let bounce = scenario.add_real_card(P0, "Unsummon", Zone::Hand, db);
    let mut pool = mana(ManaType::Green, 14);
    pool.extend(mana(ManaType::Blue, 1));
    scenario.with_mana_pool(P0, pool);
    let mut runner = scenario.build();
    let index = runner.state().objects[&intrepid]
        .abilities
        .iter()
        .position(|ability| matches!(ability.effect.as_ref(), Effect::ChangeZone { .. }))
        .expect("Intrepid's exile activation");
    runner
        .activate(intrepid, index)
        .target_object(dinosaur)
        .resolve();
    let pair = paired_link(runner.state(), intrepid, dinosaur);

    let start_cast = |runner: &mut GameRunner| {
        let events = cast(runner, dinosaur, CastPaymentMode::Manual);
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::SpellCast { .. })));
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0)
        );
        assert_eq!(
            runner.state().pending_cast.as_ref().unwrap().linked_exile,
            [pair]
        );
        assert_projected(runner.state(), &events);
    };
    start_cast(&mut runner);
    let cancelled = runner
        .act(GameAction::CancelCast)
        .expect("cancel linked cast");
    assert!(!cancelled
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::SpellCast { .. })));
    assert!(runner.state().pending_cast.is_none());
    assert_eq!(paired_link(runner.state(), intrepid, dinosaur), pair);

    start_cast(&mut runner);
    restore(&mut runner);
    assert_eq!(
        runner.state().pending_cast.as_ref().unwrap().linked_exile,
        [pair]
    );
    let paid = runner
        .act(GameAction::PassPriority)
        .expect("commit manual mana payment");
    let published = cast_event(&paid.events, dinosaur);
    assert_cast_pair(published, &[pair]);
    let state = runner.state();
    assert!(!state
        .exile_links
        .iter()
        .any(|link| link.exiled_id == dinosaur));
    let spell = &state.objects[&dinosaur];
    assert_eq!(GameEvent::spell_cast(state, spell, P0), *published);
    assert_eq!(
        state.spells_cast_this_turn_by_player[&P0]
            .back()
            .unwrap()
            .linked_exile,
        [pair]
    );
    assert_eq!(
        state.spells_cast_this_game_by_player[&P0]
            .back()
            .unwrap()
            .linked_exile,
        [pair]
    );
    assert!(state.resolved_rules_journal.entries().iter().any(|entry| {
        matches!(
            entry.command.as_ref(),
            Some(ResolvedRulesCommand::LedgerEdit(command))
                if matches!(&command.edit,
                    ResolvedLedgerEdit::SpellCast { record, .. }
                        if record.spell_object_id == Some(dinosaur) && record.linked_exile == [pair])
        )
    }));
    assert_projected(state, &paid.events);

    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&dinosaur].zone, Zone::Battlefield);
    let bounce_result = runner.cast(bounce).target_object(dinosaur).resolve();
    assert_cast_pair(cast_event(bounce_result.events(), bounce), &[]);
    assert_eq!(runner.state().objects[&dinosaur].zone, Zone::Hand);

    let recast = cast(&mut runner, dinosaur, CastPaymentMode::Auto);
    assert_cast_pair(cast_event(&recast, dinosaur), &[]);
}

fn raphael_exiles_land(name: &str) -> (GameRunner, ObjectId, LinkedAbilitySource) {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let raphael = scenario.add_real_card(P0, "Raphael, Most Attitude", Zone::Battlefield, db);
    let creature = scenario.add_real_card(P0, "Colossal Dreadmaw", Zone::Hand, db);
    let land = scenario.add_real_card(P0, name, Zone::Library, db);
    scenario.add_real_card(P1, "Colossal Dreadmaw", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Colossal Dreadmaw", Zone::Battlefield, db);
    scenario.with_mana_pool(P0, mana(ManaType::Green, 6));
    let mut runner = scenario.build();
    cast(&mut runner, creature, CastPaymentMode::Auto);
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player, .. } if player == P0
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("exile the top card with Raphael");
    runner.advance_until_stack_empty();
    let pair = paired_link(runner.state(), raphael, land);

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(raphael, AttackTarget::Player(P1))])
        .expect("attack with Raphael");
    runner.advance_until_stack_empty();
    for _ in 0..24 {
        if runner.state().phase == Phase::PostCombatMain {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .declare_blockers(&[])
                    .expect("leave Raphael unblocked");
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected combat prompt: {other:?}"),
        }
    }
    runner.advance_to_phase(Phase::PostCombatMain);
    assert_eq!(runner.state().phase, Phase::PostCombatMain);
    assert!(matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0));
    (runner, land, pair)
}

fn land_plays(events: &[GameEvent], land: ObjectId) -> impl Iterator<Item = &GameEvent> {
    events.iter().filter(
        move |event| matches!(event, GameEvent::LandPlayed { object_id, .. } if *object_id == land),
    )
}

/// CR 305.1 + CR 614.12a + CR 607.2a: Ordinary and parked entry publish the
/// same linked land play. The parked play survives an authoritative restore.
#[test]
fn raphael_land_play_keeps_pair_through_entry_choice() {
    for name in ["Forest", "Breeding Pool"] {
        let (mut runner, land, pair) = raphael_exiles_land(name);
        let card_id = runner.state().objects[&land].card_id;
        let mut events = runner
            .act(GameAction::PlayLand {
                object_id: land,
                card_id,
            })
            .expect("play the land with Raphael's grant")
            .events;
        if name == "Breeding Pool" {
            let WaitingFor::ReplacementChoice {
                player, candidates, ..
            } = &runner.state().waiting_for
            else {
                panic!("Breeding Pool must pause for its replacement");
            };
            assert_eq!(*player, P0);
            let index = candidates
                .iter()
                .position(|candidate| candidate.description != "Decline")
                .expect("shock-land payment is offered");
            assert_eq!(land_plays(&events, land).count(), 0);
            assert!(runner
                .state()
                .deferred_entry_events
                .iter()
                .any(|parked| matches!(
                    &parked.event, GameEvent::LandPlayed { object_id, linked_exile, .. }
                    if *object_id == land && linked_exile == &[pair]
                )));
            assert_projected(runner.state(), &events);
            restore(&mut runner);
            events.extend(
                runner
                    .act(GameAction::ChooseReplacement { index })
                    .expect("accept shock-land payment after restoring")
                    .events,
            );
        }
        let plays: Vec<_> = land_plays(&events, land).collect();
        assert!(
            matches!(plays.as_slice(), [GameEvent::LandPlayed { from_zone: Zone::Exile, linked_exile, .. }] if linked_exile == &[pair])
        );
        assert_eq!(runner.state().objects[&land].zone, Zone::Battlefield);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_projected(runner.state(), &events);
    }
}

/// CR 702.60a + CR 601.2i: a terminal Ripple cast of the library hit has
/// no linked supplier, including when its SpellCast is reconstructed.
#[test]
fn terminal_ripple_cast_has_no_linked_supplier() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Red, 2));
    let initial = scenario.add_real_card(P0, "Surging Flame", Zone::Hand, db);
    let hit = scenario.add_real_card(P0, "Surging Flame", Zone::Library, db);
    let mut runner = scenario.build();
    let mut initial = runner.cast(initial).target_player(P1).commit();
    initial
        .act(GameAction::PassPriority)
        .expect("caster passes");
    initial
        .act(GameAction::PassPriority)
        .expect("opponent passes");
    assert!(matches!(
        initial.state().waiting_for,
        WaitingFor::RippleRevealChoice { .. }
    ));
    initial
        .act(GameAction::RippleChoice {
            choice: CastChoice::Cast,
        })
        .expect("reveal");
    assert!(matches!(
        initial.state().waiting_for,
        WaitingFor::CastOffer {
            player,
            kind: CastOfferKind::Ripple { hit_card, .. }
        } if player == P0 && hit_card == hit
    ));
    initial
        .act(GameAction::RippleChoice {
            choice: CastChoice::Cast,
        })
        .expect("cast terminal hit");
    assert!(matches!(
        initial.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ));
    let result = initial
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("target with terminal cast");
    assert_cast_pair(cast_event(&result.events, hit), &[]);
    let state = initial.state();
    assert_eq!(state.objects[&hit].zone, Zone::Stack);
    assert_cast_pair(&GameEvent::spell_cast(state, &state.objects[&hit], P0), &[]);
}

/// CR 707.12: Mizzix casts a new copy of the exiled card.
#[test]
fn cast_of_copy_of_exiled_card_has_no_linked_supplier() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Red, 4));
    let mastery = scenario.add_real_card(P0, "Mizzix's Mastery", Zone::Hand, db);
    let original = scenario.add_real_card(P0, "Unsummon", Zone::Graveyard, db);
    let target = scenario.add_real_card(P0, "Colossal Dreadmaw", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let mut committed = runner.cast(mastery).target_object(original).commit();
    committed
        .act(GameAction::PassPriority)
        .expect("caster passes");
    committed
        .act(GameAction::PassPriority)
        .expect("opponent passes");
    assert!(
        matches!(&committed.state().waiting_for, WaitingFor::ChooseFromZoneChoice { cards, .. } if cards.contains(&original))
    );
    let result = committed
        .act(GameAction::SelectCards {
            cards: vec![original],
        })
        .expect("cast copy");
    let mut events = result.events;
    assert!(matches!(
        committed.state().waiting_for,
        WaitingFor::CopyRetarget { .. }
    ));
    events.extend(
        committed
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .expect("target with cast copy")
            .events,
    );
    let copy = committed
        .state()
        .objects
        .values()
        .find(|obj| obj.is_copy && obj.zone == Zone::Stack)
        .expect("cast copy on the stack");
    assert_ne!(copy.id, original);
    assert_eq!(committed.state().objects[&original].zone, Zone::Exile);
    assert_cast_pair(cast_event(&events, copy.id), &[]);
}
