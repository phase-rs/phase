use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::game_object::{CastOrigin, ExileSupplier, LinkedAbilitySource};
use engine::game::ledger::apply_resolved_ledger_edit;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{
    filter_events_for_viewer, filter_state_for_unseated_viewer, filter_state_for_viewer,
};
use engine::types::ability::{ChoiceType, ChosenSubtypeKind, Effect, TargetRef};
use engine::types::actions::{CastChoice, GameAction};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastOfferKind, CastPaymentMode, GameState, PersistedGameState, PersistedRestoreFinalization,
    StackEntryKind, WaitingFor,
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
    assert_eq!(pair.pair.creator.object_id, source);
    assert_eq!(
        pair.pair.creator.incarnation,
        state.objects[&source].incarnation
    );
    pair.pair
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
/// retains its exact pair in the event and both ledgers after the link is gone.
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

fn raphael_exiles_top_card(
    mut scenario: GameScenario,
    name: &str,
) -> (GameRunner, ObjectId, LinkedAbilitySource) {
    let db = shared_card_db().expect("integration fixture");
    scenario.at_phase(Phase::PreCombatMain);
    let raphael = scenario.add_real_card(P0, "Raphael, Most Attitude", Zone::Battlefield, db);
    let creature = scenario.add_real_card(P0, "Colossal Dreadmaw", Zone::Hand, db);
    let top_card = scenario.add_real_card(P0, name, Zone::Library, db);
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
    let pair = paired_link(runner.state(), raphael, top_card);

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
    (runner, top_card, pair)
}

fn tap_land(runner: &mut GameRunner, land: ObjectId) {
    let (_, _, actions) = engine::ai_support::legal_actions_full(runner.state());
    let action = actions[&land]
        .iter()
        .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
        .expect("basic land can provide mana")
        .clone();
    runner.act(action).expect("tap basic land");
}

fn assert_ledger_pair(state: &GameState, spell: ObjectId, expected: &[LinkedAbilitySource]) {
    for ledger in [
        &state.spells_cast_this_turn_by_player,
        &state.spells_cast_this_game_by_player,
    ] {
        let record = ledger[&P0]
            .iter()
            .find(|record| record.spell_object_id == Some(spell))
            .expect("the spell has a cast ledger record");
        assert_eq!(record.linked_exile, expected);
    }
}

#[test]
fn raphael_splice_offer_keeps_pair_on_accept_and_decline() {
    let db = shared_card_db().expect("integration fixture");
    for accept in [false, true] {
        let mut scenario = GameScenario::new();
        let mountains: [_; 3] =
            std::array::from_fn(|_| scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db));
        let ray = scenario.add_real_card(P0, "Glacial Ray", Zone::Hand, db);
        let (mut runner, spike, pair) = raphael_exiles_top_card(scenario, "Lava Spike");
        for mountain in mountains {
            tap_land(&mut runner, mountain);
        }
        let mut events = cast(&mut runner, spike, CastPaymentMode::Auto);
        assert!(matches!(
            &runner.state().waiting_for,
            WaitingFor::SpliceOffer { player, pending_cast, eligible }
                if *player == P0 && pending_cast.object_id == spike && eligible == &[ray]
        ));
        events.extend(
            runner
                .act(GameAction::RespondToSpliceOffer {
                    card: accept.then_some(ray),
                })
                .expect("answer Glacial Ray's splice offer")
                .events,
        );
        for target in [TargetRef::Player(P1), TargetRef::Player(P0)]
            .into_iter()
            .take(if accept { 2 } else { 1 })
        {
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::TargetSelection { player, .. } if player == P0
            ));
            events.extend(
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(target),
                    })
                    .expect("choose a target for Lava Spike's announced text")
                    .events,
            );
        }
        assert_eq!(runner.state().objects[&spike].zone, Zone::Stack);
        assert_eq!(runner.state().objects[&ray].zone, Zone::Hand);
        assert_cast_pair(cast_event(&events, spike), &[pair]);
        assert_ledger_pair(runner.state(), spike, &[pair]);
    }
}

#[test]
fn departed_prowess_cast_cause_redacts_linked_pair() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    let mountain = scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    let swiftspear = scenario.add_real_card(P0, "Monastery Swiftspear", Zone::Battlefield, db);
    let island = scenario.add_real_card(P1, "Island", Zone::Battlefield, db);
    let stifle = scenario.add_real_card(P1, "Stifle", Zone::Hand, db);
    let (mut runner, spike, pair) = raphael_exiles_top_card(scenario, "Lava Spike");
    tap_land(&mut runner, mountain);
    runner.cast(spike).target_player(P1).commit();
    let prowess = runner
        .state()
        .stack
        .back()
        .expect("prowess is on the stack");
    assert_eq!(prowess.source_id, swiftspear);
    assert!(matches!(
        prowess.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    let prowess = prowess.id;
    if matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0) {
        runner
            .act(GameAction::PassPriority)
            .expect("P0 passes to P1");
    }
    assert!(matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1));
    tap_land(&mut runner, island);
    runner.cast(stifle).target_object(prowess).commit();
    for _ in 0..2 {
        runner
            .act(GameAction::PassPriority)
            .expect("pass to resolve Stifle");
    }
    let state = runner.state();
    assert_eq!(state.objects[&stifle].zone, Zone::Graveyard);
    assert_eq!(state.objects[&spike].zone, Zone::Stack);
    for (view, expected) in [
        (state.clone(), vec![pair]),
        (filter_state_for_viewer(state, P1), vec![]),
        (filter_state_for_unseated_viewer(state), vec![]),
    ] {
        let departed = view
            .departed_triggered_abilities
            .get(&prowess)
            .expect("the countered prowess trigger is retained");
        let StackEntryKind::TriggeredAbility {
            trigger_event: Some(event),
            ..
        } = &departed.kind
        else {
            panic!("the departed trigger must carry the cast cause");
        };
        assert!(matches!(event, GameEvent::SpellCast { object_id, .. } if *object_id == spike));
        assert_cast_pair(event, &expected);
    }
}

fn land_plays(events: &[GameEvent], land: ObjectId) -> impl Iterator<Item = &GameEvent> {
    events.iter().filter(
        move |event| matches!(event, GameEvent::LandPlayed { object_id, .. } if *object_id == land),
    )
}

/// CR 601.2b + CR 601.2i + CR 607.2a: Announcing a mode and its target
/// preserves the pair through cast publication and replay of the ledger edit.
#[test]
fn raphael_modal_cast_keeps_pair_in_event_and_replayed_ledger() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    let mountains = [
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db),
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db),
    ];
    let target = scenario.add_real_card(P1, "Colossal Dreadmaw", Zone::Battlefield, db);
    let (mut runner, spell, pair) = raphael_exiles_top_card(scenario, "Abrade");
    for mountain in mountains {
        tap_land(&mut runner, mountain);
    }
    let mut replay = runner.state().clone();
    let journal_start = replay.resolved_rules_journal.entries().len();
    let mut events = cast(&mut runner, spell, CastPaymentMode::Auto);
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::ModeChoice { player, pending_cast, unavailable_modes, .. }
            if *player == P0
                && pending_cast.object_id == spell
                && !engine::types::game_state::UnavailableMode::contains_index(unavailable_modes, 0)
    ));
    events.extend(
        runner
            .act(GameAction::SelectModes { indices: vec![0] })
            .expect("choose the damage mode")
            .events,
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { player, .. } if player == P0
    ));
    events.extend(
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .expect("target the creature and commit the cast")
            .events,
    );
    assert_cast_pair(cast_event(&events, spell), &[pair]);
    let state = runner.state();
    assert_eq!(state.objects[&spell].zone, Zone::Stack);
    let record = state.spells_cast_this_turn_by_player[&P0]
        .back()
        .expect("the cast has a turn ledger record");
    assert_eq!(record.spell_object_id, Some(spell));
    assert_eq!(record.from_zone, Zone::Exile);
    assert_eq!(record.linked_exile, [pair]);
    let command = state
        .resolved_rules_journal
        .entries()
        .iter()
        .skip(journal_start)
        .find_map(|entry| match entry.command.as_ref() {
            Some(ResolvedRulesCommand::LedgerEdit(command))
                if matches!(&command.edit, ResolvedLedgerEdit::SpellCast { record, .. }
                    if record.spell_object_id == Some(spell)) =>
            {
                Some(command)
            }
            _ => None,
        })
        .expect("the cast journaled its ledger edit");
    apply_resolved_ledger_edit(&mut replay, command).expect("replay the actual cast ledger edit");
    assert_eq!(
        replay.spells_cast_this_turn_by_player[&P0].back(),
        Some(record)
    );
    assert_eq!(
        replay.spells_cast_this_game_by_player[&P0].back(),
        Some(record)
    );
}

/// CR 305.1 + CR 603.2 + CR 614.12a + CR 607.2a: A linked land play
/// publishes once and collects play and entry observers after the choice.
#[test]
fn raphael_as_enters_land_play_publishes_and_collects_once() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    let city = scenario.add_real_card(P0, "City of Traitors", Zone::Battlefield, db);
    let kudzu = scenario.add_real_card(P0, "Vinelasher Kudzu", Zone::Battlefield, db);
    let (mut runner, land, pair) = raphael_exiles_top_card(scenario, "Cavern of Souls");
    runner.state_mut().all_creature_types = vec!["Dinosaur".into()];
    let card_id = runner.state().objects[&land].card_id;
    let mut events = runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id,
        })
        .expect("play Cavern with Raphael's grant")
        .events;
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::NamedChoice { player, choice_type: ChoiceType::CreatureType { .. }, options, .. }
            if *player == P0 && options.iter().any(|option| option == "Dinosaur")
    ));
    assert_eq!(runner.state().objects[&land].zone, Zone::Exile);
    assert_eq!(land_plays(&events, land).count(), 0);
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner
            .state()
            .deferred_entry_events
            .iter()
            .filter(|parked| matches!(
                &parked.event, GameEvent::LandPlayed { object_id, linked_exile, .. }
                    if *object_id == land && linked_exile == &[pair]
            ))
            .count(),
        1
    );
    events.extend(
        runner
            .act(GameAction::ChooseOption {
                choice: "Dinosaur".into(),
            })
            .expect("choose Cavern's creature type")
            .events,
    );
    if let WaitingFor::OrderTriggers {
        player, triggers, ..
    } = &runner.state().waiting_for
    {
        assert_eq!(*player, P0);
        assert_eq!(triggers.len(), 2);
        events.extend(
            runner
                .act(GameAction::OrderTriggers { order: vec![0, 1] })
                .expect("order the play and entry triggers")
                .events,
        );
    }
    let plays: Vec<_> = land_plays(&events, land).collect();
    assert!(matches!(
        plays.as_slice(),
        [GameEvent::LandPlayed { from_zone: Zone::Exile, linked_exile, .. }]
            if linked_exile == &[pair]
    ));
    assert!(!runner
        .state()
        .deferred_entry_events
        .iter()
        .any(|parked| matches!(
            &parked.event, GameEvent::LandPlayed { object_id, .. } if *object_id == land
        )));
    let cavern = &runner.state().objects[&land];
    assert_eq!(cavern.zone, Zone::Battlefield);
    assert_eq!(
        cavern
            .chosen_subtype_str(&ChosenSubtypeKind::CreatureType)
            .as_deref(),
        Some("Dinosaur")
    );
    for source in [city, kudzu] {
        assert_eq!(
            runner
                .state()
                .stack
                .iter()
                .filter(|entry| entry.source_id == source)
                .count(),
            1
        );
    }
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().objects[&city].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&kudzu]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&1)
    );
}

/// CR 305.1 + CR 614.12a + CR 607.2a: Ordinary and parked entry publish the
/// same linked land play. The parked play survives an authoritative restore.
#[test]
fn raphael_land_play_keeps_pair_through_entry_choice() {
    for name in ["Forest", "Breeding Pool"] {
        let (mut runner, land, pair) = raphael_exiles_top_card(GameScenario::new(), name);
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
/// no linked supplier on its published SpellCast.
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
}

/// CR 707.12: Isochron Scepter casts a new copy of the imprinted card.
#[test]
fn cast_of_copy_of_exiled_card_has_no_linked_supplier() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Colorless, 4));
    let scepter = scenario.add_real_card(P0, "Isochron Scepter", Zone::Hand, db);
    let original = scenario.add_real_card(P0, "Unsummon", Zone::Hand, db);
    let target = scenario.add_real_card(P1, "Colossal Dreadmaw", Zone::Battlefield, db);
    let mut runner = scenario.build();
    cast(&mut runner, scepter, CastPaymentMode::Auto);
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player, .. } if player == P0
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept Scepter's imprint");
    let pair = paired_link(runner.state(), scepter, original);

    runner
        .act(GameAction::ActivateAbility {
            source_id: scepter,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Scepter");
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player, .. } if player == P0
    ));
    let mut events = runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("copy the imprinted Unsummon")
        .events;
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player, .. } if player == P0
    ));
    events.extend(
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("cast the copy")
            .events,
    );
    // Unsummon has one legal target, so the cast asks for none.
    let copy_id = events
        .iter()
        .find_map(|event| match event {
            GameEvent::SpellCast { object_id, .. } => Some(*object_id),
            _ => None,
        })
        .expect("the copy is cast");

    let state = runner.state();
    let entry = state.stack.iter().find(|entry| entry.id == copy_id);
    let ability = entry.and_then(|entry| entry.ability()).expect("a spell");
    assert_eq!(ability.targets, [TargetRef::Object(target)]);
    let copy = &state.objects[&copy_id];
    assert_ne!(copy.id, original);
    assert_eq!(copy.card_id, state.objects[&original].card_id);
    assert_eq!(
        copy.copied_from_zone,
        Some(CastOrigin::of(&state.objects[&original]))
    );
    assert_eq!(copy.zone, Zone::Stack);
    assert_eq!(paired_link(state, scepter, original), pair);
    assert_cast_pair(cast_event(&events, copy.id), &[]);
    assert_ledger_pair(state, copy.id, &[]);
}
