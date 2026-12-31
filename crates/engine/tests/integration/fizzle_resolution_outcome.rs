//! Terminal stack receipts through printed-card production paths.
//! CR 608.2b distinguishes failed targeting from completed instructions;
//! CR 608.2n + CR 608.2p put publication after completion, not at a prompt.

use engine::game::merge::MergeSide;
use engine::game::object_reads::Reader;
use engine::game::scenario::{CastCommit, GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::{
    AlternativeCastDecision, GameAction, ResolveAllConsentDecision, ResolveAllScope,
};
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::game_state::{
    CastPaymentMode, CastingVariant, GameState, PersistedGameState, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolution::ResolutionStateWire;
use engine::types::zones::Zone;
use StackResolutionOutcome::{AllTargetsIllegal, Countered, NoLegalTarget, Resolved};

fn db() -> &'static engine::database::card_db::CardDatabase {
    crate::support::shared_card_db().expect("committed printed-card fixture")
}

fn mana(n: usize, ty: ManaType) -> Vec<ManaUnit> {
    (0..n)
        .map(|_| ManaUnit::new(ty, ObjectId(0), false, vec![]))
        .collect()
}

fn reports(events: &[GameEvent], entry: ObjectId) -> Vec<StackResolutionOutcome> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::StackResolved { object_id, outcome } if *object_id == entry => {
                Some(*outcome)
            }
            _ => None,
        })
        .collect()
}

fn exit_then_report(
    events: &[GameEvent],
    spell: ObjectId,
    zone: Zone,
    outcome: StackResolutionOutcome,
) {
    let exit = events
        .iter()
        .position(|event| {
            matches!(event,
        GameEvent::ZoneChanged { object_id, from: Some(Zone::Stack), to, .. }
            if *object_id == spell && *to == zone)
        })
        .expect("delivered stack exit");
    assert!(reports(&events[..exit], spell).is_empty());
    assert_eq!(reports(&events[exit + 1..], spell), [outcome]);
}

fn restore(value: serde_json::Value) -> Result<GameState, String> {
    serde_json::from_value::<PersistedGameState>(value)
        .map_err(|e| e.to_string())?
        .into_game_state()
        .map_err(|e| e.to_string())
}

fn restore_checkpoint(value: serde_json::Value, state_revision: u64) -> GameState {
    let mut state = restore(value).unwrap();
    // The engine deliberately does not persist this runtime publication counter.
    // Reattach the PRE-answer revision, not the completed result's revision, so
    // full-state equality still detects different increments during replay.
    state.state_revision = state_revision;
    state
}

fn checked_state(state: &GameState) -> GameState {
    restore_checkpoint(
        serde_json::to_value(PersistedGameState::capture(state.clone())).unwrap(),
        state.state_revision,
    )
}

fn respond(commit: &mut CastCommit<'_>, spell: ObjectId, target: ObjectId) {
    if matches!(
        commit.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ) {
        commit.act(GameAction::PassPriority).unwrap();
    }
    assert!(matches!(
        commit.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    commit.cast(spell).target_object(target).commit();
    commit.act(GameAction::PassPriority).unwrap();
    let mut result = commit.act(GameAction::PassPriority).unwrap();
    if let WaitingFor::ReplacementChoice { candidates, .. } = &commit.state().waiting_for {
        // CR 702.88a + CR 614.1a: Ephemerate's own Rebound rule competes with
        // Rest in Peace's graveyard redirect for the spell's exit. Choose
        // Rebound so the response resolves and arms its delayed recast.
        let index = candidates
            .iter()
            .position(|candidate| candidate.description.contains("Rebound rule"))
            .unwrap_or_else(|| {
                panic!(
                    "no Rebound rule candidate among {:?}",
                    candidates
                        .iter()
                        .map(|candidate| candidate.description.as_str())
                        .collect::<Vec<_>>()
                )
            });
        result = commit.act(GameAction::ChooseReplacement { index }).unwrap();
    }
    assert_eq!(reports(&result.events, spell), [Resolved]);
}

#[test]
fn spell_fizzle_reports_all_targets_illegal() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let bear = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    let bounce = s.add_real_card(P1, "Unsummon", Zone::Hand, db());
    s.with_mana_pool(P0, mana(1, ManaType::Red));
    s.with_mana_pool(P1, mana(1, ManaType::Blue));
    let mut r = s.build();
    let mut cast = r.cast(bolt).target_object(bear).commit();
    respond(&mut cast, bounce, bear);
    assert_eq!(cast.state().objects[&bear].zone, Zone::Hand);
    let done = cast.resolve();
    assert_eq!(done.state().players[1].life, 20);
    assert_eq!(done.zone_of(bolt), Zone::Graveyard);
    exit_then_report(done.events(), bolt, Zone::Graveyard, AllTargetsIllegal);
    assert!(matches!(
        done.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn aura_spell_fizzle_reports_all_targets_illegal() {
    // CR 608.3b + CR 608.2b: an Aura spell (Pacifism) whose target is illegal doesn't resolve.
    // Asserts the engine reports AllTargetsIllegal and no battlefield entry.
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let bear = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let pacifism = s.add_real_card(P0, "Pacifism", Zone::Hand, db());
    let bounce = s.add_real_card(P1, "Unsummon", Zone::Hand, db());
    s.with_mana_pool(P0, mana(2, ManaType::White));
    s.with_mana_pool(P1, mana(1, ManaType::Blue));
    let mut r = s.build();
    let mut cast = r.cast(pacifism).target_object(bear).commit();
    respond(&mut cast, bounce, bear);
    assert_eq!(cast.state().objects[&bear].zone, Zone::Hand);
    let done = cast.resolve();
    assert_eq!(done.zone_of(bear), Zone::Hand);
    assert_eq!(done.zone_of(pacifism), Zone::Graveyard);
    exit_then_report(done.events(), pacifism, Zone::Graveyard, AllTargetsIllegal);
    assert!(!done.events().iter().any(|event| {
        matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                to: Zone::Battlefield,
                ..
            } if *object_id == pacifism
        )
    }));
}

#[test]
fn targeted_copy_fizzles_under_its_own_identity_while_the_original_resolves() {
    // CR 707.10 + CR 608.2b: a copied spell is its own stack object and checks its own targets.
    // Asserts the engine reports the copy's failure under the copy's own stack id.
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let first_bear = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let second_bear = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    let twincast = s.add_real_card(P0, "Twincast", Zone::Hand, db());
    let bounce = s.add_real_card(P1, "Unsummon", Zone::Hand, db());
    s.with_mana_pool(P0, mana(1, ManaType::Red));
    s.with_mana_pool(P0, mana(2, ManaType::Blue));
    s.with_mana_pool(P1, mana(1, ManaType::Blue));
    let mut r = s.build();
    r.cast(bolt).target_object(first_bear).commit();
    r.cast(twincast).target_object(bolt).commit();
    r.act(GameAction::PassPriority).unwrap();
    let prompt = r.act(GameAction::PassPriority).unwrap();
    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id,
        target_slots,
        ..
    } = &prompt.waiting_for
    else {
        panic!(
            "Twincast must offer new targets for the copy, got {:?}",
            prompt.waiting_for
        );
    };
    let copy_id = *copy_id;
    assert_ne!(copy_id, bolt);
    let [slot] = target_slots.as_slice() else {
        panic!("the copy of Lightning Bolt must address one target");
    };
    assert_eq!(slot.current, Some(TargetRef::Object(first_bear)));
    assert!(slot
        .legal_alternatives
        .contains(&TargetRef::Object(second_bear)));
    let chosen = r
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(second_bear)),
        })
        .unwrap();
    assert!(matches!(
        chosen.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(r.state().stack.len(), 2);
    assert_eq!(r.state().stack.front().unwrap().id, bolt);
    assert_eq!(r.state().stack.back().unwrap().id, copy_id);

    r.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    r.cast(bounce).target_object(second_bear).commit();
    assert_eq!(r.state().objects[&bounce].zone, Zone::Stack);
    r.act(GameAction::PassPriority).unwrap();
    let bounced = r.act(GameAction::PassPriority).unwrap();
    assert_eq!(reports(&bounced.events, bounce), [Resolved]);
    assert_eq!(r.state().objects[&second_bear].zone, Zone::Hand);
    assert_eq!(r.state().objects[&first_bear].zone, Zone::Battlefield);

    let mut copy_events = Vec::new();
    copy_events.extend(r.act(GameAction::PassPriority).unwrap().events);
    copy_events.extend(r.act(GameAction::PassPriority).unwrap().events);
    assert_eq!(reports(&copy_events, copy_id), [AllTargetsIllegal]);
    assert!(reports(&copy_events, bolt).is_empty());
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack.front().unwrap().id, bolt);

    let mut original_events = Vec::new();
    original_events.extend(r.act(GameAction::PassPriority).unwrap().events);
    original_events.extend(r.act(GameAction::PassPriority).unwrap().events);
    assert_eq!(reports(&original_events, bolt), [Resolved]);
    assert!(reports(&original_events, copy_id).is_empty());
    assert_eq!(r.state().objects[&first_bear].zone, Zone::Graveyard);
    assert_eq!(r.state().objects[&second_bear].zone, Zone::Hand);
}

#[test]
fn successful_and_fizzled_bolts_report_after_their_replaced_exit() {
    for fizzle in [false, true] {
        for index in 0..2 {
            let mut s = GameScenario::new();
            s.at_phase(Phase::PreCombatMain);
            for _ in 0..2 {
                s.add_real_card(P1, "Rest in Peace", Zone::Battlefield, db());
            }
            let bear = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
            let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
            let blink = s.add_real_card(P1, "Ephemerate", Zone::Hand, db());
            s.with_mana_pool(P0, mana(1, ManaType::Red));
            s.with_mana_pool(P1, mana(1, ManaType::White));
            let mut r = s.build();
            let mut cast = if fizzle {
                r.cast(bolt).target_object(bear).commit()
            } else {
                r.cast(bolt).target_player(P1).commit()
            };
            if fizzle {
                respond(&mut cast, blink, bear);
            }
            cast.act(GameAction::PassPriority).unwrap();
            let prompt = cast.act(GameAction::PassPriority).unwrap();
            assert!(matches!(
                prompt.waiting_for,
                WaitingFor::ReplacementChoice {
                    player: P0,
                    candidate_count: 2,
                    ..
                }
            ));
            assert_eq!(cast.state().objects[&bolt].zone, Zone::Stack);
            assert_eq!(cast.state().players[1].life, if fizzle { 20 } else { 17 });
            assert!(reports(&prompt.events, bolt).is_empty());
            let checkpoint_revision = cast.state().state_revision;
            let archive =
                serde_json::to_value(PersistedGameState::capture(cast.state().clone())).unwrap();
            let debt = &archive["state"]["resolving_stack_outcome"]["SpellDelivery"];
            assert_eq!(debt["spell"]["object_id"], serde_json::json!(bolt));
            let expected = if fizzle { AllTargetsIllegal } else { Resolved };
            assert_eq!(debt["outcome"], serde_json::to_value(expected).unwrap());
            for viewer in [Some(P0), Some(P1), None] {
                let wire = serde_json::to_value(
                    engine::game::derived_views::ClientGameStateRef::wrap(cast.state(), viewer),
                )
                .unwrap();
                assert!(wire["state"].get("resolving_stack_outcome").is_none());
                assert!(!wire.to_string().contains("\"terminal_spell_report\""));
            }
            for (field, bad) in [
                ("/spell/incarnation", serde_json::json!(u64::MAX)),
                ("/destination", serde_json::json!("Hand")),
                (
                    "/outcome",
                    serde_json::to_value(if fizzle { Resolved } else { AllTargetsIllegal })
                        .unwrap(),
                ),
            ] {
                let mut corrupt = archive.clone();
                *corrupt
                    .pointer_mut(&format!(
                        "/state/resolving_stack_outcome/SpellDelivery{field}"
                    ))
                    .unwrap() = bad;
                assert!(restore(corrupt).is_err(), "{field}");
            }
            let mut corrupt = archive.clone();
            corrupt["state"]["resolving_spell_final_part"] = serde_json::json!({"spell": bolt});
            assert!(restore(corrupt).is_err());
            let mut corrupt = archive.clone();
            corrupt["state"]["waiting_for"] =
                serde_json::to_value(WaitingFor::Priority { player: P0 }).unwrap();
            assert!(restore(corrupt).is_err());
            let before_reject = cast.state().clone();
            assert!(cast
                .act(GameAction::ChooseReplacement { index: 99 })
                .is_err());
            assert_eq!(cast.state(), &before_reject);
            let answer = cast.act(GameAction::ChooseReplacement { index }).unwrap();
            exit_then_report(&answer.events, bolt, Zone::Exile, expected);
            assert!(matches!(answer.waiting_for, WaitingFor::Priority { .. }));
            let completed = cast.state().clone();
            *cast.state_mut() = restore_checkpoint(archive, checkpoint_revision);
            let replay = cast.act(GameAction::ChooseReplacement { index }).unwrap();
            assert_eq!(replay.events, answer.events);
            assert_eq!(replay.waiting_for, answer.waiting_for);
            assert_eq!(cast.state(), &completed);
            assert!(reports(&cast.act(GameAction::PassPriority).unwrap().events, bolt).is_empty());
        }
    }
}

#[test]
fn fatal_push_instruction_condition_is_not_target_failure() {
    for (target_name, destroyed) in [("Serra Angel", false), ("Grizzly Bears", true)] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let target = s.add_real_card(P1, target_name, Zone::Battlefield, db());
        let spell = s.add_real_card(P0, "Fatal Push", Zone::Hand, db());
        s.with_mana_pool(P0, mana(1, ManaType::Black));
        let mut r = s.build();
        let done = r.cast(spell).target_object(target).resolve();
        assert_eq!(
            done.zone_of(target),
            if destroyed {
                Zone::Graveyard
            } else {
                Zone::Battlefield
            }
        );
        exit_then_report(done.events(), spell, Zone::Graveyard, Resolved);
        assert!(matches!(
            done.final_waiting_for(),
            WaitingFor::Priority { .. }
        ));
    }
}

#[test]
fn cipher_accept_and_decline_report_with_the_move_not_the_offer() {
    for encode in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let host = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
        let spell = s.add_real_card(P0, "Last Thoughts", Zone::Hand, db());
        let drawn = s.add_real_card(P0, "Island", Zone::Library, db());
        s.with_mana_pool(P0, mana(4, ManaType::Blue));
        let mut r = s.build();
        r.cast(spell).commit();
        r.act(GameAction::PassPriority).unwrap();
        let offer = r.act(GameAction::PassPriority).unwrap();
        assert!(
            matches!(offer.waiting_for, WaitingFor::CipherEncodeChoice { card_id, .. } if card_id == spell)
        );
        assert_eq!(r.state().objects[&drawn].zone, Zone::Hand);
        assert!(reports(&offer.events, spell).is_empty());
        *r.state_mut() = checked_state(r.state());
        let answer = r
            .act(GameAction::CipherEncode {
                creature: encode.then_some(host),
            })
            .unwrap();
        exit_then_report(
            &answer.events,
            spell,
            if encode { Zone::Exile } else { Zone::Graveyard },
            Resolved,
        );
        assert_eq!(
            engine::game::cipher::encoded_cards_on_creature(r.state(), host).contains(&spell),
            encode
        );
        assert!(matches!(answer.waiting_for, WaitingFor::Priority { .. }));
        assert!(reports(&r.act(GameAction::PassPriority).unwrap().events, spell).is_empty());
    }
}

/// CR 702.99a + CR 616.1: declining to encode leaves the card's ordinary
/// graveyard move subject to replacement, even though the draw has finished.
#[test]
fn declining_cipher_reports_after_the_replacement_delivers_the_spell() {
    use engine::types::proposed_event::ProposedEvent;
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let host = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let rip = s.add_real_card(P1, "Rest in Peace", Zone::Battlefield, db());
    let leyline = s.add_real_card(P1, "Leyline of the Void", Zone::Battlefield, db());
    let spell = s.add_real_card(P0, "Last Thoughts", Zone::Hand, db());
    let drawn = s.add_real_card(P0, "Island", Zone::Library, db());
    s.with_mana_pool(P0, mana(4, ManaType::Blue));
    let mut r = s.build();
    let mut prefix = r.cast(spell).commit().events().to_vec();
    for _ in 0..2 {
        prefix.extend(r.act(GameAction::PassPriority).unwrap().events);
    }
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::CipherEncodeChoice {player:P0,card_id,creatures} if *card_id == spell && creatures.contains(&host))
    );
    assert_eq!(r.state().objects[&drawn].zone, Zone::Hand);
    assert!(reports(&prefix, spell).is_empty());
    let decline = answer_from_parked_state(&mut r, GameAction::CipherEncode { creature: None });
    assert!(reports(&decline, spell).is_empty());
    assert_eq!(r.state().objects[&spell].zone, Zone::Stack);
    let WaitingFor::ReplacementChoice {
        player: P0,
        candidate_count: 2,
        candidates,
        ..
    } = &r.state().waiting_for
    else {
        panic!(
            "expected both graveyard replacements, got {:?}",
            r.state().waiting_for
        );
    };
    let choices = [rip, leyline].map(|source| {
        candidates
            .iter()
            .position(|choice| choice.source_id == source)
            .unwrap()
    });
    assert!(
        matches!(&r.state().pending_replacement.as_ref().unwrap().proposed,
        ProposedEvent::ZoneChange{object_id,from:Zone::Stack,to:Zone::Graveyard,..} if *object_id==spell)
    );
    let parked = r.state().clone();
    for (index, source) in choices.into_iter().zip([rip, leyline]) {
        *r.state_mut() = parked.clone();
        let delivered = answer_from_parked_state(&mut r, GameAction::ChooseReplacement { index });
        assert!(delivered.iter().any(|event|matches!(event,GameEvent::ReplacementApplied{source_id,..} if *source_id==source)));
        exit_then_report(&delivered, spell, Zone::Exile, Resolved);
        assert_eq!(r.state().objects[&spell].zone, Zone::Exile);
        assert!(!engine::game::cipher::encoded_cards_on_creature(r.state(), host).contains(&spell));
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        assert!(reports(&r.act(GameAction::PassPriority).unwrap().events, spell).is_empty());
    }
}

#[test]
fn looters_activation_reports_after_the_discard() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let looter = s.add_real_card(P0, "Merfolk Looter", Zone::Battlefield, db());
    let drawn = s.add_real_card(P0, "Island", Zone::Library, db());
    let discard = s.add_real_card(P0, "Plains", Zone::Hand, db());
    let mut r = s.build();
    r.act(GameAction::ActivateAbility {
        source_id: looter,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    let entry = r.state().stack.back().unwrap().id;
    assert_ne!(entry, looter);
    r.act(GameAction::PassPriority).unwrap();
    let prompt = r.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        prompt.waiting_for,
        WaitingFor::DiscardChoice { .. }
    ));
    assert_eq!(r.state().objects[&drawn].zone, Zone::Hand);
    assert!(reports(&prompt.events, entry).is_empty());
    let checkpoint_revision = r.state().state_revision;
    let archive = serde_json::to_value(PersistedGameState::capture(r.state().clone())).unwrap();
    assert_eq!(
        archive["state"]["resolving_stack_outcome"]["Instructions"]["entry"],
        serde_json::json!(entry)
    );
    let answer = r
        .act(GameAction::SelectCards {
            cards: vec![discard],
        })
        .unwrap();
    assert_eq!(r.state().objects[&discard].zone, Zone::Graveyard);
    assert_eq!(reports(&answer.events, entry), [Resolved]);
    assert!(matches!(answer.waiting_for, WaitingFor::Priority { .. }));
    let completed = r.state().clone();
    *r.state_mut() = restore_checkpoint(archive, checkpoint_revision);
    let replay = r
        .act(GameAction::SelectCards {
            cards: vec![discard],
        })
        .unwrap();
    assert_eq!(replay.events, answer.events);
    assert_eq!(r.state(), &completed);
}

fn vandal(s: &mut GameScenario) -> ObjectId {
    s.add_creature_to_hand_from_oracle(
        P0,
        "Manic Vandal",
        2,
        2,
        "When this creature enters, destroy target artifact.",
    )
    .with_subtypes(vec!["Human", "Warrior"])
    .with_mana_cost(ManaCost::Cost {
        shards: vec![ManaCostShard::Red],
        generic: 2,
    })
    .id()
}

#[test]
fn vandal_with_no_artifact_has_one_placement_identity_but_no_resolving_trigger() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let source = vandal(&mut s);
    s.with_mana_pool(P0, mana(3, ManaType::Red));
    let mut r = s.build();
    r.cast(source).commit();
    use engine::game::engine_resolve_batch::{
        resolve_all_fast_forward, ResolveAllCallbackDecision,
    };
    let result = resolve_all_fast_forward(r.state_mut(), P0, 0, |_, _| {
        ResolveAllCallbackDecision::Action(GameAction::PassPriority)
    })
    .unwrap();
    assert_eq!(result.items_resolved, 1);
    assert_eq!(r.state().objects[&source].zone, Zone::Battlefield);
    let removed: Vec<_> = result
        .events
        .iter()
        .filter_map(|event| match event {
            GameEvent::StackResolved {
                object_id,
                outcome: NoLegalTarget,
            } => Some(*object_id),
            _ => None,
        })
        .collect();
    assert_eq!(removed.len(), 1);
    assert_ne!(removed[0], source);
    assert_eq!(reports(&result.events, source), [Resolved]);
    assert!(!result
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::AbilityTriggered { .. })));
    assert!(!result.events.iter().any(
        |event| matches!(event, GameEvent::StackPushed { object_id } if *object_id == removed[0])
    ));
    assert!(r.state().stack.is_empty() && r.state().pending_trigger.is_none());
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert!(reports(&r.act(GameAction::PassPriority).unwrap().events, removed[0]).is_empty());
}

#[test]
fn noctis_with_no_equipment_reports_one_removal_without_push_or_cursor() {
    // Noctis, Heir Apparent: "Whenever a creature you control enters during
    // combat, you may attach target Equipment you control to target creature
    // you control."
    // Ephemerate: "Exile target creature you control, then return it to the
    // battlefield under its owner's control."
    // Both cards use the committed full Oracle/ability fixtures, not overrides.
    let mut s = GameScenario::new();
    s.at_phase(Phase::BeginCombat);
    let noctis = s.add_real_card(P0, "Noctis, Heir Apparent", Zone::Battlefield, db());
    let blink = s.add_real_card(P0, "Ephemerate", Zone::Hand, db());
    s.with_mana_pool(P0, mana(1, ManaType::White));
    let mut r = s.build();
    r.cast(blink).target_object(noctis).commit();
    let mut events = r.act(GameAction::PassPriority).unwrap().events;
    let finished = r.act(GameAction::PassPriority).unwrap();
    events.extend(finished.events);

    // Reach guard: the real spell returned Noctis during combat, generating
    // the event for its printed trigger through the production pipeline.
    assert_eq!(r.state().phase, Phase::BeginCombat);
    assert_eq!(r.state().objects[&noctis].zone, Zone::Battlefield);
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::ZoneChanged {
            object_id,
            from: Some(Zone::Exile),
            to: Zone::Battlefield,
            ..
        } if *object_id == noctis
    )));
    assert_eq!(reports(&events, blink), [Resolved]);
    let removed: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::StackResolved {
                object_id,
                outcome: NoLegalTarget,
            } => Some(*object_id),
            _ => None,
        })
        .collect();
    // CR 603.3d: "you may attach" does not make the printed targets optional.
    // Reverting the typed attachment absence makes this count zero, not one.
    assert_eq!(removed.len(), 1);
    assert_ne!(removed[0], noctis);
    assert_ne!(removed[0], blink);
    assert_eq!(reports(&events, removed[0]), [NoLegalTarget]);
    assert!(!events
        .iter()
        .any(|event| matches!(event, GameEvent::StackPushed { .. })));
    assert!(r.state().stack.is_empty());
    assert!(r.state().pending_trigger.is_none());
    assert!(r.state().pending_trigger_entry.is_none());
    assert!(r.state().pending_trigger_event_batch.is_empty());
    assert!(r.state().pending_trigger_order.is_none());
    assert!(r.state().deferred_triggers.is_empty());
    let saved = serde_json::to_value(PersistedGameState::capture(r.state().clone())).unwrap();
    assert!(saved["state"]["pending_trigger_firing"].is_null());
    assert!(matches!(finished.waiting_for, WaitingFor::Priority { .. }));
    assert!(reports(&r.act(GameAction::PassPriority).unwrap().events, removed[0]).is_empty());
}

#[test]
fn placed_vandal_trigger_fizzles_only_after_its_artifact_leaves() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let source = vandal(&mut s);
    let target = s.add_real_card(P1, "Ornithopter", Zone::Battlefield, db());
    let bounce = s.add_real_card(P1, "Unsummon", Zone::Hand, db());
    s.with_mana_pool(P0, mana(3, ManaType::Red));
    s.with_mana_pool(P1, mana(1, ManaType::Blue));
    let mut r = s.build();
    let mut cast = r.cast(source).commit();
    cast.act(GameAction::PassPriority).unwrap();
    let entered = cast.act(GameAction::PassPriority).unwrap();
    assert_eq!(reports(&entered.events, source), [Resolved]);
    let trigger = cast.state().stack.back().unwrap();
    assert_eq!(trigger.source_id, source);
    let entry = trigger.id;
    respond(&mut cast, bounce, target);
    let done = cast.resolve();
    assert_eq!(done.zone_of(target), Zone::Hand);
    assert_eq!(reports(done.events(), entry), [AllTargetsIllegal]);
}

#[test]
fn mutate_is_reported_only_after_the_merge() {
    let (r, spell, host) = gemrazer_merge_offer();
    for (side, expected) in [
        (MergeSide::Top, [spell, host]),
        (MergeSide::Bottom, [host, spell]),
    ] {
        let mut state = r.state().clone();
        let done =
            apply_live_and_restored(&mut state, P0, GameAction::ChooseMutateMergeSide { side });
        assert_eq!(state.objects[&host].merged_components, expected);
        assert_successful_merge(&done, spell, host);
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert_rejected_merge_answer(&mut state, P0);
    }
}

#[test]
fn clone_is_reported_only_after_its_last_entry_choice() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let host = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    s.add_real_card(P0, "Serra Angel", Zone::Battlefield, db());
    let spell = s.add_real_card(P0, "Clone", Zone::Hand, db());
    s.with_mana_pool(P0, mana(4, ManaType::Blue));
    let mut r = s.build();
    r.cast(spell).commit();
    r.act(GameAction::PassPriority).unwrap();
    let prompt = r.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        prompt.waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    assert!(reports(&prompt.events, spell).is_empty());
    let checkpoint_revision = r.state().state_revision;
    let archive = serde_json::to_value(PersistedGameState::capture(r.state().clone())).unwrap();
    assert_eq!(
        archive["state"]["resolution_state_version"],
        engine::types::resolution::RESOLUTION_STATE_WIRE_VERSION
    );
    assert_eq!(
        archive["state"]["resolving_stack_outcome"]["Instructions"]["entry"],
        serde_json::json!(spell)
    );
    let mut corrupt = archive.clone();
    corrupt["state"]["resolving_stack_outcome"] =
        serde_json::json!({"Instructions": {"entry": u64::MAX}});
    assert!(restore(corrupt).is_err());
    let mut scalar = archive.clone();
    *r.state_mut() = restore_checkpoint(archive, checkpoint_revision);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    scalar["state"]["resolving_stack_outcome"] = "Resolved".into();
    assert!(restore(scalar).is_err());
    let copy = r.act(GameAction::ChooseReplacement { index: 0 }).unwrap();
    assert!(
        matches!(copy.waiting_for, WaitingFor::CopyTargetChoice { ref valid_targets, .. } if valid_targets.contains(&host))
    );
    assert!(reports(&copy.events, spell).is_empty());
    let entered = r
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(host)),
        })
        .unwrap();
    assert_eq!(r.state().objects[&spell].name, "Grizzly Bears");
    assert_eq!(r.state().objects[&spell].zone, Zone::Battlefield);
    assert_eq!(reports(&entered.events, spell), [Resolved]);
    assert!(matches!(entered.waiting_for, WaitingFor::Priority { .. }));
}

fn check_historical_gemrazer_prefix(case: &serde_json::Value, version: u64) {
    let wire = &case["state"];
    assert_eq!(case["original_wire_version"], version);
    assert_eq!(wire["resolution_state_version"], version);
    assert!(wire.get("resolving_stack_outcome").is_none());
    let frame = &wire["resolution_frames"]["frames"][0];
    assert_eq!(frame["type"], "MutateMerge");
    assert!(frame["data"].get("report").is_none());
    let entry: engine::types::game_state::StackEntry =
        serde_json::from_value(case["entry"].clone()).unwrap();
    let prefix: Vec<GameEvent> = serde_json::from_value(case["prefix"].clone()).unwrap();
    assert_eq!(reports(&prefix, entry.id), [Resolved]);
    let saved = serde_json::from_value::<ResolutionStateWire>(wire.clone())
        .unwrap()
        .into_game_state();
    let WaitingFor::MutateMergeChoice {
        merging_id,
        target_id,
        ..
    } = saved.waiting_for
    else {
        panic!("v{version} Gemrazer did not restore to its merge choice");
    };
    assert_eq!(merging_id, entry.id);
    let mut scalar = wire.clone();
    scalar["resolving_stack_outcome"] = "Resolved".into();
    assert!(serde_json::from_value::<ResolutionStateWire>(scalar).is_err());
    let mut fabricated = wire.clone();
    fabricated["resolution_frames"]["frames"][0]["data"]["report"] = serde_json::json!("Owed");
    assert!(
        serde_json::from_value::<ResolutionStateWire>(fabricated).is_err(),
        "a v{version} writer cannot owe a second report after publishing the historical prefix"
    );
    for (side, expected) in [
        (MergeSide::Top, [merging_id, target_id]),
        (MergeSide::Bottom, [target_id, merging_id]),
    ] {
        let mut state = saved.clone();
        let events =
            apply_live_and_restored(&mut state, P0, GameAction::ChooseMutateMergeSide { side });
        assert!(events.iter().any(|event| matches!(event, GameEvent::Mutated { merging_id, .. } if *merging_id == entry.id)));
        assert_eq!(state.objects[&target_id].merged_components, expected);
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert!(reports(&events, entry.id).is_empty());
    }
}

#[test]
fn authentic_v18_and_v19_gemrazer_prefixes_are_not_reported_again() {
    for (version, captured) in [
        (18, include_str!("../fixtures/terminal_stack_v18.json")),
        (19, include_str!("../fixtures/terminal_stack_v19.json")),
    ] {
        let archive: serde_json::Value = serde_json::from_str(captured).unwrap();
        check_historical_gemrazer_prefix(&archive["gemrazer"], version);
    }
}

#[test]
fn authentic_v17_prefixes_are_not_reported_again() {
    let archive: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/terminal_stack_v17.json")).unwrap();
    check_historical_gemrazer_prefix(&archive["gemrazer"], 17);
    for name in ["bolt_final_move", "cipher", "station"] {
        let case = &archive[name];
        assert_eq!(case["original_wire_version"], 17);
        assert_eq!(case["state"]["resolution_state_version"], 17);
        let entry: engine::types::game_state::StackEntry =
            serde_json::from_value(case["entry"].clone()).unwrap();
        let prefix: Vec<GameEvent> = serde_json::from_value(case["prefix"].clone()).unwrap();
        assert_eq!(reports(&prefix, entry.id), [Resolved]);
        for choice in 0..2 {
            let mut state = serde_json::from_value::<ResolutionStateWire>(case["state"].clone())
                .unwrap()
                .into_game_state();
            let action = match (&state.waiting_for, name) {
                (
                    WaitingFor::CipherEncodeChoice {
                        card_id, creatures, ..
                    },
                    "cipher",
                ) => {
                    assert_eq!(*card_id, entry.id);
                    assert!(!creatures.is_empty());
                    GameAction::CipherEncode {
                        creature: (choice == 0).then_some(creatures[0]),
                    }
                }
                (
                    WaitingFor::ReplacementChoice {
                        candidate_count: 2, ..
                    },
                    "bolt_final_move" | "station",
                ) => GameAction::ChooseReplacement { index: choice },
                (wait, _) => panic!("{name}: {wait:?}"),
            };
            let answer = engine::game::engine::apply(&mut state, P0, action).unwrap();
            assert!(reports(&answer.events, entry.id).is_empty(), "{name}");
            assert!(matches!(answer.waiting_for, WaitingFor::Priority { .. }));
            match name {
                "bolt_final_move" => assert_eq!(state.objects[&entry.id].zone, Zone::Exile),
                "cipher" => assert_eq!(
                    state.objects[&entry.id].zone,
                    if choice == 0 {
                        Zone::Exile
                    } else {
                        Zone::Graveyard
                    }
                ),
                "station" => assert!(answer
                    .events
                    .iter()
                    .any(|event| matches!(event, GameEvent::Stationed { .. }))),
                _ => unreachable!(),
            }
        }
    }
}

#[test]
fn station_reports_only_after_the_counter_replacement() {
    use engine::types::counter::CounterType;
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let ship = s.add_real_card(P0, "The Seriema", Zone::Battlefield, db());
    let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    s.add_real_card(P0, "Doubling Season", Zone::Battlefield, db());
    s.add_real_card(P0, "Pir, Imaginative Rascal", Zone::Battlefield, db());
    let mut r = s.build();
    r.act(GameAction::ActivateStation {
        spacecraft_id: ship,
        creature_id: None,
    })
    .unwrap();
    r.act(GameAction::ActivateStation {
        spacecraft_id: ship,
        creature_id: Some(bear),
    })
    .unwrap();
    let entry = r.state().stack.back().unwrap().id;
    r.act(GameAction::PassPriority).unwrap();
    let prompt = r.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        prompt.waiting_for,
        WaitingFor::ReplacementChoice {
            candidate_count: 2,
            ..
        }
    ));
    assert!(reports(&prompt.events, entry).is_empty());
    assert!(!prompt
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::Stationed { .. })));
    let saved = r.state().clone();
    let mut totals = [0; 2];
    for (index, total) in totals.iter_mut().enumerate() {
        *r.state_mut() = checked_state(&saved);
        let done = r.act(GameAction::ChooseReplacement { index }).unwrap();
        *total = r.state().objects[&ship].counters(Reader::Outside)
            [&CounterType::Generic("charge".into())];
        let stationed = done.events.iter().position(|event| matches!(event, GameEvent::Stationed { spacecraft_id, creature_id, .. } if *spacecraft_id == ship && *creature_id == bear)).unwrap();
        assert!(reports(&done.events[..stationed], entry).is_empty());
        assert_eq!(reports(&done.events[stationed + 1..], entry), [Resolved]);
        assert_eq!(r.state().objects[&bear].power(Reader::Outside), Some(2));
    }
    totals.sort_unstable();
    assert_eq!(totals, [5, 6]);
}

#[test]
fn wrangle_checks_power_at_resolution_start_not_after_its_own_control_change() {
    use engine::game::keywords::has_keyword;
    use engine::types::keywords::Keyword;
    for grow_first in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let angel = s.add_real_card(P1, "Serra Angel", Zone::Battlefield, db());
        s.add_real_card(P0, "Glorious Anthem", Zone::Battlefield, db());
        let wrangle = s.add_spell_to_hand_from_oracle(P0, "Wrangle", false,
            "Gain control of target creature with power 4 or less until end of turn. Untap that creature. It gains haste until end of turn.")
            .with_mana_cost(ManaCost::Cost { shards: vec![ManaCostShard::Red], generic: 1 }).id();
        let growth = s.add_real_card(P1, "Giant Growth", Zone::Hand, db());
        s.with_mana_pool(P0, mana(2, ManaType::Red));
        s.with_mana_pool(P1, mana(1, ManaType::Green));
        let mut r = s.build();
        r.state_mut().objects.get_mut(&angel).unwrap().tapped = true;
        assert!(r.state().objects[&wrangle]
            .abilities
            .iter()
            .all(engine::game::ability_utils::ability_definition_supported));
        assert_eq!(r.state().objects[&angel].power(Reader::Outside), Some(4));
        let mut cast = r.cast(wrangle).target_object(angel).commit();
        if grow_first {
            respond(&mut cast, growth, angel);
        }
        let before = &cast.state().objects[&angel];
        assert_eq!(before.controller, P1);
        assert!(before.tapped);
        assert_eq!(
            before.power(Reader::Outside),
            Some(if grow_first { 7 } else { 4 })
        );
        let done = cast.resolve();
        let after = &done.state().objects[&angel];
        assert_eq!(after.controller, if grow_first { P1 } else { P0 });
        assert_eq!(
            after.power(Reader::Outside),
            Some(if grow_first { 7 } else { 5 })
        );
        assert_eq!(after.tapped, grow_first);
        assert_eq!(has_keyword(after, &Keyword::Haste), !grow_first);
        exit_then_report(
            done.events(),
            wrangle,
            Zone::Graveyard,
            if grow_first {
                AllTargetsIllegal
            } else {
                Resolved
            },
        );
    }
}

#[test]
fn mana_activation_has_no_stack_report_but_looter_reports_once() {
    use engine::types::game_state::{ManaChoice, PayCostKind};
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let altar = s.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db());
    let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let looter = s.add_real_card(P0, "Merfolk Looter", Zone::Battlefield, db());
    let discard = s.add_real_card(P0, "Plains", Zone::Hand, db());
    s.add_real_card(P0, "Island", Zone::Library, db());
    let mut r = s.build();
    let mana_before = r.state().players[0].mana_pool.total();
    let activated = r
        .act(GameAction::ActivateAbility {
            source_id: altar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert!(
        matches!(&activated.waiting_for, WaitingFor::PayCost { kind: PayCostKind::Sacrifice, choices, .. } if choices.contains(&bear))
    );
    let sacrificed = r
        .act(GameAction::SelectCards { cards: vec![bear] })
        .unwrap();
    assert!(matches!(
        sacrificed.waiting_for,
        WaitingFor::ChooseManaColor { .. }
    ));
    let paid = r
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Black),
            count: 1,
        })
        .unwrap();
    assert_eq!(r.state().objects[&bear].zone, Zone::Graveyard);
    assert!(matches!(paid.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(r.state().players[0].mana_pool.total(), mana_before + 1);
    let events: Vec<_> = activated
        .events
        .iter()
        .chain(&sacrificed.events)
        .chain(&paid.events)
        .collect();
    assert_eq!(events.iter().filter(|event| matches!(event, GameEvent::ManaAdded { mana_type: ManaType::Black, source_id, .. } if *source_id == altar)).count(), 1);
    assert!(!events.iter().any(|event| matches!(
        event,
        GameEvent::StackResolved { .. } | GameEvent::StackPushed { .. }
    )));
    assert!(r.state().stack.is_empty());
    assert!(
        serde_json::to_value(PersistedGameState::capture(r.state().clone())).unwrap()["state"]
            .get("resolving_stack_outcome")
            .is_none()
    );
    r.act(GameAction::ActivateAbility {
        source_id: looter,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    let entry = r.state().stack.back().unwrap().id;
    r.act(GameAction::PassPriority).unwrap();
    let prompt = r.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        prompt.waiting_for,
        WaitingFor::DiscardChoice { .. }
    ));
    assert!(reports(&prompt.events, entry).is_empty());
    let answer = r
        .act(GameAction::SelectCards {
            cards: vec![discard],
        })
        .unwrap();
    assert_eq!(reports(&answer.events, entry), [Resolved]);
    assert!(reports(&answer.events, altar).is_empty());
}

#[test]
fn copied_permanent_reports_after_its_redirected_entry() {
    for moonlights in 0..=2 {
        for index in 0..moonlights.max(1) {
            let mut s = GameScenario::new();
            s.at_phase(Phase::PreCombatMain);
            let moons: Vec<_> = (0..moonlights)
                .map(|_| s.add_real_card(P0, "Hallowed Moonlight", Zone::Hand, db()))
                .collect();
            let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Hand, db());
            let major = s.add_real_card(P0, "Double Major", Zone::Hand, db());
            s.with_library_top(P0, &["Island", "Forest", "Plains"]);
            let mut pool = mana(2, ManaType::White);
            pool.extend(mana(4, ManaType::Green));
            pool.extend(mana(2, ManaType::Blue));
            s.with_mana_pool(P0, pool);
            let mut r = s.build();
            for moon in moons {
                let done = r.cast(moon).resolve();
                assert_eq!(reports(done.events(), moon), [Resolved]);
                assert_eq!(done.hand_drawn(P0), 1);
            }
            r.cast(bears).commit();
            r.cast(major).target_object(bears).commit();
            r.act(GameAction::PassPriority).unwrap();
            let copied = r.act(GameAction::PassPriority).unwrap();
            assert_eq!(reports(&copied.events, major), [Resolved]);
            let copy = r.state().stack.back().unwrap().id;
            assert_ne!(copy, bears);
            assert_eq!(r.state().stack.front().unwrap().id, bears);
            r.act(GameAction::PassPriority).unwrap();
            let result = r.act(GameAction::PassPriority).unwrap();
            let events = if moonlights == 2 {
                assert!(matches!(
                    result.waiting_for,
                    WaitingFor::ReplacementChoice {
                        candidate_count: 2,
                        ..
                    }
                ));
                assert_eq!(r.state().objects[&copy].zone, Zone::Stack);
                assert!(reports(&result.events, copy).is_empty());
                *r.state_mut() = checked_state(r.state());
                r.act(GameAction::ChooseReplacement { index })
                    .unwrap()
                    .events
            } else {
                result.events
            };
            assert_eq!(reports(&events, copy), [Resolved]);
            if moonlights > 0 {
                exit_then_report(&events, copy, Zone::Exile, Resolved);
                assert!(!events.iter().any(|event| matches!(event,
                    GameEvent::ZoneChanged { object_id, to: Zone::Battlefield | Zone::Graveyard, .. } if *object_id == copy)));
            } else {
                assert!(r.state().objects[&copy].is_token);
                assert_eq!(r.state().objects[&copy].zone, Zone::Battlefield);
            }
            assert_eq!(r.state().stack.back().unwrap().id, bears);
            r.act(GameAction::PassPriority).unwrap();
            let original = r.act(GameAction::PassPriority).unwrap();
            assert_eq!(r.state().objects[&bears].zone, Zone::Battlefield);
            assert_eq!(reports(&original.events, bears), [Resolved]);
        }
    }
}

#[test]
fn repeated_payment_parent_reports_after_reflexive_construction() {
    for (payments, mode) in [(0, 1), (1, 1), (1, 2)] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let frillback = s.add_real_card(P0, "Tranquil Frillback", Zone::Hand, db());
        let buried = s.add_real_card(P1, "Island", Zone::Graveyard, db());
        s.with_mana_pool(P0, mana(4, ManaType::Green));
        let mut r = s.build();
        r.cast(frillback).commit();
        r.act(GameAction::PassPriority).unwrap();
        r.act(GameAction::PassPriority).unwrap();
        let parent = r.state().stack.back().expect("payment trigger").id;
        r.act(GameAction::PassPriority).unwrap();
        let offer = r.act(GameAction::PassPriority).unwrap();
        assert!(matches!(
            offer.waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ));
        assert!(reports(&offer.events, parent).is_empty());
        if payments == 1 {
            let paid = r
                .act(GameAction::DecideOptionalEffect { accept: true })
                .unwrap();
            assert!(matches!(
                paid.waiting_for,
                WaitingFor::OptionalEffectChoice { .. }
            ));
            assert!(reports(&paid.events, parent).is_empty());
        }
        let declined = r
            .act(GameAction::DecideOptionalEffect { accept: false })
            .unwrap();
        if payments == 0 {
            assert_eq!(reports(&declined.events, parent), [Resolved]);
            assert!(r.state().stack.is_empty());
            continue;
        }
        assert!(matches!(
            declined.waiting_for,
            WaitingFor::AbilityModeChoice { .. }
        ));
        assert!(reports(&declined.events, parent).is_empty());
        assert_eq!(r.state().resolving_stack_entry.as_ref().unwrap().id, parent);
        let modes = r
            .act(GameAction::SelectModes {
                indices: vec![mode],
            })
            .unwrap();
        if mode == 2 {
            assert_eq!(reports(&modes.events, parent), [Resolved]);
            assert!(r.state().resolving_stack_entry.is_none());
            assert!(r.state().active_repeated_optional_payment_frame().is_none());
            let reflexive = r.state().stack.back().unwrap().id;
            assert_ne!(reflexive, parent);
            assert_eq!(r.state().players[0].life, 20);
            r.act(GameAction::PassPriority).unwrap();
            let done = r.act(GameAction::PassPriority).unwrap();
            assert_eq!(r.state().players[0].life, 24);
            assert_eq!(reports(&done.events, reflexive), [Resolved]);
            assert_eq!(r.state().objects[&buried].zone, Zone::Graveyard);
            continue;
        }
        assert!(matches!(
            modes.waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ));
        assert!(reports(&modes.events, parent).is_empty());
        let constructed = r
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .unwrap();
        assert_eq!(reports(&constructed.events, parent), [Resolved]);
        assert!(r.state().resolving_stack_entry.is_none());
        assert!(r.state().active_repeated_optional_payment_frame().is_none());
        let reflexive = r.state().stack.back().unwrap().id;
        assert_ne!(reflexive, parent);
        assert_eq!(r.state().objects[&buried].zone, Zone::Graveyard);
        r.act(GameAction::PassPriority).unwrap();
        let done = r.act(GameAction::PassPriority).unwrap();
        assert_eq!(r.state().objects[&buried].zone, Zone::Exile);
        assert_eq!(reports(&done.events, reflexive), [Resolved]);
    }
}

#[test]
fn f1_countered_spell_reports_after_its_exit() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    let counter = s.add_real_card(P1, "Counterspell", Zone::Hand, db());
    s.with_mana_pool(P0, mana(1, ManaType::Red));
    s.with_mana_pool(P1, mana(2, ManaType::Blue));
    let mut r = s.build();
    let mut cast = r.cast(bolt).target_player(P1).commit();
    cast.act(GameAction::PassPriority).unwrap();
    let mut response = cast.cast(counter).target_object(bolt).commit();
    response.act(GameAction::PassPriority).unwrap();
    let done = response.act(GameAction::PassPriority).unwrap();
    assert!(done.events.iter().any(|event| matches!(event,
        GameEvent::SpellCountered { object_id, countered_by, countered_by_controller: P1 }
            if *object_id == bolt && *countered_by == counter)));
    exit_then_report(&done.events, bolt, Zone::Graveyard, Countered);
    assert_eq!(reports(&done.events, counter), [Resolved]);
    assert_eq!(response.state().players[1].life, 20);
}

#[test]
fn cancel_resolution_free_cast_preserves_its_parent_report() {
    for (triggered_parent, independent_concession) in
        [(false, false), (true, false), (false, true), (true, true)]
    {
        let mut s = if independent_concession {
            GameScenario::new_n_player(3, 42)
        } else {
            GameScenario::new()
        };
        s.at_phase(Phase::PreCombatMain);
        s.add_real_card(P0, "Thalia, Guardian of Thraben", Zone::Battlefield, db());
        let fodder = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
        let altar = s.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db());
        let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
        let target = s.add_real_card(P1, "Serra Angel", Zone::Battlefield, db());
        let island = s.add_real_card(P0, "Island", Zone::Hand, db());
        let child = s.add_real_card(
            if triggered_parent { P1 } else { P0 },
            "Bitter Triumph",
            if triggered_parent {
                Zone::Graveyard
            } else {
                Zone::Hand
            },
            db(),
        );
        let parent_spell = s.add_real_card(
            P0,
            if triggered_parent {
                "Diluvian Primordial"
            } else {
                "Invoke Calamity"
            },
            Zone::Hand,
            db(),
        );
        s.with_mana_pool(
            P0,
            mana(
                if triggered_parent { 7 } else { 6 },
                if triggered_parent {
                    ManaType::Blue
                } else {
                    ManaType::Red
                },
            ),
        );
        let mut r = s.build();
        r.cast(parent_spell).commit();
        let mut parent = parent_spell;
        for _ in 0..16 {
            match &r.state().waiting_for {
                WaitingFor::Priority { .. } => {
                    if triggered_parent {
                        if let Some(entry) = r.state().stack.back().filter(|entry| {
                            entry.source_id == parent_spell && entry.id != parent_spell
                        }) {
                            parent = entry.id;
                        }
                    }
                    r.act(GameAction::PassPriority).unwrap();
                }
                WaitingFor::TriggerTargetSelection { .. } => {
                    r.act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(child)),
                    })
                    .unwrap();
                }
                WaitingFor::OptionalEffectChoice { .. } => {
                    r.act(GameAction::DecideOptionalEffect { accept: true })
                        .unwrap();
                }
                WaitingFor::CastOffer { .. } => break,
                wait => panic!("unexpected parent prompt: {wait:?}"),
            }
        }
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::CastOffer { .. }
        ));
        // Escaped Bitter Triumph would pause here, but escape cannot be
        // combined with either parent’s free casting alternative.
        crate::support::add_exile_tax(r.state_mut(), 1);
        r.act(GameAction::FreeCastWindowChoice {
            selection: Some(child),
        })
        .unwrap();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ));
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .unwrap();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::OptionalCostChoice { .. }
        ));
        r.act(GameAction::DecideOptionalCost { index: 0 }).unwrap();
        // CR 701.9b: the Island is the whole hand, so the discard is paid
        // without a selection prompt.
        assert!(
            matches!(r.state().waiting_for, WaitingFor::ManaPayment { .. }),
            "expected mana, got {:?}",
            r.state().waiting_for
        );
        assert_eq!(
            r.state().pending_cast.as_ref().unwrap().cost,
            ManaCost::generic(1)
        );
        r.act(GameAction::ActivateAbility {
            source_id: altar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the Altar");
        r.act(GameAction::SelectCards {
            cards: vec![fodder],
        })
        .expect("sacrifice the second Bear");
        r.act(GameAction::ChooseManaColor {
            choice: engine::types::game_state::ManaChoice::SingleColor(ManaType::Red),
            count: 1,
        })
        .expect("fund the tax");
        assert_eq!(r.state().objects[&fodder].zone, Zone::Graveyard);
        r.act(GameAction::PassPriority)
            .expect("pay Thalia and discard");
        crate::support::assert_exile_payment(r.state());
        assert_eq!(r.state().objects[&island].zone, Zone::Graveyard);
        assert_eq!(r.state().objects[&altar].zone, Zone::Battlefield);
        assert_eq!(r.state().objects[&bear].zone, Zone::Battlefield);
        let raw = serde_json::to_value(PersistedGameState::capture(r.state().clone())).unwrap();
        assert_eq!(raw["state"]["spell_cast_reversal"]["cost_mutations"], true);
        if independent_concession {
            let bystander = engine::types::player::PlayerId(2);
            let conceded = engine::game::engine::apply(
                r.state_mut(),
                bystander,
                GameAction::Concede {
                    player_id: bystander,
                },
            )
            .unwrap();
            assert!(!engine::game::players::is_alive(r.state(), bystander));
            assert!(matches!(conceded.waiting_for, WaitingFor::PayCost { .. }));
            assert!(reports(&conceded.events, parent).is_empty());
            crate::support::assert_exile_payment(r.state());
        }
        let mut replay = GameRunner::from_state(checked_state(r.state()));
        let canceled = r.act(GameAction::CancelCast).unwrap();
        assert_eq!(r.state().objects[&fodder].zone, Zone::Battlefield);
        assert_eq!(r.state().objects[&island].zone, Zone::Hand);
        assert_eq!(
            r.state().objects[&child].zone,
            if triggered_parent {
                Zone::Graveyard
            } else {
                Zone::Hand
            }
        );
        assert!(reports(&canceled.events, parent).is_empty());
        assert!(reports(&canceled.events, child).is_empty());
        assert!(matches!(canceled.waiting_for, WaitingFor::CastOffer { .. }));
        let replayed = replay.act(GameAction::CancelCast).unwrap();
        assert_eq!(replayed.events, canceled.events);
        assert_eq!(replayed.waiting_for, canceled.waiting_for);
        assert_eq!(replay.state(), r.state());
        let done = r
            .act(GameAction::FreeCastWindowChoice { selection: None })
            .unwrap();
        assert_eq!(reports(&done.events, parent), [Resolved]);
        assert_eq!(r.state().objects[&target].zone, Zone::Battlefield);
        if !triggered_parent {
            assert_eq!(r.state().objects[&parent_spell].zone, Zone::Exile);
        }
    }
}

#[test]
fn partial_and_zero_target_resolutions_remain_successful() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let first = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let second = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let forked = s.add_real_card(P0, "Forked Bolt", Zone::Hand, db());
    let bounce = s.add_real_card(P1, "Unsummon", Zone::Hand, db());
    s.with_mana_pool(P0, mana(1, ManaType::Red));
    s.with_mana_pool(P1, mana(1, ManaType::Blue));
    let mut r = s.build();
    let mut cast = r
        .cast(forked)
        .target_objects(&[first, second])
        .distribute_among(&[
            (TargetRef::Object(first), 1),
            (TargetRef::Object(second), 1),
        ])
        .commit();
    respond(&mut cast, bounce, first);
    let done = cast.resolve();
    assert_eq!(done.zone_of(first), Zone::Hand);
    assert_eq!(
        done.state().objects[&second].damage_marked(Reader::Outside),
        1
    );
    exit_then_report(done.events(), forked, Zone::Graveyard, Resolved);
    for choose_target in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let bear = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
        let lost = s.add_real_card(P0, "Lost in the Spirit World", Zone::Hand, db());
        s.with_mana_pool(P0, mana(3, ManaType::Blue));
        let mut r = s.build();
        let done = if choose_target {
            r.cast(lost).target_object(bear).resolve()
        } else {
            r.cast(lost).resolve()
        };
        assert_eq!(
            done.zone_of(bear),
            if choose_target {
                Zone::Hand
            } else {
                Zone::Battlefield
            }
        );
        assert!(done
            .state()
            .objects
            .values()
            .any(|object| object.name == "Spirit" && object.zone == Zone::Battlefield));
        exit_then_report(done.events(), lost, Zone::Graveyard, Resolved);
    }
}

#[test]
fn activated_target_failure_and_flashback_departure_keep_their_own_identity() {
    for remove_target in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let sorcerer = s.add_real_card(P0, "Prodigal Sorcerer", Zone::Battlefield, db());
        let bear = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
        let bounce = s.add_real_card(P1, "Unsummon", Zone::Hand, db());
        s.with_mana_pool(P1, mana(1, ManaType::Blue));
        let mut r = s.build();
        r.act(GameAction::ActivateAbility {
            source_id: sorcerer,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ));
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear)),
        })
        .unwrap();
        let entry = r.state().stack.back().unwrap().id;
        assert_ne!(entry, sorcerer);
        if remove_target {
            r.act(GameAction::PassPriority).unwrap();
            r.cast(bounce).target_object(bear).commit();
            r.act(GameAction::PassPriority).unwrap();
            let bounced = r.act(GameAction::PassPriority).unwrap();
            assert_eq!(reports(&bounced.events, bounce), [Resolved]);
            assert!(reports(&bounced.events, entry).is_empty());
            assert_eq!(r.state().stack.back().unwrap().id, entry);
        }
        let mut events = Vec::new();
        for _ in 0..2 {
            events.extend(r.act(GameAction::PassPriority).unwrap().events);
        }
        assert_eq!(
            reports(&events, entry),
            [if remove_target {
                AllTargetsIllegal
            } else {
                Resolved
            }]
        );
        assert!(reports(&events, sorcerer).is_empty());
        if remove_target {
            assert_eq!(r.state().objects[&bear].zone, Zone::Hand);
        } else {
            assert_eq!(r.state().objects[&bear].damage_marked(Reader::Outside), 1);
        }
    }
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let firebolt = s.add_real_card(P0, "Firebolt", Zone::Graveyard, db());
    let bear = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let bounce = s.add_real_card(P1, "Unsummon", Zone::Hand, db());
    s.with_mana_pool(P0, mana(5, ManaType::Red));
    s.with_mana_pool(P1, mana(1, ManaType::Blue));
    let mut r = s.build();
    let mut cast = r
        .cast(firebolt)
        .casting_variant(CastingVariant::Flashback)
        .target_object(bear)
        .commit();
    respond(&mut cast, bounce, bear);
    let done = cast.resolve();
    exit_then_report(done.events(), firebolt, Zone::Exile, AllTargetsIllegal);
}

#[test]
fn mutate_blink_and_bestow_bounce_use_their_creature_fallbacks() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let host = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let spell = s.add_real_card(P0, "Gemrazer", Zone::Hand, db());
    let blink = s.add_real_card(P0, "Ephemerate", Zone::Hand, db());
    let mut pool = mana(3, ManaType::Green);
    pool.extend(mana(1, ManaType::White));
    s.with_mana_pool(P0, pool);
    let mut r = s.build();
    let mut cast = r
        .cast(spell)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .casting_variant(CastingVariant::Mutate)
        .target_object(host)
        .commit();
    let original = cast.state().objects[&host].incarnation;
    cast.cast(blink).target_object(host).commit();
    let done = cast.resolve();
    assert_ne!(done.state().objects[&host].incarnation, original);
    assert_eq!(done.zone_of(host), Zone::Battlefield);
    assert_eq!(done.zone_of(spell), Zone::Battlefield);
    assert!(done.state().objects[&host].merged_components.is_empty());
    assert!(!done
        .events()
        .iter()
        .any(|event| matches!(event, GameEvent::Mutated { .. })));
    assert_eq!(reports(done.events(), spell), [Resolved]);
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let host = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let herald = s.add_real_card(P0, "Herald of Torment", Zone::Hand, db());
    let bounce = s.add_real_card(P1, "Unsummon", Zone::Hand, db());
    s.with_mana_pool(P0, mana(5, ManaType::Black));
    s.with_mana_pool(P1, mana(1, ManaType::Blue));
    let mut r = s.build();
    let mut cast = r
        .cast(herald)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .casting_variant(CastingVariant::Bestow)
        .target_object(host)
        .commit();
    respond(&mut cast, bounce, host);
    let done = cast.resolve();
    let permanent = &done.state().objects[&herald];
    assert_eq!(permanent.zone, Zone::Battlefield);
    assert!(permanent
        .card_types
        .core_types
        .contains(&engine::types::card_type::CoreType::Creature));
    assert!(!permanent
        .card_types
        .subtypes
        .iter()
        .any(|subtype| subtype == "Aura"));
    assert!(permanent.attached_to.is_none() && permanent.bestow_form.is_none());
    assert_eq!(reports(done.events(), herald), [Resolved]);
}

#[test]
fn destroyed_and_damage_marked_replacement_sources_are_consulted_at_the_final_move() {
    for destroy_source in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let source = s.add_real_card(
            P1,
            if destroy_source {
                "Rest in Peace"
            } else {
                "Dryad Militant"
            },
            Zone::Battlefield,
            db(),
        );
        let spell = s.add_real_card(
            P0,
            if destroy_source {
                "Disenchant"
            } else {
                "Lightning Bolt"
            },
            Zone::Hand,
            db(),
        );
        s.with_mana_pool(
            P0,
            mana(
                2,
                if destroy_source {
                    ManaType::White
                } else {
                    ManaType::Red
                },
            ),
        );
        let mut r = s.build();
        let done = r.cast(spell).target_object(source).resolve();
        exit_then_report(
            done.events(),
            spell,
            if destroy_source {
                Zone::Graveyard
            } else {
                Zone::Exile
            },
            Resolved,
        );
        let source_exit = done.events().iter().position(|event| matches!(event,
            GameEvent::ZoneChanged { object_id, from: Some(Zone::Battlefield), .. } if *object_id == source)).unwrap();
        let spell_exit = done.events().iter().position(|event| matches!(event,
            GameEvent::ZoneChanged { object_id, from: Some(Zone::Stack), .. } if *object_id == spell)).unwrap();
        assert_eq!(source_exit < spell_exit, destroy_source);
        assert_eq!(
            done.zone_of(source),
            if destroy_source {
                Zone::Exile
            } else {
                Zone::Graveyard
            }
        );
    }
}

#[test]
fn public_resolve_all_holds_an_instruction_debt_above_the_lower_entry() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let lower = s.add_real_card(P0, "Reach Through Mists", Zone::Hand, db());
    let looter = s.add_real_card(P0, "Merfolk Looter", Zone::Battlefield, db());
    let crawler = s.add_real_card(P0, "Psychosis Crawler", Zone::Battlefield, db());
    let discard = s.add_real_card(P0, "Plains", Zone::Hand, db());
    s.add_real_card(P0, "Forest", Zone::Hand, db());
    let drawn = s.add_real_card(P0, "Island", Zone::Library, db());
    let lower_draw = s.add_real_card(P0, "Forest", Zone::Library, db());
    s.with_mana_pool(P0, mana(1, ManaType::Blue));
    let mut r = s.build();
    r.cast(lower).commit();
    r.act(GameAction::ActivateAbility {
        source_id: looter,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    let entry = r.state().stack.back().unwrap().id;
    r.act(GameAction::BeginResolveAll {
        max_resolutions: 7,
        scope: ResolveAllScope::Shared,
    })
    .unwrap();
    let WaitingFor::ResolveAllConsent {
        epoch,
        representative,
        ..
    } = r.state().waiting_for
    else {
        panic!("public consent required");
    };
    assert_eq!(representative, P1);
    let offered = r
        .act(GameAction::RespondResolveAllConsent {
            epoch,
            decision: ResolveAllConsentDecision::Grant,
        })
        .unwrap();
    assert!(matches!(
        offered.waiting_for,
        WaitingFor::DiscardChoice { .. }
    ));
    assert_eq!(r.state().objects[&drawn].zone, Zone::Hand);
    assert_eq!(r.state().objects[&lower_draw].zone, Zone::Library);
    assert!(reports(&offered.events, entry).is_empty());
    assert!(reports(&offered.events, lower).is_empty());
    assert!(
        serde_json::to_value(PersistedGameState::capture(r.state().clone())).unwrap()["state"]
            ["resolving_stack_outcome"]
            .to_string()
            .contains("Instructions")
    );
    let mut replay = GameRunner::from_state(checked_state(r.state()));
    let done = r
        .act(GameAction::SelectCards {
            cards: vec![discard],
        })
        .unwrap();
    let replayed = replay
        .act(GameAction::SelectCards {
            cards: vec![discard],
        })
        .unwrap();
    assert_eq!(done.events, replayed.events);
    assert_eq!(r.state(), replay.state());
    assert_eq!(reports(&done.events, entry), [Resolved]);
    assert!(reports(&done.events, lower).is_empty());
    assert_eq!(r.state().objects[&lower_draw].zone, Zone::Library);
    assert_eq!(r.state().stack.front().unwrap().id, lower);
    let trigger = r.state().stack.back().unwrap();
    assert_eq!(trigger.source_id, crawler);
    assert_ne!(trigger.id, entry);
    r.act(GameAction::PassPriority).unwrap();
    r.act(GameAction::PassPriority).unwrap();
    assert_eq!(r.state().players[1].life, 19);
    assert_eq!(r.state().objects[&lower_draw].zone, Zone::Library);
    r.act(GameAction::PassPriority).unwrap();
    let lower_done = r.act(GameAction::PassPriority).unwrap();
    assert_eq!(reports(&lower_done.events, lower), [Resolved]);
    assert_eq!(r.state().objects[&lower_draw].zone, Zone::Hand);
}

#[test]
fn resolution_free_cast_rider_reports_the_child_only_after_replaced_delivery() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let lower = s.add_real_card(P0, "Reach Through Mists", Zone::Hand, db());
    let parent = s.add_real_card(P0, "Invoke Calamity", Zone::Hand, db());
    let child = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    let target = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    s.add_real_card(P0, "Rest in Peace", Zone::Battlefield, db());
    s.add_real_card(P1, "Rest in Peace", Zone::Battlefield, db());
    s.with_library_top(P0, &["Island", "Forest"]);
    let mut pool = mana(6, ManaType::Red);
    pool.extend(mana(1, ManaType::Blue));
    s.with_mana_pool(P0, pool);
    let mut r = s.build();
    r.cast(lower).commit();
    r.cast(parent).commit();
    r.act(GameAction::PassPriority).unwrap();
    let offer = r.act(GameAction::PassPriority).unwrap();
    assert!(matches!(offer.waiting_for, WaitingFor::CastOffer { .. }));
    assert!(reports(&offer.events, parent).is_empty());
    r.act(GameAction::FreeCastWindowChoice {
        selection: Some(child),
    })
    .unwrap();
    let mut events = r
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .unwrap()
        .events;
    if matches!(r.state().waiting_for, WaitingFor::CastOffer { .. }) {
        events.extend(
            r.act(GameAction::FreeCastWindowChoice { selection: None })
                .unwrap()
                .events,
        );
    }
    assert_eq!(reports(&events, parent), [Resolved]);
    assert_eq!(r.state().objects[&parent].zone, Zone::Exile);
    assert!(reports(&events, child).is_empty());
    r.act(GameAction::PassPriority).unwrap();
    let parked = r.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        parked.waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    assert_eq!(r.state().objects[&target].damage_marked(Reader::Outside), 3);
    assert!(reports(&parked.events, child).is_empty());
    assert!(reports(&parked.events, lower).is_empty());
    let mut replay = GameRunner::from_state(checked_state(r.state()));
    assert_eq!(
        r.state(),
        replay.state(),
        "checked restore preserves the parked cast's authority"
    );
    let delivered = r.act(GameAction::ChooseReplacement { index: 0 }).unwrap();
    let replayed = replay
        .act(GameAction::ChooseReplacement { index: 0 })
        .unwrap();
    assert_eq!(delivered.events, replayed.events);
    assert_eq!(r.state(), replay.state());
    exit_then_report(&delivered.events, child, Zone::Exile, Resolved);
    assert!(reports(&delivered.events, parent).is_empty());
    assert!(reports(&delivered.events, lower).is_empty());
    assert_eq!(r.state().stack.front().unwrap().id, lower);
}

#[test]
fn copied_aura_attaches_to_the_copy_controllers_sole_legal_host() {
    use engine::game::game_object::AttachTarget;
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let original_host = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let copy_host = s.add_real_card(P1, "Serra Angel", Zone::Battlefield, db());
    let aura = s.add_spell_to_hand(P0, "Spirit Loop", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"],
            "Enchant creature you control\nWhenever enchanted creature deals damage, you gain that much life.\nWhen this Aura is put into a graveyard from the battlefield, return it to its owner's hand.")
        .with_mana_cost(ManaCost::Cost { shards: vec![ManaCostShard::White], generic: 1 }).id();
    let copy = s.add_real_card(P1, "Copy Enchantment", Zone::Hand, db());
    s.with_mana_pool(P0, mana(2, ManaType::White));
    s.with_mana_pool(P1, mana(3, ManaType::Blue));
    let mut r = s.build();
    let setup = r.cast(aura).target_object(original_host).resolve();
    assert_eq!(
        setup.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(original_host))
    );
    assert_eq!(reports(setup.events(), aura), [Resolved]);
    // Setup the other player's main phase; all spell/entry choices remain public.
    r.state_mut().active_player = P1;
    r.state_mut().priority_player = P1;
    r.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    r.cast(copy).commit();
    r.act(GameAction::PassPriority).unwrap();
    let offer = r.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        offer.waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    assert!(reports(&offer.events, copy).is_empty());
    let source = r.act(GameAction::ChooseReplacement { index: 0 }).unwrap();
    assert!(
        matches!(source.waiting_for, WaitingFor::CopyTargetChoice { ref valid_targets, .. } if valid_targets.contains(&aura))
    );
    assert!(reports(&source.events, copy).is_empty());
    let done = r
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(aura)),
        })
        .unwrap();
    assert_eq!(r.state().objects[&copy].zone, Zone::Battlefield);
    assert_eq!(
        r.state().objects[&copy].attached_to,
        Some(AttachTarget::Object(copy_host))
    );
    assert_eq!(
        r.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(original_host))
    );
    assert_eq!(reports(&done.events, copy), [Resolved]);
}

#[test]
fn public_resolve_all_cannot_count_or_publish_a_parked_terminal_delivery() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let lower = s.add_real_card(P0, "Reach Through Mists", Zone::Hand, db());
    let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    let target = s.add_real_card(P1, "Serra Angel", Zone::Battlefield, db());
    s.add_real_card(P0, "Rest in Peace", Zone::Battlefield, db());
    s.add_real_card(P1, "Rest in Peace", Zone::Battlefield, db());
    s.with_library_top(P0, &["Island", "Forest"]);
    let mut pool = mana(1, ManaType::Blue);
    pool.extend(mana(1, ManaType::Red));
    s.with_mana_pool(P0, pool);
    let mut r = s.build();
    r.cast(lower).commit();
    r.cast(bolt).target_object(target).commit();
    r.act(GameAction::BeginResolveAll {
        max_resolutions: 2,
        scope: ResolveAllScope::Shared,
    })
    .unwrap();
    let WaitingFor::ResolveAllConsent { epoch, .. } = r.state().waiting_for else {
        panic!("public consent required");
    };
    let offered = r
        .act(GameAction::RespondResolveAllConsent {
            epoch,
            decision: ResolveAllConsentDecision::Grant,
        })
        .unwrap();
    assert!(matches!(
        offered.waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    assert_eq!(r.state().objects[&target].damage_marked(Reader::Outside), 3);
    assert_eq!(r.state().objects[&bolt].zone, Zone::Stack);
    assert_eq!(r.state().stack.back().unwrap().id, lower);
    assert!(
        reports(&offered.events, bolt).is_empty() && reports(&offered.events, lower).is_empty()
    );
    assert!(
        serde_json::to_value(PersistedGameState::capture(r.state().clone())).unwrap()["state"]
            ["resolving_stack_outcome"]
            .to_string()
            .contains("SpellDelivery")
    );
    let done = r.act(GameAction::ChooseReplacement { index: 1 }).unwrap();
    exit_then_report(&done.events, bolt, Zone::Exile, Resolved);
    assert!(reports(&done.events, lower).is_empty());
    assert_eq!(r.state().stack.back().unwrap().id, lower);
}

#[test]
fn f1_countered_spell_reports_after_replacement_and_restore() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    for _ in 0..2 {
        s.add_real_card(P1, "Rest in Peace", Zone::Battlefield, db());
    }
    let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    let counter = s.add_real_card(P1, "Counterspell", Zone::Hand, db());
    s.with_mana_pool(P0, mana(1, ManaType::Red));
    s.with_mana_pool(P1, mana(2, ManaType::Blue));
    let mut r = s.build();
    let mut cast = r.cast(bolt).target_player(P1).commit();
    cast.act(GameAction::PassPriority).unwrap();
    let mut response = cast.cast(counter).target_object(bolt).commit();
    response.act(GameAction::PassPriority).unwrap();
    let parked = response.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        parked.waiting_for,
        WaitingFor::ReplacementChoice {
            player: P0,
            candidate_count: 2,
            ..
        }
    ));
    assert!(parked.events.iter().any(|event| matches!(event,
        GameEvent::SpellCountered { object_id, countered_by, .. }
            if *object_id == bolt && *countered_by == counter)));
    assert!(reports(&parked.events, bolt).is_empty());
    assert!(reports(&parked.events, counter).is_empty());
    assert_eq!(response.state().objects[&bolt].zone, Zone::Stack);
    let before = checked_state(response.state());
    let finish = |cast: &mut CastCommit<'_>| {
        let victim = cast
            .act(GameAction::ChooseReplacement { index: 0 })
            .unwrap();
        exit_then_report(&victim.events, bolt, Zone::Exile, Countered);
        assert!(reports(&victim.events, counter).is_empty());
        assert!(matches!(
            victim.waiting_for,
            WaitingFor::ReplacementChoice {
                player: P1,
                candidate_count: 2,
                ..
            }
        ));
        assert_eq!(cast.state().objects[&counter].zone, Zone::Stack);
        let parent = cast
            .act(GameAction::ChooseReplacement { index: 0 })
            .unwrap();
        exit_then_report(&parent.events, counter, Zone::Exile, Resolved);
        assert!(reports(&parent.events, bolt).is_empty());
        (victim.events, parent.events)
    };
    let live = finish(&mut response);
    let completed = response.state().clone();
    *response.state_mut() = before;
    assert_eq!(finish(&mut response), live);
    assert_eq!(response.state(), &completed);
}

#[test]
fn f1_countered_activation_reports_after_removal() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let looter = s.add_real_card(P0, "Merfolk Looter", Zone::Battlefield, db());
    let drawn = s.add_real_card(P0, "Island", Zone::Library, db());
    let stifle = s
        .add_spell_to_hand_from_oracle(
            P1,
            "Stifle",
            true,
            "Counter target activated or triggered ability. (Mana abilities can't be targeted.)",
        )
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        })
        .id();
    s.with_mana_pool(P1, mana(1, ManaType::Blue));
    let mut r = s.build();
    r.act(GameAction::ActivateAbility {
        source_id: looter,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    let activation = r.state().stack.back().unwrap().id;
    assert_ne!(activation, looter);
    r.act(GameAction::PassPriority).unwrap();
    let mut response = r.cast(stifle).target_object(activation).commit();
    response.act(GameAction::PassPriority).unwrap();
    let done = response.act(GameAction::PassPriority).unwrap();
    assert!(done.events.iter().any(|event| matches!(event,
        GameEvent::SpellCountered { object_id, countered_by, .. }
            if *object_id == activation && *countered_by == stifle)));
    assert!(!response
        .state()
        .stack
        .iter()
        .any(|entry| entry.id == activation));
    assert_eq!(response.state().objects[&looter].zone, Zone::Battlefield);
    assert!(response.state().objects[&looter].tapped);
    assert_eq!(response.state().objects[&drawn].zone, Zone::Library);
    assert_eq!(reports(&done.events, stifle), [Resolved]);
    assert!(reports(&done.events, looter).is_empty());
    assert_eq!(reports(&done.events, activation), [Countered]);
}
fn pass_to_caster(r: &mut GameRunner, seat: engine::types::player::PlayerId) {
    for _ in 0..r.state().players.len() {
        if matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == seat) {
            return;
        }
        r.act(GameAction::PassPriority).unwrap();
    }
    panic!(
        "priority did not reach {seat:?}: {:?}",
        r.state().waiting_for
    );
}

fn countered_by(events: &[GameEvent], source: ObjectId) -> Vec<ObjectId> {
    let mut ids: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            GameEvent::SpellCountered {
                object_id,
                countered_by,
                ..
            } if *countered_by == source => Some(*object_id),
            _ => None,
        })
        .collect();
    ids.sort();
    ids
}

fn assert_counter_population_rejects_crossed_state(state: &GameState) {
    let saved = serde_json::to_value(PersistedGameState::capture(state.clone())).unwrap();
    assert!(restore(saved.clone()).is_ok());
    for field in [
        "group_id",
        "victim",
        "duplicate",
        "announcement",
        "unrelated",
    ] {
        let mut corrupt = saved.clone();
        let batch = corrupt["state"]["resolution_frames"]["frames"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .map(|frame| &mut frame["data"])
            .find(|data| data["completion"].get("CounterDelivery").is_some())
            .expect("the live batch owns the whole canceled population");
        let counter = &mut batch["completion"]["CounterDelivery"];
        assert_eq!(counter["victims"].as_array().unwrap().len(), 2);
        let current = counter["victims"][0]["spell"]["identity"].clone();
        assert!(current["object_id"].is_number() && current["incarnation"].is_number());
        match field {
            "group_id" => {
                counter["group_id"] = serde_json::json!(counter["group_id"].as_u64().unwrap() + 1)
            }
            "victim" => {
                counter["victims"][0]["spell"]["identity"]["incarnation"] =
                    serde_json::json!(current["incarnation"].as_u64().unwrap() + 1)
            }
            "duplicate" => counter["victims"][1]["spell"]["identity"] = current,
            "unrelated" => {
                let source = counter["population"]["source_id"].clone();
                let canceled = counter["population"]["countered"].as_array_mut().unwrap();
                let mut extra = canceled[0].clone();
                extra[0] = source;
                canceled.push(extra);
            }
            "announcement" => {
                let announced = batch["logical_zone_change_group"]["announced_members"]
                    .as_array_mut()
                    .unwrap();
                assert_eq!(announced.len(), 2);
                let pin = announced.iter_mut().find(|pin| **pin == current).unwrap();
                pin["incarnation"] =
                    serde_json::json!(current["incarnation"].as_u64().unwrap() + 1);
            }
            _ => unreachable!(),
        }
        assert!(
            restore(corrupt).is_err(),
            "accepted inconsistent counter {field}"
        );
    }
}

/// CR 701.6a + CR 800.4a: a later departure cannot erase either cancellation;
/// its already resolving spell finishes (CR 608.2m), but a departed player cannot draw.
#[test]
fn swift_silence_retains_its_countered_population_across_choices_and_departure() {
    let p2 = PlayerId(2);
    for departing in [None, Some(P1), Some(P0), Some(p2)] {
        let mut s = GameScenario::new_n_player(3, 42);
        s.at_phase(Phase::PreCombatMain);
        for _ in 0..2 {
            s.add_real_card(
                if departing == Some(p2) { P0 } else { p2 },
                "Rest in Peace",
                Zone::Battlefield,
                db(),
            );
            s.add_real_card(p2, "Island", Zone::Library, db());
        }
        let first = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
        let second = s.add_real_card(P1, "Lightning Bolt", Zone::Hand, db());
        let protected = s
            .add_spell_to_hand_from_oracle(
                p2,
                "Last Word",
                true,
                "This spell can't be countered.\nCounter target spell.",
            )
            .with_mana_cost(ManaCost::Cost {
                generic: 2,
                shards: vec![ManaCostShard::Blue; 2],
            })
            .id();
        let silence = s
            .add_spell_to_hand_from_oracle(
                p2,
                "Swift Silence",
                true,
                "Counter all other spells. Draw a card for each spell countered this way.",
            )
            .with_mana_cost(ManaCost::Cost {
                generic: 2,
                shards: vec![
                    ManaCostShard::White,
                    ManaCostShard::Blue,
                    ManaCostShard::Blue,
                ],
            })
            .id();
        s.with_mana_pool(P0, mana(1, ManaType::Red));
        s.with_mana_pool(P1, mana(1, ManaType::Red));
        let mut pool = mana(8, ManaType::Blue);
        pool.extend(mana(1, ManaType::White));
        s.with_mana_pool(p2, pool);
        let mut r = s.build();
        r.cast(first).target_player(p2).commit();
        pass_to_caster(&mut r, P1);
        r.cast(second).target_player(p2).commit();
        pass_to_caster(&mut r, p2);
        r.cast(protected).target_object(first).commit();
        pass_to_caster(&mut r, p2);
        r.cast(silence).commit();
        assert_eq!(
            r.state().stack.iter().map(|e| e.id).collect::<Vec<_>>(),
            [first, second, protected, silence]
        );
        let mut prefix = Vec::new();
        while matches!(r.state().waiting_for, WaitingFor::Priority { .. })
            && r.state().stack.iter().any(|e| e.id == silence)
        {
            prefix.extend(r.act(GameAction::PassPriority).unwrap().events);
        }
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ReplacementChoice {
                player: P0,
                candidate_count: 2,
                ..
            }
        ));
        assert_eq!(countered_by(&prefix, silence), [first, second]);
        assert!(r.state().stack.iter().any(|entry| entry.id == protected));
        for victim in [first, second] {
            assert!(!r.state().stack.iter().any(|entry| entry.id == victim));
            assert!(reports(&prefix, victim).is_empty());
            assert_eq!(r.state().objects[&victim].zone, Zone::Stack);
        }
        let saved = checked_state(r.state());
        if departing.is_none() {
            assert_counter_population_rejects_crossed_state(r.state());
        }
        let finish = |r: &mut GameRunner| {
            let mut events = Vec::new();
            if let Some(seat) = departing {
                let result = engine::game::engine::apply(
                    r.state_mut(),
                    seat,
                    GameAction::Concede { player_id: seat },
                )
                .unwrap();
                events.extend(result.events);
                assert!(!engine::game::players::is_alive(r.state(), seat));
                assert!(r.state().game_end.is_none());
                if seat == P1 {
                    assert!(!r.state().stack.iter().any(|e| e.id == second));
                    assert!(matches!(
                        r.state().waiting_for,
                        WaitingFor::ReplacementChoice { player: P0, .. }
                    ));
                }
            }
            for _ in 0..3 {
                if !matches!(
                    r.state().waiting_for,
                    WaitingFor::ReplacementChoice {
                        candidate_count: 2,
                        ..
                    }
                ) {
                    break;
                }
                events.extend(
                    r.act(GameAction::ChooseReplacement { index: 0 })
                        .unwrap()
                        .events,
                );
            }
            assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
            assert_eq!(
                r.state().stack.iter().any(|e| e.id == protected),
                departing != Some(p2)
            );
            events
        };
        let live = finish(&mut r);
        let end = r.state().clone();
        *r.state_mut() = saved;
        let resumed = finish(&mut r);
        assert_eq!(resumed, live);
        assert_eq!(r.state(), &end);
        prefix.extend(resumed);
        assert_eq!(countered_by(&prefix, silence), [first, second]);
        for (seat, victim) in [(P0, first), (P1, second)] {
            if departing == Some(seat) {
                assert_eq!(reports(&prefix, victim), [Countered]);
                let exits: Vec<_> = prefix
                    .iter()
                    .filter_map(|event| match event {
                        GameEvent::ZoneChanged {
                            object_id,
                            from: Some(Zone::Stack),
                            record,
                            ..
                        } if *object_id == victim => Some(record.departure),
                        _ => None,
                    })
                    .collect();
                assert_eq!(exits, [engine::types::game_state::ZoneDeparture::LeftGame]);
            } else {
                exit_then_report(&prefix, victim, Zone::Exile, Countered);
            }
        }
        assert!(reports(&prefix, protected).is_empty());
        let draws: Vec<_> = prefix
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                matches!(e, GameEvent::CardDrawn {player_id,..} if *player_id == p2).then_some(i)
            })
            .collect();
        if departing == Some(p2) {
            assert!(draws.is_empty());
            let exits: Vec<_> = prefix
                .iter()
                .filter_map(|event| match event {
                    GameEvent::ZoneChanged {
                        object_id,
                        from: Some(Zone::Stack),
                        record,
                        ..
                    } if *object_id == silence => Some(record.departure),
                    _ => None,
                })
                .collect();
            assert_eq!(exits, [engine::types::game_state::ZoneDeparture::LeftGame]);
            assert_eq!(reports(&prefix, silence), [Resolved]);
            let published = prefix.iter().position(|event| matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == silence)).unwrap();
            for victim in [first, second] {
                assert_eq!(
                    reports(&prefix[..published], victim),
                    [Countered],
                    "the resolving spell finishes its remaining possible work"
                );
            }
        } else {
            assert_eq!(draws.len(), 2);
            assert!(reports(&prefix[..=*draws.last().unwrap()], silence).is_empty());
            exit_then_report(&prefix, silence, Zone::Exile, Resolved);
        }
    }
}

#[test]
fn mindbreak_trap_exiles_a_spell_without_countering_it() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    let trap = s.add_spell_to_hand_from_oracle(P1, "Mindbreak Trap", true,
        "If an opponent cast three or more spells this turn, you may pay {0} rather than pay this spell's mana cost.\nExile any number of target spells.")
        .with_mana_cost(ManaCost::Cost {generic:2, shards:vec![ManaCostShard::Blue;2]}).id();
    s.with_mana_pool(P0, mana(1, ManaType::Red));
    s.with_mana_pool(P1, mana(4, ManaType::Blue));
    let mut r = s.build();
    r.cast(bolt).target_player(P1).commit();
    pass_to_caster(&mut r, P1);
    let done = r.cast(trap).target_object(bolt).resolve();
    assert_eq!(done.zone_of(bolt), Zone::Exile);
    assert!(done.events().iter().any(|e| matches!(e,GameEvent::ZoneChanged{object_id,from:Some(Zone::Stack),to:Zone::Exile,..} if *object_id == bolt)));
    assert!(!done
        .events()
        .iter()
        .any(|e| matches!(e, GameEvent::SpellCountered{object_id,..} if *object_id == bolt)));
    assert!(reports(done.events(), bolt).is_empty());
    assert_eq!(reports(done.events(), trap), [Resolved]);
}

fn damage_control_crew(s: &mut GameScenario) -> ObjectId {
    s.add_creature_to_hand_from_oracle(
        P0, "Damage Control Crew", 3, 3,
        "When this creature enters, choose one —\n• Repair — Return target card with mana value 4 or greater from your graveyard to your hand.\n• Impound — Exile target artifact or enchantment.",
    )
    .with_subtypes(vec!["Human", "Citizen"])
    .with_mana_cost(ManaCost::Cost { shards: vec![ManaCostShard::Green], generic: 3 })
    .id()
}

fn strict_proctor(s: &mut GameScenario) {
    s.add_creature_from_oracle(
        P1, "Strict Proctor", 1, 3,
        "Flying\nWhenever a permanent entering causes a triggered ability to trigger, counter that ability unless its controller pays {2}.",
    );
}

#[test]
fn damage_control_crew_without_legal_modes_reports_placement_removal() {
    use engine::game::engine_resolve_batch::{
        resolve_all_fast_forward, ResolveAllCallbackDecision,
    };
    for observed in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        if observed {
            strict_proctor(&mut s);
        }
        let crew = damage_control_crew(&mut s);
        s.with_mana_pool(P0, mana(4, ManaType::Green));
        let mut r = s.build();
        let mut events = r.cast(crew).commit().events().to_vec();
        let settled = resolve_all_fast_forward(r.state_mut(), P0, 0, |_, _| {
            ResolveAllCallbackDecision::Action(GameAction::PassPriority)
        })
        .unwrap();
        events.extend(settled.events);
        if !observed {
            assert_eq!(settled.items_resolved, 1);
        }
        if observed {
            // Strict Proctor's own trigger still resolves: respond to its real
            // payment prompt even though the observed Crew trigger never pushed.
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::UnlessPayment { player: P0, .. }
            ));
            events.extend(
                r.act(GameAction::PayUnlessCost { pay: false })
                    .unwrap()
                    .events,
            );
        }
        assert_eq!(r.state().objects[&crew].zone, Zone::Battlefield);
        assert_eq!(reports(&events, crew), [Resolved]);
        assert!(
            r.state().stack.is_empty() && r.state().pending_trigger.is_none(),
            "{:?}",
            r.state().waiting_for
        );
        events.extend(r.act(GameAction::PassPriority).unwrap().events);
        let removals: Vec<_> = events
            .iter()
            .enumerate()
            .filter_map(|(idx, event)| match event {
                GameEvent::StackResolved {
                    object_id,
                    outcome: NoLegalTarget,
                } => Some((idx, *object_id)),
                _ => None,
            })
            .collect();
        let [(removal_index, removed)] = removals.as_slice() else {
            panic!("expected one targetless placement removal, got {removals:?}");
        };
        assert_ne!(*removed, crew);
        assert_eq!(reports(&events, *removed), [NoLegalTarget]);
        assert!(!events.iter().any(
            |event| matches!(event, GameEvent::StackPushed {object_id} if object_id == removed)
        ));
        let occurrences: Vec<_> = events
            .iter()
            .enumerate()
            .filter_map(|(index, event)| match event {
                GameEvent::AbilityTriggered { source_id, stack_entry, causes, .. } if *source_id == crew => {
                    assert_eq!(*stack_entry, None);
                    assert!(causes.iter().any(|cause| matches!(
                        cause,
                        GameEvent::ZoneChanged { object_id, from: Some(Zone::Stack), to: Zone::Battlefield, .. }
                            if *object_id == crew
                    )));
                    Some(index)
                }
                _ => None,
            })
            .collect();
        if observed {
            assert_eq!(occurrences.len(), 1);
            assert!(occurrences[0] < *removal_index);
        } else {
            assert!(occurrences.is_empty());
        }
    }
}

#[test]
fn damage_control_crew_with_a_legal_mode_can_impound_ornithopter() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let crew = damage_control_crew(&mut s);
    let artifact = s.add_real_card(P1, "Ornithopter", Zone::Battlefield, db());
    s.with_mana_pool(P0, mana(4, ManaType::Green));
    let mut r = s.build();
    let mut events = r.cast(crew).commit().events().to_vec();
    for _ in 0..2 {
        events.extend(r.act(GameAction::PassPriority).unwrap().events);
    }
    assert_eq!(r.state().objects[&crew].zone, Zone::Battlefield);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::AbilityModeChoice { .. }),
        "{:?}",
        r.state().waiting_for
    );
    events.extend(
        r.act(GameAction::SelectModes { indices: vec![1] })
            .unwrap()
            .events,
    );
    if matches!(
        r.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. }
    ) {
        events.extend(
            r.act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(artifact)),
            })
            .unwrap()
            .events,
        );
    }
    let trigger = r
        .state()
        .stack
        .back()
        .expect("Impound trigger on the stack")
        .id;
    assert_ne!(trigger, crew);
    for _ in 0..2 {
        events.extend(r.act(GameAction::PassPriority).unwrap().events);
    }
    assert_eq!(r.state().objects[&artifact].zone, Zone::Exile);
    assert_eq!(reports(&events, crew), [Resolved]);
    assert_eq!(reports(&events, trigger), [Resolved]);
    assert!(!events.iter().any(|event| matches!(
        event,
        GameEvent::StackResolved {
            outcome: NoLegalTarget,
            ..
        }
    )));
}

#[test]
fn demonic_pact_exhausted_modes_drop_without_a_target_absence_report() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let pact = s.add_real_card(P0, "Demonic Pact", Zone::Battlefield, db());
    strict_proctor(&mut s);
    s.add_real_card(P0, "Island", Zone::Battlefield, db());
    let stifle = s.add_real_card(P0, "Stifle", Zone::Hand, db());
    for player in [P0, P1] {
        s.with_library_top(player, &["Island"; 12]);
    }
    let mut r = s.build();
    let original_pact = engine::types::identifiers::ObjectIncarnationRef {
        object_id: pact,
        incarnation: r.state().objects[&pact].incarnation,
    };
    let mut modes = 0;
    let mut countered_last = false;
    let mut last_entry = None;
    // Four successive upkeeps consume the four modes. Stifle counters "You lose
    // the game" after placement, so its selection still counts (CR 603.3c).
    for _ in 0..500 {
        let action = match &r.state().waiting_for {
            WaitingFor::AbilityModeChoice { source_id, .. } => {
                assert_eq!(*source_id, pact);
                assert!(modes < 4);
                let mode = modes;
                modes += 1;
                GameAction::SelectModes {
                    indices: vec![mode],
                }
            }
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(P1)),
                }
            }
            WaitingFor::DiscardChoice { cards, count, .. }
            | WaitingFor::DiscardToHandSize { cards, count, .. } => GameAction::SelectCards {
                cards: cards.iter().take(*count).copied().collect(),
            },
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::Priority { player } => {
                if modes == 4 && last_entry.is_none() && *player == P0 {
                    let entry = r.state().stack.back().expect("fourth Pact trigger placed");
                    assert_eq!(entry.source_id, pact);
                    let entry_id = entry.id;
                    last_entry = Some(entry_id);
                    r.cast(stifle).target_object(entry_id).commit();
                    continue;
                }
                GameAction::PassPriority
            }
            wait => panic!("unexpected prompt at Pact mode {modes}: {wait:?}"),
        };
        let step = r.act(action).unwrap();
        if let Some(last) = last_entry {
            countered_last |= step.events.iter().any(|event| matches!(event,
                GameEvent::SpellCountered {object_id,countered_by,..} if *object_id==last && *countered_by==stifle));
        }
        // The observer gate records entry/attack causes only. Upkeep is proven
        // by the public turn transition after Stifle, not an observer record.
        if countered_last
            && r.state().active_player == P0
            && step.events.iter().any(|event| {
                matches!(
                    event,
                    GameEvent::PhaseChanged {
                        phase: Phase::Upkeep
                    }
                )
            })
        {
            assert_eq!(modes, 4);
            assert_eq!(r.state().phase, Phase::Upkeep);
            assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
            assert!(!step.events.iter().any(|event| matches!(
                event, GameEvent::AbilityTriggered { source_id, .. } if *source_id == pact
            )));
            assert!(r.state().stack.is_empty() && r.state().pending_trigger.is_none());
            assert!(r.state().game_end.is_none());
            assert_eq!(r.state().objects[&pact].zone, Zone::Battlefield);
            assert_eq!(
                r.state().objects[&pact].incarnation,
                original_pact.incarnation
            );
            assert!((0..4).all(|idx| r
                .state()
                .modal_modes_chosen_this_game
                .contains(&(original_pact, idx))));
            assert!(!step.events.iter().any(|event| matches!(
                event,
                GameEvent::StackResolved {
                    outcome: NoLegalTarget,
                    ..
                } | GameEvent::StackPushed { .. }
            )));
            return;
        }
    }
    panic!("did not observe fifth Pact upkeep after {modes} choices");
}

fn apply_live_and_restored(
    state: &mut GameState,
    actor: PlayerId,
    action: GameAction,
) -> Vec<GameEvent> {
    let mut restored = checked_state(state);
    let live = engine::game::engine::apply(state, actor, action.clone()).unwrap();
    let replay = engine::game::engine::apply(&mut restored, actor, action).unwrap();
    assert_eq!(live.events, replay.events);
    assert_eq!(*state, restored);
    live.events
}

fn assert_mutate_choice(state: &GameState, chooser: PlayerId, spell: ObjectId, host: ObjectId) {
    assert!(matches!(state.waiting_for,
        WaitingFor::MutateMergeChoice { player, merging_id, target_id }
            if (player, merging_id, target_id) == (chooser, spell, host)));
    assert_eq!(state.objects[&spell].zone, Zone::Stack);
}

fn pass_to_mutate_choice(r: &mut GameRunner, chooser: PlayerId, spell: ObjectId, host: ObjectId) {
    let mut events = Vec::new();
    for _ in 0..r.state().players.len() {
        if !matches!(r.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        events.extend(r.act(GameAction::PassPriority).unwrap().events);
    }
    assert_mutate_choice(r.state(), chooser, spell, host);
    assert!(reports(&events, spell).is_empty());
    assert!(!events
        .iter()
        .any(|event| matches!(event, GameEvent::Mutated { .. })));
}

fn assert_rejected_merge_answer(state: &mut GameState, actor: PlayerId) {
    let revision = state.state_revision;
    let mut expected = serde_json::to_value(PersistedGameState::capture(state.clone())).unwrap();
    let choice = GameAction::ChooseMutateMergeSide {
        side: MergeSide::Top,
    };
    assert!(engine::game::engine::apply(state, actor, choice).is_err());
    let actual = serde_json::to_value(PersistedGameState::capture(state.clone())).unwrap();
    // The next outer action expires the prior action's library visibility stamps,
    // even for a rejected submission. The board, phase, choice and report stay put.
    let stamp = "zone_change_library_knowledge_stamps";
    if actual["state"].get(stamp).is_none() {
        expected["state"].as_object_mut().unwrap().remove(stamp);
    }
    assert_eq!(state.state_revision, revision);
    assert_eq!(actual, expected);
}

fn assert_successful_merge(events: &[GameEvent], spell: ObjectId, host: ObjectId) {
    let mut merges = events.iter().enumerate().filter(|(_, event)| matches!(event,
        GameEvent::Mutated { merged_id, merging_id, .. } if *merged_id == host && *merging_id == spell));
    let (merge_index, _) = merges
        .next()
        .expect("the spell merged with the chosen host");
    assert!(merges.next().is_none());
    assert!(reports(&events[..merge_index], spell).is_empty());
    assert_eq!(reports(&events[merge_index + 1..], spell), [Resolved]);
    assert!(!events.iter().any(|event| matches!(event,
        GameEvent::ZoneChanged { object_id, from: Some(Zone::Stack), to: Zone::Battlefield, .. } if *object_id == spell)));
}

fn entry_replacement_indices(state: &GameState, chooser: PlayerId) -> [usize; 2] {
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &state.waiting_for
    else {
        panic!(
            "expected the affected player's tap-order choice, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*player, chooser);
    assert_eq!(candidates.len(), 2);
    ["Archelos, Lagoon Mystic", "Imposing Sovereign"].map(|name| {
        candidates
            .iter()
            .position(|c| c.source_name == name)
            .expect("the printed replacement must be offered")
    })
}

fn advance_to_main(r: &mut GameRunner, caster: PlayerId) {
    for _ in 0..160 {
        if r.state().phase == Phase::PreCombatMain
            && r.state().active_player == caster
            && matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == caster)
        {
            return;
        }
        match r.state().waiting_for {
            WaitingFor::Priority { .. } => r.act(GameAction::PassPriority).unwrap(),
            WaitingFor::DeclareAttackers { .. } => r.declare_attackers(&[]).unwrap(),
            WaitingFor::DeclareBlockers { .. } => r.declare_blockers(&[]).unwrap(),
            ref other => panic!("unexpected pre-cast decision {other:?}"),
        };
    }
    panic!("did not reach {caster:?}'s first main phase");
}

fn float_from_lands(r: &mut GameRunner, lands: &[ObjectId]) {
    for land in lands {
        let (_, _, actions) = engine::ai_support::legal_actions_full(r.state());
        let tap = actions[land]
            .iter()
            .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
            .expect("land offers its mana action")
            .clone();
        r.act(tap).unwrap();
    }
}

struct BriberyMutateBoard {
    runner: GameRunner,
    elves: ObjectId,
    gemrazer: ObjectId,
    unsummon: ObjectId,
}

fn cast_mutate_on_bribed_elves(replacement_sources: bool) -> BriberyMutateBoard {
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, PlayerId(2)] {
        s.with_library_top(player, &["Island"; 5]);
    }
    let elves = s.add_real_card(P0, "Llanowar Elves", Zone::Library, db());
    s.add_real_card(P0, "Grizzly Bears", Zone::Library, db());
    let gemrazer = s.add_real_card(P0, "Gemrazer", Zone::Hand, db());
    let bribery = s.add_real_card(P1, "Bribery", Zone::Hand, db());
    let islands: Vec<_> = (0..5)
        .map(|_| s.add_real_card(P1, "Island", Zone::Battlefield, db()))
        .collect();
    let forests: Vec<_> = (0..3)
        .map(|_| s.add_real_card(P0, "Forest", Zone::Battlefield, db()))
        .collect();
    let bystander = PlayerId(2);
    if replacement_sources {
        s.add_real_card(
            bystander,
            "Archelos, Lagoon Mystic",
            Zone::Battlefield,
            db(),
        );
        s.add_real_card(bystander, "Imposing Sovereign", Zone::Battlefield, db());
    }
    let bounce = s.add_real_card(P0, "Unsummon", Zone::Hand, db());
    let island = s.add_real_card(P0, "Island", Zone::Battlefield, db());
    let mut r = s.build();
    advance_to_main(&mut r, P1);
    float_from_lands(&mut r, &islands);
    r.cast(bribery).target_player(P0).commit();
    for _ in 0..3 {
        if matches!(r.state().waiting_for, WaitingFor::Priority { .. }) {
            r.act(GameAction::PassPriority).unwrap();
        }
    }
    assert!(
        matches!(&r.state().waiting_for,
        WaitingFor::SearchChoice { player: P1, library_owner: Some(P0), cards, .. }
        if cards.contains(&elves)),
        "Bribery search: {:?}",
        r.state().waiting_for
    );
    r.act(GameAction::SelectCards { cards: vec![elves] })
        .unwrap();
    if replacement_sources {
        let [index, _] = entry_replacement_indices(r.state(), P1);
        r.act(GameAction::ChooseReplacement { index }).unwrap();
    }
    let host = &r.state().objects[&elves];
    assert_eq!(
        (host.zone, host.owner, host.controller),
        (Zone::Battlefield, P0, P1)
    );

    advance_to_main(&mut r, P0);
    float_from_lands(&mut r, &forests);
    float_from_lands(&mut r, &[island]);
    r.cast(gemrazer)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .casting_variant(CastingVariant::Mutate)
        .target_object(elves)
        .commit();

    BriberyMutateBoard {
        runner: r,
        elves,
        gemrazer,
        unsummon: bounce,
    }
}

#[test]
fn mutate_host_exiled_by_its_controllers_concession_cannot_receive_the_spell() {
    let BriberyMutateBoard {
        mut runner,
        elves,
        gemrazer,
        ..
    } = cast_mutate_on_bribed_elves(false);
    pass_to_mutate_choice(&mut runner, P0, gemrazer, elves);
    // CR 104.3a + CR 800.4a: Bribery's default controller can concede during the side choice.
    let events = apply_live_and_restored(
        runner.state_mut(),
        P1,
        GameAction::Concede { player_id: P1 },
    );
    assert!(!engine::game::players::is_alive(runner.state(), P1));
    assert!(runner.state().game_end.is_none());
    let host = &runner.state().objects[&elves];
    assert_eq!(host.zone, Zone::Exile);
    assert!(host.merged_components.is_empty());
    assert!(!events.iter().any(
        |event| matches!(event, GameEvent::Mutated { merging_id, .. } if *merging_id == gemrazer)
    ));
    let spell = &runner.state().objects[&gemrazer];
    assert_eq!((spell.zone, spell.controller), (Zone::Battlefield, P0));
    exit_then_report(&events, gemrazer, Zone::Battlefield, Resolved);
    assert_rejected_merge_answer(runner.state_mut(), P0);
}

fn gemrazer_merge_offer() -> (GameRunner, ObjectId, ObjectId) {
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    let host = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let spell = s.add_real_card(P0, "Gemrazer", Zone::Hand, db());
    s.with_mana_pool(P0, mana(3, ManaType::Green));
    let mut r = s.build();
    r.cast(spell)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .casting_variant(CastingVariant::Mutate)
        .target_object(host)
        .commit();
    pass_to_mutate_choice(&mut r, P0, spell, host);
    (r, spell, host)
}

#[test]
fn unrelated_concession_preserves_mutate_choice() {
    let (mut r, spell, host) = gemrazer_merge_offer();
    let p2 = PlayerId(2);
    let events = apply_live_and_restored(r.state_mut(), p2, GameAction::Concede { player_id: p2 });
    assert!(!engine::game::players::is_alive(r.state(), p2));
    assert_mutate_choice(r.state(), P0, spell, host);
    assert!(reports(&events, spell).is_empty());
    assert_rejected_merge_answer(r.state_mut(), P1);
    let done = apply_live_and_restored(
        r.state_mut(),
        P0,
        GameAction::ChooseMutateMergeSide {
            side: MergeSide::Bottom,
        },
    );
    assert_successful_merge(&done, spell, host);
    assert_eq!(r.state().objects[&host].merged_components, [host, spell]);
}

#[test]
fn conceding_mutate_spell_owner_retires_the_unanswered_choice() {
    let (mut r, spell, host) = gemrazer_merge_offer();
    let events = apply_live_and_restored(r.state_mut(), P0, GameAction::Concede { player_id: P0 });
    assert!(!engine::game::players::is_alive(r.state(), P0));
    assert!(r.state().game_end.is_none());
    assert!(!r
        .state()
        .objects
        .get(&host)
        .is_some_and(|o| o.zone == Zone::Battlefield));
    assert!(!r
        .state()
        .objects
        .get(&spell)
        .is_some_and(|o| o.zone == Zone::Stack));
    assert!(!matches!(
        r.state().waiting_for,
        WaitingFor::MutateMergeChoice { .. }
    ));
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::Mutated { .. })));
    assert!(reports(&events, spell).is_empty());
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    r.act(GameAction::PassPriority).unwrap();
}

#[test]
fn mutate_transferred_spell_reverts_to_its_surviving_owner_on_concession() {
    use engine::game::stack::stack_object_controller;
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    let elves = s.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db());
    let spell = s.add_real_card(P0, "Gemrazer", Zone::Hand, db());
    let snatch = s.add_real_card(P1, "Aethersnatch", Zone::Hand, db());
    s.with_mana_pool(P0, mana(3, ManaType::Green));
    s.with_mana_pool(P1, mana(6, ManaType::Blue));
    let mut r = s.build();
    r.cast(spell)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .casting_variant(CastingVariant::Mutate)
        .target_object(elves)
        .commit();
    pass_to_caster(&mut r, P1);
    let theft = r
        .cast(snatch)
        .target_object(spell)
        .commit()
        .stop_at_optional()
        .try_resolve()
        .unwrap();
    assert!(matches!(
        theft.final_waiting_for(),
        WaitingFor::OptionalEffectChoice { player: P1, .. }
    ));
    r.act(GameAction::DecideOptionalEffect { accept: false })
        .unwrap();
    let entry = r.state().stack.back().unwrap();
    assert_eq!(entry.id, spell);
    assert_eq!(stack_object_controller(r.state(), entry), P1);
    assert_eq!(r.state().objects[&spell].zone, Zone::Stack);
    assert_eq!(r.state().objects[&spell].owner, P0);
    assert!(
        matches!(&entry.kind, engine::types::game_state::StackEntryKind::Spell { ability: Some(ability), .. }
        if ability.targets == [TargetRef::Object(elves)])
    );
    pass_to_mutate_choice(&mut r, P1, spell, elves);

    // CR 800.4a: Aethersnatch's control effect ends when its controller leaves.
    let concession =
        apply_live_and_restored(r.state_mut(), P1, GameAction::Concede { player_id: P1 });
    assert!(!engine::game::players::is_alive(r.state(), P1));
    assert!(r.state().game_end.is_none());
    assert_eq!(r.state().objects[&elves].zone, Zone::Battlefield);
    let object = &r.state().objects[&spell];
    assert_eq!(
        (object.zone, object.owner, object.controller),
        (Zone::Stack, P0, P0)
    );
    assert_mutate_choice(r.state(), P0, spell, elves);
    assert!(reports(&concession, spell).is_empty());
    assert_rejected_merge_answer(r.state_mut(), P1);
    let done = apply_live_and_restored(
        r.state_mut(),
        P0,
        GameAction::ChooseMutateMergeSide {
            side: MergeSide::Top,
        },
    );
    assert_successful_merge(&done, spell, elves);
    assert_eq!(r.state().objects[&elves].merged_components, [spell, elves]);
}

fn mutate_ordering_after_host_departure(concession: bool) {
    let BriberyMutateBoard {
        mut runner,
        elves,
        gemrazer,
        unsummon,
    } = cast_mutate_on_bribed_elves(true);
    let mut prefix = Vec::new();
    if concession {
        pass_to_mutate_choice(&mut runner, P0, gemrazer, elves);
        prefix = apply_live_and_restored(
            runner.state_mut(),
            P1,
            GameAction::Concede { player_id: P1 },
        );
        assert_eq!(runner.state().objects[&elves].zone, Zone::Exile);
        assert!(runner.state().objects[&elves].merged_components.is_empty());
        assert_rejected_merge_answer(runner.state_mut(), P0);
    } else {
        pass_to_caster(&mut runner, P0);
        runner.cast(unsummon).target_object(elves).commit();
        for _ in 0..6 {
            if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                break;
            }
            prefix.extend(runner.act(GameAction::PassPriority).unwrap().events);
        }
        assert_eq!(runner.state().objects[&elves].zone, Zone::Hand);
    }
    assert!(reports(&prefix, gemrazer).is_empty());
    assert!(!prefix
        .iter()
        .any(|e| matches!(e, GameEvent::Mutated { .. })));
    let [archelos, sovereign] = entry_replacement_indices(runner.state(), P0);
    assert_eq!(runner.state().objects[&gemrazer].zone, Zone::Stack);
    // CR 616.1: the affected player orders the two competing entry replacements.
    for (index, tapped) in [(archelos, true), (sovereign, false)] {
        let mut state = runner.state().clone();
        let events =
            apply_live_and_restored(&mut state, P0, GameAction::ChooseReplacement { index });
        exit_then_report(&events, gemrazer, Zone::Battlefield, Resolved);
        assert_eq!(state.objects[&gemrazer].tapped, tapped);
        assert_eq!(state.objects[&gemrazer].controller, P0);
        assert!(state.objects[&elves].merged_components.is_empty());
    }
}

#[test]
fn mutate_ordering_control_bounced_host_parks_ordinary_entry() {
    mutate_ordering_after_host_departure(false);
}

#[test]
fn mutate_ordering_controller_concedes_while_merge_paused() {
    mutate_ordering_after_host_departure(true);
}
#[test]
fn current_mutate_choice_requires_matching_recorded_pins() {
    let (r, spell, host) = gemrazer_merge_offer();
    let capture = serde_json::to_value(PersistedGameState::capture(r.state().clone())).unwrap();
    let valid = restore(capture.clone()).unwrap();
    assert_mutate_choice(&valid, P0, spell, host);
    let saved_frame = &capture["state"]["resolution_frames"]["frames"][0];
    assert_eq!(saved_frame["type"], "MutateMerge");
    assert_eq!(
        saved_frame["data"]["spell_pin"]["object_id"],
        serde_json::json!(spell)
    );
    assert_eq!(
        saved_frame["data"]["host_pin"]["object_id"],
        serde_json::json!(host)
    );

    for field in ["spell_pin", "host_pin"] {
        let mut missing = capture.clone();
        let frame = &mut missing["state"]["resolution_frames"]["frames"][0]["data"];
        frame.as_object_mut().unwrap().remove(field).unwrap();
        assert!(
            restore(missing).is_err(),
            "owed merge accepted missing {field}"
        );

        let mut crossed = capture.clone();
        let pin = &mut crossed["state"]["resolution_frames"]["frames"][0]["data"][field];
        pin["incarnation"] = serde_json::json!(pin["incarnation"].as_u64().unwrap() + 1);
        assert!(
            restore(crossed).is_err(),
            "owed merge accepted crossed {field}"
        );
    }
    // CR 400.7: model the same storage ID representing a later battlefield object.
    // This exercises restore and answer with the original spell-target pins intact.
    let mut returned = capture.clone();
    let row = &mut returned["state"]["objects"][host.0.to_string()];
    let incarnation = row["incarnation"].as_u64().unwrap();
    assert_eq!(
        incarnation,
        saved_frame["data"]["host_pin"]["incarnation"]
            .as_u64()
            .unwrap()
    );
    row["incarnation"] = serde_json::json!(incarnation + 1);
    let mut state = restore(returned).unwrap();
    let events = apply_live_and_restored(
        &mut state,
        P0,
        GameAction::ChooseMutateMergeSide {
            side: MergeSide::Top,
        },
    );
    assert!(state.objects[&host].merged_components.is_empty());
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::Mutated { .. })));
    exit_then_report(&events, spell, Zone::Battlefield, Resolved);

    let mut wrong_actor = capture;
    wrong_actor["state"]["waiting_for"]["data"]["player"] = serde_json::json!(P1);
    assert!(
        restore(wrong_actor.clone()).is_err(),
        "owed merge accepted a different chooser"
    );
    wrong_actor["state"]["resolution_frames"]["frames"][0]["data"]["controller"] =
        serde_json::json!(P1);
    assert!(
        restore(wrong_actor).is_err(),
        "frame and waiting actor overrode the surviving spell controller"
    );
}

fn paid_discards(
    events: &[GameEvent],
    payer: engine::types::player::PlayerId,
) -> Vec<(ObjectId, Option<ObjectId>)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::Discarded {
                object_id,
                player_id,
                source_id,
            } if *player_id == payer => Some((*object_id, *source_id)),
            _ => None,
        })
        .collect()
}

fn solitary_confinement_upkeep_with_two_replacements(pay: bool) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::Untap);
    let enchantment = s.add_real_card(P0, "Solitary Confinement", Zone::Battlefield, db());
    for _ in 0..2 {
        s.add_real_card(P1, "Rest in Peace", Zone::Battlefield, db());
    }
    let card = s.add_real_card(P0, "Forest", Zone::Hand, db());
    let other = s.add_real_card(P0, "Island", Zone::Hand, db());
    let mut r = s.build();
    let mut prefix = r.advance_to_phase_collecting_events(Phase::Upkeep);
    let trigger = r
        .state()
        .stack
        .back()
        .expect("Solitary Confinement's upkeep trigger was placed");
    assert_eq!(trigger.source_id, enchantment);
    assert_eq!(trigger.controller, P0);
    let id = trigger.id;
    assert_ne!(id, enchantment);
    for _ in 0..2 {
        prefix.extend(r.act(GameAction::PassPriority).unwrap().events);
    }
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::UnlessPayment{player:P0,pending_effect,..} if pending_effect.source_id == enchantment)
    );
    let offer = reports(&prefix, id);
    prefix.extend(r.act(GameAction::PayUnlessCost { pay }).unwrap().events);
    if pay {
        assert!(
            matches!(&r.state().waiting_for, WaitingFor::WardDiscardChoice{player:P0,cards,remaining:1,..} if cards.contains(&card) && cards.contains(&other))
        );
        prefix.extend(
            r.act(GameAction::SelectCards { cards: vec![card] })
                .unwrap()
                .events,
        );
    }
    assert!(
        matches!(
            &r.state().waiting_for,
            WaitingFor::ReplacementChoice {
                player: P0,
                candidate_count: 2,
                ..
            }
        ),
        "await real RIP ordering: {:?}",
        r.state().waiting_for
    );
    let parked = reports(&prefix, id);
    assert_eq!(r.state().objects[&card].zone, Zone::Hand);
    assert_eq!(r.state().objects[&enchantment].zone, Zone::Battlefield);
    if pay {
        let wire = serde_json::to_value(PersistedGameState::capture(r.state().clone())).unwrap();
        assert!(
            restore(wire.clone()).is_ok(),
            "the genuine chosen-discard owner restores"
        );
        let owner_path = "/state/pending_cost_move_resume/ChosenDiscardUnlessPayment";
        let owner = wire
            .pointer(owner_path)
            .expect("a chosen payment owns the actual parked discard");
        assert_eq!(owner["member"]["object_id"], serde_json::json!(card));
        assert_eq!(owner["payer"], serde_json::json!(P0));
        let mut wrong_member = wire.clone();
        wrong_member.pointer_mut(owner_path).unwrap()["member"]["object_id"] =
            serde_json::json!(other);
        assert!(
            restore(wrong_member).is_err(),
            "another card in the hand cannot pay this parked cost"
        );
        let mut wrong_payer = wire.clone();
        wrong_payer.pointer_mut(owner_path).unwrap()["payer"] = serde_json::json!(P1);
        assert!(
            restore(wrong_payer).is_err(),
            "another player cannot own this discard"
        );
        let mut legacy = wire;
        assert_eq!(
            legacy["state"]["resolution_state_version"],
            engine::types::resolution::RESOLUTION_STATE_WIRE_VERSION
        );
        legacy["state"]["resolution_state_version"] = serde_json::json!(19);
        assert!(
            restore(legacy).is_err(),
            "the v19 writer could not create a chosen-discard report owner"
        );
    }
    let saved = checked_state(r.state());
    let answer = |r: &mut GameRunner| {
        r.act(GameAction::ChooseReplacement { index: 0 })
            .unwrap()
            .events
    };
    let live = answer(&mut r);
    let end = r.state().clone();
    *r.state_mut() = saved;
    let restored = answer(&mut r);
    assert_eq!(restored, live);
    assert_eq!(r.state(), &end);
    assert_eq!(r.state().objects[&other].zone, Zone::Hand);
    assert_eq!(
        r.state().objects[&card].zone,
        if pay { Zone::Exile } else { Zone::Hand }
    );
    assert_eq!(
        r.state().objects[&enchantment].zone,
        if pay { Zone::Battlefield } else { Zone::Exile }
    );
    let departing = if pay { card } else { enchantment };
    let from = if pay { Zone::Hand } else { Zone::Battlefield };
    let movement = live
        .iter()
        .position(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                from: Some(origin),
                to: Zone::Exile,
                ..
            } => *object_id == departing && *origin == from,
            _ => false,
        })
        .expect("Rest in Peace delivered the selected card to exile");
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert!(r.state().stack.is_empty());
    let settled = reports(&live, id);
    let discarded = paid_discards(&live, P0);
    if pay {
        assert_eq!(discarded, [(card, Some(enchantment))]);
        let notice = live
            .iter()
            .position(
                |event| matches!(event, GameEvent::Discarded {object_id,..} if *object_id == card),
            )
            .unwrap();
        assert!(movement < notice, "delivery establishes the discard");
        assert_eq!(reports(&live[notice + 1..], id), [Resolved]);
    } else {
        assert!(discarded.is_empty());
    }
    assert!(paid_discards(&prefix, P0).is_empty());
    assert_eq!(
        r.state()
            .cards_discarded_this_turn_by_player
            .get(&P0)
            .copied()
            .unwrap_or(0),
        u32::from(pay)
    );
    let mut later = Vec::new();
    for _ in 0..2 {
        later.extend(r.act(GameAction::PassPriority).unwrap().events);
    }
    let late_receipts = reports(&later, id);
    assert!(late_receipts.is_empty());
    assert!(
        offer.is_empty() && parked.is_empty(),
        "payment is not settled before the selected move"
    );
    assert!(reports(&live[..=movement], id).is_empty());
    assert_eq!(settled, [Resolved]);
}

#[test]
fn replaced_chosen_discard_finishes_the_solitary_confinement_receipt() {
    solitary_confinement_upkeep_with_two_replacements(true);
}
#[test]
fn declining_replaced_chosen_discard_sacrifices_solitary_confinement() {
    solitary_confinement_upkeep_with_two_replacements(false);
}

/// CR 104.3a + CR 800.4a: a concession at Gemrazer's mutate side choice, by its owner or by the
/// player who took control of it, reapplies from the journal to the live prompt and chooser.
#[test]
fn a_concession_at_the_mutate_choice_reapplies_from_its_journal() {
    use engine::analysis::repetition_delta::slice_between;
    use engine::game::period_batch::apply_slice;
    let concede_and_reapply = |r: &mut GameRunner, seat: PlayerId| {
        let from = r.state().clone();
        engine::game::engine::apply(r.state_mut(), seat, GameAction::Concede { player_id: seat })
            .unwrap();
        let slice = slice_between(&from, r.state()).expect("the concession extends the journal");
        let mut applied = from;
        assert_eq!(apply_slice(&mut applied, &slice), Ok(()));
        assert_eq!(applied.waiting_for, r.state().waiting_for);
        assert_eq!(
            applied
                .active_mutate_merge_frame()
                .map(|frame| frame.controller),
            r.state()
                .active_mutate_merge_frame()
                .map(|frame| frame.controller)
        );
    };

    let (mut r, _, _) = gemrazer_merge_offer();
    concede_and_reapply(&mut r, P0);
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));

    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    let elves = s.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db());
    let spell = s.add_real_card(P0, "Gemrazer", Zone::Hand, db());
    let snatch = s.add_real_card(P1, "Aethersnatch", Zone::Hand, db());
    s.with_mana_pool(P0, mana(3, ManaType::Green));
    s.with_mana_pool(P1, mana(6, ManaType::Blue));
    let mut r = s.build();
    r.cast(spell)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .casting_variant(CastingVariant::Mutate)
        .target_object(elves)
        .commit();
    pass_to_caster(&mut r, P1);
    r.cast(snatch)
        .target_object(spell)
        .commit()
        .stop_at_optional()
        .try_resolve()
        .unwrap();
    r.act(GameAction::DecideOptionalEffect { accept: false })
        .unwrap();
    pass_to_mutate_choice(&mut r, P1, spell, elves);
    concede_and_reapply(&mut r, P1);
    assert_mutate_choice(r.state(), P0, spell, elves);
    assert_eq!(
        r.state()
            .active_mutate_merge_frame()
            .map(|frame| frame.controller),
        Some(P0)
    );
}

/// CR 118.12a: Solitary Confinement's upkeep payment, paid or declined, and the Rest in Peace
/// answer after it reapply from the journal: the payment's held report travels with its prompt.
#[test]
fn solitary_confinement_payment_reapplies_from_its_journal() {
    use engine::analysis::repetition_delta::slice_between;
    use engine::game::period_batch::apply_slice;
    let reapplies = |from: &GameState, to: &GameState, pay: bool| {
        let slice = slice_between(from, to).expect("one turn's journal extends the other");
        let mut applied = from.clone();
        assert_eq!(apply_slice(&mut applied, &slice), Ok(()), "pay = {pay}");
        assert_eq!(applied.waiting_for, to.waiting_for, "pay = {pay}");
    };
    for pay in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::Untap);
        s.add_real_card(P0, "Solitary Confinement", Zone::Battlefield, db());
        for _ in 0..2 {
            s.add_real_card(P1, "Rest in Peace", Zone::Battlefield, db());
        }
        let card = s.add_real_card(P0, "Forest", Zone::Hand, db());
        s.add_real_card(P0, "Island", Zone::Hand, db());
        let mut r = s.build();
        r.advance_to_phase_collecting_events(Phase::Upkeep);
        let from = r.state().clone();
        for _ in 0..2 {
            r.act(GameAction::PassPriority).unwrap();
        }
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::UnlessPayment { player: P0, .. }
        ));
        reapplies(&from, r.state(), pay);
        r.act(GameAction::PayUnlessCost { pay }).unwrap();
        if pay {
            r.act(GameAction::SelectCards { cards: vec![card] })
                .unwrap();
        }
        r.act(GameAction::ChooseReplacement { index: 0 }).unwrap();
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        reapplies(&from, r.state(), pay);
    }
}

/// CR 702.24a: paying cumulative upkeep chooses one discard per age counter.
#[test]
fn vexing_sphinx_finishes_after_both_chosen_discards_are_replaced() {
    use engine::types::counter::CounterType;
    let mut s = GameScenario::new();
    s.at_phase(Phase::Untap);
    let sphinx = s.add_real_card(P0, "Vexing Sphinx", Zone::Battlefield, db());
    s.with_counter(sphinx, CounterType::Age, 1);
    for _ in 0..2 {
        s.add_real_card(P1, "Rest in Peace", Zone::Battlefield, db());
    }
    let first = s.add_real_card(P0, "Forest", Zone::Hand, db());
    let second = s.add_real_card(P0, "Island", Zone::Hand, db());
    let keep = s.add_real_card(P0, "Mountain", Zone::Hand, db());
    let mut r = s.build();
    let mut events = r.advance_to_phase_collecting_events(Phase::Upkeep);
    let trigger = r.state().stack.back().unwrap();
    assert_eq!(trigger.source_id, sphinx);
    let id = trigger.id;
    for _ in 0..2 {
        events.extend(r.act(GameAction::PassPriority).unwrap().events);
    }
    assert_eq!(
        r.state().objects[&sphinx].counters(Reader::Outside)[&CounterType::Age],
        2
    );
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::UnlessPayment {player:P0, pending_effect,..} if pending_effect.source_id == sphinx)
    );
    events.extend(
        r.act(GameAction::PayUnlessCost { pay: true })
            .unwrap()
            .events,
    );
    for (n, chosen) in [first, second].into_iter().enumerate() {
        let WaitingFor::WardDiscardChoice {
            cards,
            remaining,
            player: P0,
            ..
        } = &r.state().waiting_for
        else {
            panic!(
                "expected individual discard choice, got {:?}",
                r.state().waiting_for
            );
        };
        assert_eq!(*remaining as usize, 2 - n);
        assert!(cards.contains(&chosen) && cards.contains(&keep));
        if n == 1 {
            assert!(!cards.contains(&first));
            assert!(r
                .act(GameAction::SelectCards { cards: vec![first] })
                .is_err());
        }
        events.extend(
            r.act(GameAction::SelectCards {
                cards: vec![chosen],
            })
            .unwrap()
            .events,
        );
        assert!(reports(&events, id).is_empty());
        assert_eq!(paid_discards(&events, P0).len(), n);
        assert_eq!(r.state().objects[&chosen].zone, Zone::Hand);
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ReplacementChoice {
                player: P0,
                candidate_count: 2,
                ..
            }
        ));
        let replay = checked_state(r.state());
        let delivered = r
            .act(GameAction::ChooseReplacement { index: 0 })
            .unwrap()
            .events;
        let end = r.state().clone();
        *r.state_mut() = replay;
        assert_eq!(
            r.act(GameAction::ChooseReplacement { index: 0 })
                .unwrap()
                .events,
            delivered
        );
        assert_eq!(r.state(), &end);
        assert_eq!(r.state().objects[&chosen].zone, Zone::Exile);
        assert_eq!(paid_discards(&delivered, P0), [(chosen, Some(sphinx))]);
        if n == 0 {
            assert!(reports(&delivered, id).is_empty());
        } else {
            let discarded = delivered.iter().position(|event| matches!(event, GameEvent::Discarded { object_id, .. } if *object_id == chosen)).unwrap();
            assert_eq!(reports(&delivered[discarded + 1..], id), [Resolved]);
        }
        events.extend(delivered);
    }
    assert_eq!(r.state().objects[&sphinx].zone, Zone::Battlefield);
    assert_eq!(r.state().objects[&keep].zone, Zone::Hand);
    assert_eq!(r.state().cards_discarded_this_turn_by_player[&P0], 2);
    assert_eq!(reports(&events, id), [Resolved]);
}

/// CR 702.21a: the ward ability has a separate stack identity from the targeted spell.
#[test]
fn saruman_ward_settles_its_own_receipt_after_a_replaced_discard() {
    for pay in [true, false] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let saruman = s.add_real_card(P1, "Saruman of Many Colors", Zone::Battlefield, db());
        for _ in 0..2 {
            s.add_real_card(P1, "Rest in Peace", Zone::Battlefield, db());
        }
        let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
        let chosen = s.add_real_card(P0, "Counterspell", Zone::Hand, db());
        let ineligible = s.add_real_card(P0, "Island", Zone::Hand, db());
        s.with_mana_pool(P0, mana(1, ManaType::Red));
        let mut r = s.build();
        let mut events = r
            .cast(bolt)
            .target_object(saruman)
            .commit()
            .events()
            .to_vec();
        let entry = r.state().stack.back().unwrap();
        let ward = entry.id;
        assert_eq!(entry.source_id, saruman);
        assert_ne!(ward, bolt);
        for _ in 0..2 {
            events.extend(r.act(GameAction::PassPriority).unwrap().events);
        }
        assert!(
            matches!(&r.state().waiting_for,WaitingFor::UnlessPayment{player:P0,pending_effect,..} if pending_effect.source_id == saruman)
        );
        events.extend(r.act(GameAction::PayUnlessCost { pay }).unwrap().events);
        if pay {
            assert!(
                matches!(&r.state().waiting_for, WaitingFor::WardDiscardChoice { cards, .. } if cards == &[chosen])
            );
            assert!(r
                .act(GameAction::SelectCards {
                    cards: vec![ineligible]
                })
                .is_err());
            events.extend(
                r.act(GameAction::SelectCards {
                    cards: vec![chosen],
                })
                .unwrap()
                .events,
            );
        }
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ReplacementChoice {
                player: P0,
                candidate_count: 2,
                ..
            }
        ));
        assert!(reports(&events, ward).is_empty() && reports(&events, bolt).is_empty());
        let saved = checked_state(r.state());
        let delivered = r
            .act(GameAction::ChooseReplacement { index: 0 })
            .unwrap()
            .events;
        let end = r.state().clone();
        *r.state_mut() = saved;
        assert_eq!(
            r.act(GameAction::ChooseReplacement { index: 0 })
                .unwrap()
                .events,
            delivered
        );
        assert_eq!(r.state(), &end);
        assert_eq!(reports(&delivered, ward), [Resolved]);
        events.extend(delivered);
        assert_eq!(r.state().objects[&ineligible].zone, Zone::Hand);
        if pay {
            assert_eq!(r.state().objects[&chosen].zone, Zone::Exile);
            assert_eq!(paid_discards(&events, P0), [(chosen, Some(saruman))]);
            assert_eq!(r.state().stack.back().unwrap().id, bolt);
            assert!(reports(&events, bolt).is_empty());
        } else {
            assert_eq!(r.state().objects[&chosen].zone, Zone::Hand);
            assert!(paid_discards(&events, P0).is_empty());
            assert!(events.iter().any(|event| matches!(event,GameEvent::SpellCountered {object_id,countered_by,..} if *object_id==bolt && *countered_by==saruman)));
            exit_then_report(&events, bolt, Zone::Exile, Countered);
        }
        assert_eq!(reports(&events, ward), [Resolved]);
    }
}

/// CR 800.4f + CR 608.2m: a departed payer cannot pay. A surviving payer
/// can finish an already resolving trigger after its controller has left.
fn quandary_concession_during_discard(departing: Option<engine::types::player::PlayerId>) {
    use engine::types::game_state::ZoneDeparture;
    use engine::types::player::PlayerId;
    let p2 = PlayerId(2);
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    let quandary = s.add_real_card(p2, "Painful Quandary", Zone::Battlefield, db());
    let rip_owner = if departing == Some(P1) { p2 } else { P1 };
    for _ in 0..2 {
        s.add_real_card(rip_owner, "Rest in Peace", Zone::Battlefield, db());
    }
    let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    let card = s.add_real_card(P0, "Forest", Zone::Hand, db());
    let other = s.add_real_card(P0, "Island", Zone::Hand, db());
    s.with_mana_pool(P0, mana(1, ManaType::Red));
    let mut r = s.build();
    let mut prefix = r.cast(bolt).target_player(P1).commit().events().to_vec();
    let entry = r.state().stack.back().unwrap();
    assert_eq!((entry.source_id, entry.controller), (quandary, p2));
    let trigger = entry.id;
    assert_ne!(trigger, bolt);
    for _ in 0..3 {
        prefix.extend(r.act(GameAction::PassPriority).unwrap().events);
    }
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::UnlessPayment {player:P0, pending_effect,..}
        if pending_effect.source_id == quandary)
    );
    prefix.extend(
        r.act(GameAction::PayUnlessCost { pay: true })
            .unwrap()
            .events,
    );
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::WardDiscardChoice {player:P0, cards,..}
        if cards.contains(&card) && cards.contains(&other))
    );
    prefix.extend(
        r.act(GameAction::SelectCards { cards: vec![card] })
            .unwrap()
            .events,
    );
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ReplacementChoice {
            player: P0,
            candidate_count: 2,
            ..
        }
    ));
    assert!(reports(&prefix, trigger).is_empty());
    assert!(paid_discards(&prefix, P0).is_empty());
    assert_eq!(r.state().objects[&card].zone, Zone::Hand);
    if departing.is_none() {
        let wire = serde_json::to_value(PersistedGameState::capture(r.state().clone())).unwrap();
        assert!(restore(wire.clone()).is_ok());
        let path = "/state/pending_cost_move_resume/ChosenDiscardUnlessPayment/pending_effect/terminal_report";
        let receipt = wire
            .pointer(path)
            .expect("the chosen discard owns the original trigger's receipt");
        assert_eq!(receipt["object_id"], serde_json::json!(trigger));
        assert_eq!(receipt["source_id"], serde_json::json!(quandary));
    }
    let saved = checked_state(r.state());
    let finish = |r: &mut GameRunner| {
        let mut departure = Vec::new();
        if let Some(seat) = departing {
            departure.extend(
                engine::game::engine::apply(
                    r.state_mut(),
                    seat,
                    GameAction::Concede { player_id: seat },
                )
                .unwrap()
                .events,
            );
            assert!(!engine::game::players::is_alive(r.state(), seat));
            assert!(r.state().game_end.is_none());
        }
        let mut answer = Vec::new();
        match departing {
            None | Some(P1) | Some(PlayerId(2)) => {
                if departing == Some(p2) {
                    assert!(departure.iter().any(|event| matches!(event,GameEvent::ZoneChanged{object_id,from:Some(Zone::Battlefield),record,..} if *object_id==quandary && record.departure==ZoneDeparture::LeftGame)));
                    assert!(!engine::game::players::is_alive(r.state(), p2));
                }
                assert!(matches!(
                    r.state().waiting_for,
                    WaitingFor::ReplacementChoice {
                        player: P0,
                        candidate_count: 2,
                        ..
                    }
                ));
                assert!(reports(&departure, trigger).is_empty());
                answer.extend(
                    r.act(GameAction::ChooseReplacement { index: 0 })
                        .unwrap()
                        .events,
                );
                assert_eq!(r.state().objects[&card].zone, Zone::Exile);
                assert_eq!(r.state().objects[&other].zone, Zone::Hand);
                assert_eq!(paid_discards(&answer, P0), [(card, Some(quandary))]);
                let movement=answer.iter().position(|event| matches!(event,GameEvent::ZoneChanged {object_id,from:Some(Zone::Hand),to:Zone::Exile,record}
                    if *object_id==card && record.departure==ZoneDeparture::Moved)).expect("selected Forest moved to exile");
                assert!(reports(&answer[..=movement], trigger).is_empty());
                assert_eq!(reports(&answer[movement + 1..], trigger), [Resolved]);
            }
            Some(P0) => {
                assert!(engine::game::players::is_alive(r.state(), p2));
                assert_eq!(r.state().objects[&quandary].zone, Zone::Battlefield);
                for (id, origin) in [(card, Zone::Hand), (bolt, Zone::Stack)] {
                    let exits: Vec<_> = departure
                        .iter()
                        .filter_map(|event| match event {
                            GameEvent::ZoneChanged {
                                object_id,
                                from,
                                record,
                                ..
                            } if *object_id == id => Some((*from, record.departure)),
                            _ => None,
                        })
                        .collect();
                    assert_eq!(exits, [(Some(origin), ZoneDeparture::LeftGame)]);
                }
                assert!(!departure
                    .iter()
                    .any(|e| matches!(e, GameEvent::LifeChanged { amount: -5, .. })));
                assert_eq!(
                    reports(&departure, trigger),
                    [Resolved],
                    "the surviving trigger finished without a payment"
                );
            }
            Some(seat) => panic!("unexpected departing seat {seat:?}"),
        }
        assert!(paid_discards(&departure, P0).is_empty());
        assert!(!answer
            .iter()
            .chain(&departure)
            .any(|event| matches!(event, GameEvent::LifeChanged { amount: -5, .. })));
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        assert!(reports(&departure, bolt).is_empty() && reports(&answer, bolt).is_empty());
        assert_eq!(
            r.state().stack.iter().any(|entry| entry.id == bolt),
            departing != Some(P0)
        );
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        let later = r.act(GameAction::PassPriority).unwrap().events;
        assert!(reports(&later, trigger).is_empty() && paid_discards(&later, P0).is_empty());
        (departure, answer, later)
    };
    let live = finish(&mut r);
    let end = r.state().clone();
    *r.state_mut() = saved;
    assert_eq!(finish(&mut r), live);
    assert_eq!(r.state(), &end);
}

#[test]
fn surviving_quandary_completes_when_discard_payer_leaves() {
    quandary_concession_during_discard(Some(P0));
}

#[test]
fn resolving_quandary_finishes_after_its_controller_leaves() {
    quandary_concession_during_discard(Some(engine::types::player::PlayerId(2)));
}

#[test]
fn quandary_replacement_still_accepts_payment_after_an_unrelated_concession() {
    quandary_concession_during_discard(Some(P1));
}

#[test]
fn quandary_replacement_accepts_payment_without_a_concession() {
    quandary_concession_during_discard(None);
}

fn answer_counter_move(r: &mut GameRunner, chooser: PlayerId, member: ObjectId) -> Vec<GameEvent> {
    assert!(
        matches!(r.state().waiting_for, WaitingFor::ReplacementChoice {player, candidate_count:2, ..} if player == chooser)
    );
    assert!(matches!(
        &r.state().pending_replacement.as_ref().unwrap().proposed,
        engine::types::proposed_event::ProposedEvent::ZoneChange {object_id,from:Zone::Stack,to:Zone::Graveyard,..} if *object_id == member
    ));
    let before = checked_state(r.state());
    let live = r
        .act(GameAction::ChooseReplacement { index: 0 })
        .unwrap()
        .events;
    let end = r.state().clone();
    *r.state_mut() = before;
    assert_eq!(
        r.act(GameAction::ChooseReplacement { index: 0 })
            .unwrap()
            .events,
        live
    );
    assert_eq!(r.state(), &end);
    live
}

/// CR 101.4 + CR 608.2f + CR 616.1: replacement choices are made in seat order,
/// even when stack order differs or another victim's destination is already exile.
#[test]
fn swift_silence_offers_replacements_in_apnap_after_first_replacement() {
    let p2 = PlayerId(2);
    let p3 = PlayerId(3);
    for mixed in [false, true] {
        let mut s = GameScenario::new_n_player(4, 42);
        s.at_phase(Phase::PreCombatMain);
        // Leyline leaves its controller's graveyard alone, so P3 can flash back
        // Think Twice while both replacement effects are on the battlefield.
        let replacement = if mixed {
            "Leyline of the Void"
        } else {
            "Rest in Peace"
        };
        for _ in 0..2 {
            s.add_real_card(p3, replacement, Zone::Battlefield, db());
        }
        for _ in 0..4 {
            s.add_real_card(p3, "Island", Zone::Library, db());
        }
        let bolts =
            [P0, p2, P1].map(|caster| s.add_real_card(caster, "Lightning Bolt", Zone::Hand, db()));
        let flashback = mixed.then(|| s.add_real_card(p3, "Think Twice", Zone::Graveyard, db()));
        let silence = s.add_real_card(p3, "Swift Silence", Zone::Hand, db());
        for player in [P0, P1, p2] {
            s.with_mana_pool(player, mana(1, ManaType::Red));
        }
        let mut pool = mana(7, ManaType::Blue);
        pool.extend(mana(1, ManaType::White));
        s.with_mana_pool(p3, pool);
        let mut r = s.build();
        assert_eq!(r.state().active_player, P0);
        for (player, bolt) in [P0, p2, P1].into_iter().zip(bolts) {
            pass_to_caster(&mut r, player);
            r.cast(bolt).target_player(p3).commit();
        }
        pass_to_caster(&mut r, p3);
        if let Some(card) = flashback {
            r.cast(card)
                .casting_variant(CastingVariant::Flashback)
                .commit();
        }
        r.cast(silence).commit();
        let victims: Vec<_> = bolts.into_iter().chain(flashback).collect();
        let mut expected_stack = victims.clone();
        expected_stack.push(silence);
        assert_eq!(
            r.state().stack.iter().map(|e| e.id).collect::<Vec<_>>(),
            expected_stack
        );
        let mut events = Vec::new();
        for _ in 0..4 {
            events.extend(r.act(GameAction::PassPriority).unwrap().events);
        }
        assert_eq!(countered_by(&events, silence), victims);
        for (index, (seat, member)) in [(P0, bolts[0]), (P1, bolts[2]), (p2, bolts[1])]
            .into_iter()
            .enumerate()
        {
            for victim in &victims {
                assert!(!r.state().stack.iter().any(|entry| entry.id == *victim));
                assert_eq!(
                    r.state().objects[victim].zone,
                    Zone::Stack,
                    "no delivery ahead of choice {index}"
                );
                assert!(reports(&events, *victim).is_empty());
            }
            assert!(!events.iter().any(
                |event| matches!(event,GameEvent::CardDrawn {player_id,..} if *player_id==p3)
            ));
            events.extend(answer_counter_move(&mut r, seat, member));
        }
        if !mixed {
            assert!(reports(&events, silence).is_empty());
            events.extend(answer_counter_move(&mut r, p3, silence));
        }
        assert_eq!(countered_by(&events, silence), victims);
        for victim in &victims {
            exit_then_report(&events, *victim, Zone::Exile, Countered);
        }
        let draws: Vec<_> = events
            .iter()
            .enumerate()
            .filter_map(|(pos, event)| {
                matches!(event,GameEvent::CardDrawn {player_id,..} if *player_id==p3).then_some(pos)
            })
            .collect();
        assert_eq!(draws.len(), victims.len());
        for victim in victims {
            assert_eq!(reports(&events[..draws[0]], victim), [Countered]);
        }
        assert!(reports(&events[..=*draws.last().unwrap()], silence).is_empty());
        exit_then_report(
            &events,
            silence,
            if mixed { Zone::Graveyard } else { Zone::Exile },
            Resolved,
        );
        assert!(r.state().stack.is_empty());
    }
}

/// CR 101.4c: the affected player chooses which of their replacement
/// decisions to make first. Both victims end in exile on this board.
#[test]
fn swift_silence_lets_one_player_choose_which_replacement_to_answer_first() {
    for reverse in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        for _ in 0..2 {
            s.add_real_card(P1, "Rest in Peace", Zone::Battlefield, db());
            s.add_real_card(P1, "Island", Zone::Library, db());
        }
        let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
        let shock = s.add_real_card(P0, "Shock", Zone::Hand, db());
        let silence = s.add_real_card(P1, "Swift Silence", Zone::Hand, db());
        s.with_mana_pool(P0, mana(2, ManaType::Red));
        let mut pool = mana(4, ManaType::Blue);
        pool.extend(mana(1, ManaType::White));
        s.with_mana_pool(P1, pool);
        let mut r = s.build();
        r.cast(bolt).target_player(P1).commit();
        r.cast(shock).target_player(P1).commit();
        pass_to_caster(&mut r, P1);
        r.cast(silence).commit();
        let mut events = r.act(GameAction::PassPriority).unwrap().events;
        events.extend(r.act(GameAction::PassPriority).unwrap().events);
        assert_eq!(countered_by(&events, silence), [bolt, shock]);
        let WaitingFor::ReplacementDecisionOrder {
            player: P0,
            objects,
        } = &r.state().waiting_for
        else {
            panic!(
                "expected P0 to choose which card to discuss first, got {:?}",
                r.state().waiting_for
            );
        };
        let mut offered = objects.clone();
        offered.sort();
        assert_eq!(offered, [bolt, shock]);
        let order = if reverse {
            [shock, bolt]
        } else {
            [bolt, shock]
        };
        let before = checked_state(r.state());
        let choose = GameAction::SelectCards {
            cards: vec![order[0]],
        };
        let selected = r.act(choose.clone()).unwrap().events;
        let end = r.state().clone();
        *r.state_mut() = before;
        assert_eq!(r.act(choose).unwrap().events, selected);
        assert_eq!(r.state(), &end);
        events.extend(selected);
        for member in order {
            assert!(reports(&events, bolt).is_empty() && reports(&events, shock).is_empty());
            events.extend(answer_counter_move(&mut r, P0, member));
        }
        events.extend(answer_counter_move(&mut r, P1, silence));
        for member in order {
            exit_then_report(&events, member, Zone::Exile, Countered);
        }
        exit_then_report(&events, silence, Zone::Exile, Resolved);
        assert_eq!(countered_by(&events, silence), [bolt, shock]);
    }
}

fn answer_from_parked_state(r: &mut GameRunner, action: GameAction) -> Vec<GameEvent> {
    let before = checked_state(r.state());
    let live = r.act(action.clone()).unwrap().events;
    let end = r.state().clone();
    *r.state_mut() = before;
    assert_eq!(r.act(action).unwrap().events, live);
    assert_eq!(r.state(), &end);
    live
}

/// CR 605.1b + CR 608.2n: landfall uses the stack even when its instruction produces mana.
#[test]
fn lotus_cobra_reports_after_its_mana_color_is_deposited() {
    use engine::types::game_state::{ManaChoice, ManaChoiceContext};
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let cobra = s.add_real_card(P0, "Lotus Cobra", Zone::Battlefield, db());
    let land = s.add_real_card(P0, "Forest", Zone::Hand, db());
    let mut r = s.build();
    let card_id = r.state().objects[&land].card_id;
    let mut offer = r
        .act(GameAction::PlayLand {
            object_id: land,
            card_id,
        })
        .unwrap()
        .events;
    assert_eq!(r.state().objects[&land].zone, Zone::Battlefield);
    let entry = r
        .state()
        .stack
        .back()
        .expect("the played land triggered Cobra");
    let trigger = entry.id;
    assert_eq!((entry.source_id, entry.controller), (cobra, P0));
    assert_ne!(trigger, cobra);
    for _ in 0..2 {
        offer.extend(r.act(GameAction::PassPriority).unwrap().events);
    }
    assert!(
        matches!(&r.state().waiting_for,WaitingFor::ChooseManaColor{player:P0,context:ManaChoiceContext::ResolvingEffect(effect),..} if effect.source_id==cobra)
    );
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    assert!(reports(&offer, trigger).is_empty());
    let wait = r.state().waiting_for.clone();
    assert!(r
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Colorless),
            count: 1
        })
        .is_err());
    assert_eq!(r.state().waiting_for, wait);
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    let answer = answer_from_parked_state(
        &mut r,
        GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Blue),
            count: 1,
        },
    );
    assert_eq!(
        r.state().players[0]
            .mana_pool
            .units()
            .map(|u| (u.color, u.source_id))
            .collect::<Vec<_>>(),
        [(ManaType::Blue, cobra)]
    );
    assert_eq!(reports(&answer, trigger), [Resolved]);
    assert!(reports(&answer, cobra).is_empty());
    assert!(reports(&r.act(GameAction::PassPriority).unwrap().events, trigger).is_empty());
}

#[test]
fn manamorphose_completes_after_its_color_choice_and_draw() {
    use engine::types::game_state::{ManaChoice, ManaChoiceContext};
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spell = s.add_real_card(P0, "Manamorphose", Zone::Hand, db());
    let drawn = s.add_real_card(P0, "Island", Zone::Library, db());
    s.with_mana_pool(P0, mana(2, ManaType::Red));
    let mut r = s.build();
    let mut offer = r.cast(spell).commit().events().to_vec();
    for _ in 0..2 {
        offer.extend(r.act(GameAction::PassPriority).unwrap().events);
    }
    assert!(
        matches!(&r.state().waiting_for,WaitingFor::ChooseManaColor{player:P0,context:ManaChoiceContext::ResolvingEffect(effect),..} if effect.source_id==spell)
    );
    assert_eq!(r.state().objects[&drawn].zone, Zone::Library);
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    assert!(reports(&offer, spell).is_empty());
    let answer = answer_from_parked_state(
        &mut r,
        GameAction::ChooseManaColor {
            choice: ManaChoice::Combination(vec![ManaType::Blue, ManaType::Green]),
            count: 1,
        },
    );
    let mut units = r.state().players[0]
        .mana_pool
        .units()
        .map(|u| (u.color, u.source_id))
        .collect::<Vec<_>>();
    units.sort_by_key(|unit| unit.0);
    assert_eq!(units, [(ManaType::Blue, spell), (ManaType::Green, spell)]);
    assert_eq!(r.state().objects[&drawn].zone, Zone::Hand);
    let draw = answer
        .iter()
        .position(
            |e| matches!(e, GameEvent::CardDrawn{player_id:P0,object_id,..} if *object_id==drawn),
        )
        .unwrap();
    assert!(reports(&answer[..=draw], spell).is_empty());
    exit_then_report(&answer, spell, Zone::Graveyard, Resolved);
}

#[test]
fn birds_of_paradise_completes_its_mana_choice_without_a_stack_report() {
    use engine::types::game_state::{ManaChoice, ManaChoiceContext};
    for unrelated in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let birds = s.add_real_card(P0, "Birds of Paradise", Zone::Battlefield, db());
        let bolt = unrelated.then(|| s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db()));
        if unrelated {
            s.with_mana_pool(P0, mana(1, ManaType::Red));
        }
        let mut r = s.build();
        if let Some(card) = bolt {
            r.cast(card).target_player(P1).commit();
        }

        let mut events = r
            .act(GameAction::ActivateAbility {
                source_id: birds,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap()
            .events;
        assert!(
            matches!(&r.state().waiting_for,WaitingFor::ChooseManaColor{player:P0,context:ManaChoiceContext::ManaAbility(ability),..} if ability.source_id==birds)
        );
        assert_eq!(
            r.state().stack.iter().map(|e| e.id).collect::<Vec<_>>(),
            bolt.into_iter().collect::<Vec<_>>()
        );
        assert_eq!(r.state().players[0].mana_pool.total(), 0);
        events.extend(answer_from_parked_state(
            &mut r,
            GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Blue),
                count: 1,
            },
        ));
        assert_eq!(
            r.state().players[0]
                .mana_pool
                .units()
                .map(|u| (u.color, u.source_id))
                .collect::<Vec<_>>(),
            [(ManaType::Blue, birds)]
        );
        assert!(r.state().objects[&birds].tapped);
        assert_eq!(
            r.state().stack.iter().map(|e| e.id).collect::<Vec<_>>(),
            bolt.into_iter().collect::<Vec<_>>()
        );
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::StackResolved { .. })));
    }
}

#[test]
fn rotating_fireplace_reports_after_both_time_travel_choices() {
    use engine::types::counter::CounterType;
    use engine::types::game_state::TimeTravelPhase;
    let mut s = GameScenario::new();
    s.at_phase(Phase::Untap);
    let fireplace = s.add_real_card(P0, "Rotating Fireplace", Zone::Battlefield, db());
    let lands = (0..4)
        .map(|_| s.add_real_card(P0, "Plains", Zone::Battlefield, db()))
        .collect::<Vec<_>>();
    s.add_real_card(P0, "Forest", Zone::Library, db());
    let mut r = s.build();
    r.state_mut().objects.get_mut(&fireplace).unwrap().tapped = true;
    r.advance_to_phase(Phase::PreCombatMain);
    assert!(!r.state().objects[&fireplace].tapped);
    float_from_lands(&mut r, &lands);
    let mut prefix = r
        .act(GameAction::ActivateAbility {
            source_id: fireplace,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap()
        .events;
    let entry = r.state().stack.back().unwrap();
    assert_eq!(entry.source_id, fireplace);
    let id = entry.id;
    assert_ne!(id, fireplace);
    for _ in 0..2 {
        prefix.extend(r.act(GameAction::PassPriority).unwrap().events);
    }
    let target = TargetRef::Object(fireplace);
    assert!(
        matches!(&r.state().waiting_for,WaitingFor::TimeTravelChoice{player:P0,eligible,phase:TimeTravelPhase::Remove} if eligible.contains(&target))
    );
    assert!(reports(&prefix, id).is_empty());
    let intermediate =
        answer_from_parked_state(&mut r, GameAction::SelectTargets { targets: vec![] });
    assert!(
        matches!(&r.state().waiting_for,WaitingFor::TimeTravelChoice{player:P0,eligible,phase:TimeTravelPhase::Add} if eligible.contains(&target))
    );
    assert_eq!(
        r.state().objects[&fireplace].counters(Reader::Outside)[&CounterType::Time],
        1
    );
    assert!(reports(&intermediate, id).is_empty());
    let answer = answer_from_parked_state(
        &mut r,
        GameAction::SelectTargets {
            targets: vec![target],
        },
    );
    assert_eq!(
        r.state().objects[&fireplace].counters(Reader::Outside)[&CounterType::Time],
        2
    );
    assert_eq!(reports(&answer, id), [Resolved]);
    assert!(reports(&answer, fireplace).is_empty());
}

/// CR 701.34a + CR 616.1: a proliferate choice can open a counter-placement
/// replacement choice. Both belong to the same activated ability.
#[test]
fn lulu_reports_after_proliferation_and_its_counter_replacement() {
    use engine::types::counter::CounterType;
    use engine::types::resolution::ResolutionFrame;
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let source = s.add_real_card(P0, "Lulu, Stern Guardian", Zone::Battlefield, db());
    let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    s.with_counter(bear, CounterType::Plus1Plus1, 1);
    s.add_real_card(P0, "Hardened Scales", Zone::Battlefield, db());
    s.add_real_card(P0, "Doubling Season", Zone::Battlefield, db());
    s.with_mana_pool(P0, mana(4, ManaType::Blue));
    let mut r = s.build();
    let mut prefix = r
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap()
        .events;
    let entry = r.state().stack.back().unwrap();
    assert_eq!(entry.source_id, source);
    let id = entry.id;
    assert_ne!(id, source);
    for _ in 0..2 {
        prefix.extend(r.act(GameAction::PassPriority).unwrap().events);
    }
    let target = TargetRef::Object(bear);
    assert!(
        matches!(&r.state().waiting_for,WaitingFor::ProliferateChoice{player:P0,eligible} if eligible.contains(&target))
    );
    assert!(r
        .state()
        .resolution_stack
        .iter()
        .any(|frame| matches!(frame, ResolutionFrame::Proliferate(_))));
    assert!(reports(&prefix, id).is_empty());
    let selected = answer_from_parked_state(
        &mut r,
        GameAction::SelectTargets {
            targets: vec![target],
        },
    );
    let WaitingFor::ReplacementChoice {
        player: P0,
        candidates,
        candidate_count: 2,
        ..
    } = &r.state().waiting_for
    else {
        panic!(
            "expected the counter replacement order, got {:?}",
            r.state().waiting_for
        );
    };
    let double_first = candidates
        .iter()
        .position(|c| c.source_name == "Doubling Season")
        .unwrap();
    assert_eq!(
        r.state().objects[&bear].counters(Reader::Outside)[&CounterType::Plus1Plus1],
        1
    );
    assert!(reports(&selected, id).is_empty());
    let answer = answer_from_parked_state(
        &mut r,
        GameAction::ChooseReplacement {
            index: double_first,
        },
    );
    assert_eq!(
        r.state().objects[&bear].counters(Reader::Outside)[&CounterType::Plus1Plus1],
        4
    );
    let placed=answer.iter().position(|event| matches!(event,GameEvent::CounterAdded {object_id,counter_type:CounterType::Plus1Plus1,count:3,..} if *object_id==bear)).unwrap();
    assert!(reports(&answer[..=placed], id).is_empty());
    assert_eq!(reports(&answer[placed + 1..], id), [Resolved]);
}

#[test]
fn stadium_vendors_reports_when_the_chosen_player_receives_the_mana() {
    use engine::types::game_state::{ManaChoice, ManaChoiceContext};
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let vendors=s.add_creature_to_hand_from_oracle(
        P0,"Stadium Vendors",3,3,"When this creature enters, choose a player. That player adds two mana of any one color they choose."
    ).with_mana_cost(ManaCost::Cost{generic:3,shards:vec![ManaCostShard::Red]}).id();
    s.with_mana_pool(P0, mana(4, ManaType::Red));
    let mut r = s.build();
    r.cast(vendors).commit();
    for _ in 0..2 {
        r.act(GameAction::PassPriority).unwrap();
    }
    assert_eq!(r.state().objects[&vendors].zone, Zone::Battlefield);
    let entry = r.state().stack.back().unwrap();
    assert_eq!((entry.source_id, entry.controller), (vendors, P0));
    let id = entry.id;
    let mut events = Vec::new();
    for _ in 0..2 {
        events.extend(r.act(GameAction::PassPriority).unwrap().events);
    }
    assert!(
        matches!(&r.state().waiting_for,WaitingFor::NamedChoice{player:P0,options,..} if options.contains(&P1.0.to_string()))
    );
    events.extend(
        r.act(GameAction::ChooseOption {
            choice: P1.0.to_string(),
        })
        .unwrap()
        .events,
    );
    assert!(
        matches!(&r.state().waiting_for,WaitingFor::ChooseManaColor{player:P1,context:ManaChoiceContext::ResolvingEffect(effect),..} if effect.source_id==vendors)
    );
    assert!(reports(&events, id).is_empty());
    let answer = answer_from_parked_state(
        &mut r,
        GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Black),
            count: 1,
        },
    );
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    assert_eq!(
        r.state().players[1]
            .mana_pool
            .units()
            .map(|u| (u.color, u.source_id))
            .collect::<Vec<_>>(),
        [(ManaType::Black, vendors); 2]
    );
    assert_eq!(reports(&answer, id), [Resolved]);
    assert!(reports(&answer, vendors).is_empty());
}
