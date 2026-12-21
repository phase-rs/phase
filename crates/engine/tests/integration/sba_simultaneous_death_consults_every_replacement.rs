//! CR 704.3 + CR 614.4: co-dying replacement sources remain until all consultations settle.
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
const ETCHING: &str = "Haste\nIf a creature dealt damage this turn by a source you controlled would die, exile it instead.";
const SAMURAI: &str = "Bushido 1 (Whenever this creature blocks or becomes blocked, it gets +1/+1 until end of turn.)\nIf a permanent would be put into a graveyard, exile it instead.";
const KALITAS: &str = "Lifelink\nIf a nontoken creature an opponent controls would die, instead exile that card and create a 2/2 black Zombie creature token.\n{2}{B}, Sacrifice another Vampire or Zombie: Put two +1/+1 counters on Kalitas.";
const PYROCLASM: &str = "Pyroclasm deals 2 damage to each creature.";
const ELECTRICKERY: &str = "Electrickery deals 1 damage to target creature you don't control.\nOverload {1}{R} (You may cast this spell for its overload cost. If you do, change \"target\" in its text to \"each.\")";
const MAGMA_SPRAY: &str = "Magma Spray deals 2 damage to target creature. If that creature would die this turn, exile it instead.";
fn finish(runner: &mut GameRunner) {
    for _ in 0..32 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice { .. } => GameAction::ChooseReplacement { index: 0 },
            WaitingFor::ReplacementDecisionOrder { objects, .. } => GameAction::SelectCards {
                cards: vec![objects[0]],
            },
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected {other:?}"),
        };
        runner.act(action).unwrap();
    }
    panic!("population did not settle");
}
#[test]
fn sba_simultaneous_deaths_consult_every_co_dying_replacement() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let etching = s
        .add_creature_from_oracle(P0, "Etching of Kumano", 2, 2, ETCHING)
        .id();
    let samurai = s
        .add_creature_from_oracle(P1, "Samurai of the Pale Curtain", 2, 2, SAMURAI)
        .id();
    let bears = s.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let pyroclasm = s
        .add_spell_to_hand_from_oracle(P0, "Pyroclasm", false, PYROCLASM)
        .id();
    let mut runner = s.build();
    for id in [etching, samurai] {
        assert!(!runner.state().objects[&id]
            .replacement_definitions
            .is_empty());
    }
    let paused = runner.cast(pyroclasm).resolve();
    let WaitingFor::ReplacementChoice { player, .. } = paused.final_waiting_for() else {
        panic!("death must pause");
    };
    assert_eq!(*player, P0);
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .unwrap();
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    for id in [etching, samurai, bears] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
    }
    finish(&mut runner);
    for id in [etching, samurai, bears] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Exile);
    }
    assert!(runner.state().resolution_stack.is_empty());
}
#[test]
fn consumed_one_shot_approval_does_not_deliver_etching_before_the_bears_choice() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let etching = s
        .add_creature_from_oracle(P1, "Etching of Kumano", 2, 2, ETCHING)
        .id();
    let giant = s.add_creature(P1, "Hill Giant", 3, 3).id();
    let kalitas = s
        .add_creature_from_oracle(P1, "Kalitas, Traitor of Ghet", 3, 4, KALITAS)
        .id();
    let bears = [
        s.add_creature(P0, "Grizzly Bears", 2, 2).id(),
        s.add_creature(P0, "Grizzly Bears", 2, 2).id(),
    ];
    let electrickery = s
        .add_spell_to_hand(P1, "Electrickery", true)
        .from_oracle_text_with_keywords(&["Overload"], ELECTRICKERY)
        .id();
    let spray = s
        .add_spell_to_hand_from_oracle(P0, "Magma Spray", true, MAGMA_SPRAY)
        .id();
    let pyroclasm = s
        .add_spell_to_hand_from_oracle(P0, "Pyroclasm", false, PYROCLASM)
        .id();
    let mut runner = s.build();
    for id in [etching, kalitas] {
        assert!(!runner.state().objects[&id]
            .replacement_definitions
            .is_empty());
    }
    for _ in 0..2 {
        runner.state_mut().players[1].mana_pool.add(ManaUnit::new(
            ManaType::Red,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    runner
        .cast(electrickery)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .resolve();
    for id in bears {
        assert_eq!(
            runner.state().objects[&id].damage_marked(Reader::Outside),
            1
        );
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
    }
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    runner.cast(spray).target_object(giant).resolve();
    assert!(runner.state().objects[&giant]
        .replacement_definitions
        .as_slice()
        .iter()
        .any(|r| r.consume_on_apply && !r.is_consumed));
    runner.cast(pyroclasm).resolve();
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().objects[&giant]
        .replacement_definitions
        .as_slice()
        .iter()
        .any(|r| r.consume_on_apply && r.is_consumed));
    let mut choices = 0;
    for _ in 0..32 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementDecisionOrder { objects, .. } => {
                assert_eq!(runner.state().objects[&etching].zone, Zone::Battlefield);
                GameAction::SelectCards {
                    cards: vec![objects[0]],
                }
            }
            WaitingFor::ReplacementChoice { candidates, .. } => {
                assert_eq!(runner.state().objects[&etching].zone, Zone::Battlefield);
                let index = candidates
                    .iter()
                    .position(|c| c.source_id == etching)
                    .expect("co-dying Etching remains applicable");
                choices += 1;
                GameAction::ChooseReplacement { index }
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected {other:?}"),
        };
        runner.act(action).unwrap();
    }
    assert_eq!(choices, 2);
    for id in bears.into_iter().chain([giant]) {
        assert_eq!(runner.state().objects[&id].zone, Zone::Exile);
    }
    assert_eq!(runner.state().objects[&etching].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&kalitas].zone, Zone::Battlefield);
    assert!(!runner.state().battlefield.iter().any(|id| {
        let o = &runner.state().objects[id];
        o.is_token && o.card_types.subtypes.iter().any(|s| s == "Zombie")
    }));
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().resolution_stack.is_empty());
}

/// CR 730.3 + CR 704.5f + CR 704.5g: a real merged permanent
/// departs once, while both real component cards arrive after replacement.
#[test]
fn real_mutated_components_settle_sba_deaths_after_restore() {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::ability::TargetRef;
    use engine::types::events::GameEvent;
    use engine::types::game_state::{CastingVariant, PersistedGameState, ReplacementChoiceKind};
    let db =
        engine::database::card_db::CardDatabase::from_integration_fixture_typing_faces_on_read()
            .unwrap();
    for zero_toughness in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let host = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let gemrazer = s.add_real_card(P0, "Gemrazer", Zone::Hand, &db);
        let rip = s.add_real_card(
            P1,
            "Rest in Peace",
            if zero_toughness {
                Zone::Hand
            } else {
                Zone::Battlefield
            },
            &db,
        );
        let leyline = s.add_real_card(
            P1,
            "Leyline of the Void",
            if zero_toughness {
                Zone::Hand
            } else {
                Zone::Battlefield
            },
            &db,
        );
        let setup_target =
            (!zero_toughness).then(|| s.add_real_card(P1, "Ornithopter", Zone::Battlefield, &db));
        let spell = if zero_toughness {
            s.add_real_card(P0, "Death Frenzy", Zone::Hand, &db)
        } else {
            s.add_spell_to_hand_from_oracle(
                P0,
                "Shock",
                true,
                "Shock deals 2 damage to any target.",
            )
            .id()
        };
        for player in [P0, P1] {
            s.with_mana_pool(
                player,
                [
                    ManaType::Green,
                    ManaType::Black,
                    ManaType::Red,
                    ManaType::White,
                ]
                .into_iter()
                .flat_map(|color| {
                    (0..8).map(move |_| ManaUnit::new(color, ObjectId(0), false, vec![]))
                })
                .collect(),
            );
        }
        let mut runner = s.build();
        let mut setup_events = runner
            .cast(gemrazer)
            .casting_variant(CastingVariant::Mutate)
            .alternative_cast(AlternativeCastDecision::Alternative)
            .target_object(host)
            .commit()
            .events()
            .to_vec();
        for _ in 0..8 {
            match &runner.state().waiting_for {
                WaitingFor::MutateMergeChoice { player: P0, .. } => break,
                WaitingFor::Priority { .. } => {
                    setup_events.extend(runner.act(GameAction::PassPriority).unwrap().events)
                }
                other => panic!("unexpected mutate setup {other:?}"),
            }
        }
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::MutateMergeChoice { player: P0, .. }
        ));
        setup_events.extend(
            runner
                .act(GameAction::ChooseMutateMergeSide {
                    side: engine::game::merge::MergeSide::Bottom,
                })
                .unwrap()
                .events,
        );
        let mut targeted = false;
        for _ in 0..24 {
            let action = match &runner.state().waiting_for {
                WaitingFor::TriggerTargetSelection { .. } => {
                    assert!(!targeted);
                    targeted = true;
                    GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(
                            setup_target.expect("printed mutate trigger target"),
                        )),
                    }
                }
                WaitingFor::Priority { .. }
                    if runner.state().stack.is_empty()
                        && runner.state().resolution_stack.is_empty() =>
                {
                    break
                }
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                other => panic!("unexpected mutate trigger {other:?}"),
            };
            setup_events.extend(runner.act(action).unwrap().events);
        }
        if let Some(target) = setup_target {
            assert!(targeted);
            assert_eq!(runner.state().objects[&target].zone, Zone::Exile);
            assert_eq!(setup_events.iter().filter(|event| matches!(event, GameEvent::CreatureDestroyed { object_id, source_id: Some(source), .. } if *object_id == target && *source == host)).count(), 1);
        } else {
            assert!(!targeted);
            // No opposing permanent was a legal mutate-trigger target. Install
            // the redirects by public casts only after that trigger settles.
            runner.state_mut().active_player = P1;
            runner.state_mut().priority_player = P1;
            runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
            runner.cast(leyline).resolve();
            runner.cast(rip).resolve();
            runner.state_mut().active_player = P0;
            runner.state_mut().priority_player = P0;
            runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
        }
        let components = &runner.state().objects[&host].merged_components;
        assert_eq!(components.len(), 2);
        assert!(components.contains(&gemrazer) && components.contains(&host));
        assert_eq!(
            runner.state().objects[&host].toughness(Reader::Outside),
            Some(2)
        );
        for source in [rip, leyline] {
            assert_eq!(runner.state().objects[&source].zone, Zone::Battlefield);
        }
        let mut events = if zero_toughness {
            runner.cast(spell).resolve().events().to_vec()
        } else {
            runner
                .cast(spell)
                .target_object(host)
                .resolve()
                .events()
                .to_vec()
        };
        // CR 608.2n + CR 704.4: the spell leaves the stack before the
        // priority-time SBA can move the damaged/zero-toughness host.
        let WaitingFor::ReplacementChoice {
            player: P0,
            kind: ReplacementChoiceKind::Order,
            candidates,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("the spell's final graveyard move must pause before the SBA");
        };
        assert_eq!(
            runner
                .state()
                .pending_replacement
                .as_ref()
                .unwrap()
                .proposed
                .affected_object_id(),
            Some(spell)
        );
        assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
        assert_eq!(runner.state().objects[&host].zone, Zone::Battlefield);
        assert_eq!(candidates.len(), 2);
        assert!(candidates
            .iter()
            .any(|candidate| candidate.source_id == leyline));
        let index = candidates
            .iter()
            .position(|candidate| candidate.source_id == rip)
            .unwrap();
        let mut spell_redirects = 1;
        events.extend(
            runner
                .act(GameAction::ChooseReplacement { index })
                .unwrap()
                .events,
        );
        let WaitingFor::ReplacementChoice {
            player: P0,
            kind: ReplacementChoiceKind::Order,
            candidates,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("merged graveyard move must pause")
        };
        assert_eq!(
            runner
                .state()
                .pending_replacement
                .as_ref()
                .unwrap()
                .proposed
                .affected_object_id(),
            Some(host)
        );
        assert_eq!(candidates.len(), 2);
        assert!(candidates
            .iter()
            .any(|candidate| candidate.source_id == rip));
        assert!(candidates
            .iter()
            .any(|candidate| candidate.source_id == leyline));
        let saved =
            serde_json::to_string(&PersistedGameState::capture(runner.state().clone())).unwrap();
        *runner.state_mut() = serde_json::from_str::<PersistedGameState>(&saved)
            .unwrap()
            .into_game_state()
            .unwrap();
        let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
            panic!("restore retains merged choice")
        };
        let index = candidates
            .iter()
            .position(|candidate| candidate.source_id == rip)
            .unwrap();
        events.extend(
            runner
                .act(GameAction::ChooseReplacement { index })
                .unwrap()
                .events,
        );
        for _ in 0..24 {
            let action = match &runner.state().waiting_for {
                // CR 608.2n + CR 614.6: the instant/sorcery's final move is
                // separately replaced by the same two graveyard redirects.
                WaitingFor::ReplacementChoice {
                    player,
                    kind: ReplacementChoiceKind::Order,
                    candidates,
                    ..
                } => {
                    assert_eq!(*player, P0);
                    assert_eq!(
                        runner
                            .state()
                            .pending_replacement
                            .as_ref()
                            .unwrap()
                            .proposed
                            .affected_object_id(),
                        Some(spell)
                    );
                    assert_eq!(candidates.len(), 2);
                    assert!(candidates
                        .iter()
                        .any(|candidate| candidate.source_id == leyline));
                    let index = candidates
                        .iter()
                        .position(|candidate| candidate.source_id == rip)
                        .unwrap();
                    spell_redirects += 1;
                    assert_eq!(spell_redirects, 1, "the spell has one final move");
                    GameAction::ChooseReplacement { index }
                }
                WaitingFor::Priority { .. }
                    if runner.state().stack.is_empty()
                        && runner.state().resolution_stack.is_empty() =>
                {
                    break
                }
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                other => panic!("unexpected merged completion {other:?}"),
            };
            events.extend(runner.act(action).unwrap().events);
        }
        assert_eq!(spell_redirects, 1);
        assert_eq!(runner.state().objects[&spell].zone, Zone::Exile);
        assert_eq!(events.iter().filter(|event| matches!(event, GameEvent::ZoneChanged { object_id, from: Some(Zone::Stack), to: Zone::Exile, .. } if *object_id == spell)).count(), 1);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert!(runner.state().stack.is_empty() && runner.state().resolution_stack.is_empty());
        assert!(runner.state().pending_replacement.is_none());
        for id in [host, gemrazer] {
            assert_eq!(runner.state().objects[&id].zone, Zone::Exile);
            assert_eq!(events.iter().filter(|event| matches!(event, GameEvent::ZoneChanged { object_id, to: Zone::Exile, .. } if *object_id == id)).count(), 1);
        }
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(
                    event,
                    GameEvent::ZoneChanged {
                        from: Some(Zone::Battlefield),
                        ..
                    }
                ))
                .count(),
            1
        );
        assert_eq!(events.iter().filter(|event| matches!(event, GameEvent::CreatureDestroyed { object_id, source_id: None, .. } if *object_id == host)).count(), usize::from(!zero_toughness));
        assert!(!events.iter().any(|event| matches!(event, GameEvent::CreatureDestroyed { object_id, .. } if *object_id == gemrazer)));
    }
}

/// CR 701.19a + CR 704.5g: the public Reknit shield, not injected
/// replacement state, prevents the destruction caused by public Shock.
#[test]
fn public_reknit_and_shock_regenerate_without_a_departure() {
    use engine::types::events::GameEvent;
    for (regenerate, zero_toughness) in [(true, false), (false, false), (false, true)] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let host = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let reknit = s
            .add_spell_to_hand_from_oracle(P0, "Reknit", true, "Regenerate target permanent.")
            .id();
        let removal = s.add_spell_to_hand_from_oracle(P0,
            if zero_toughness { "Death Frenzy" } else { "Shock" }, !zero_toughness,
            if zero_toughness { "All creatures get -2/-2 until end of turn. Whenever a creature dies this turn, you gain 1 life." } else { "Shock deals 2 damage to any target." }).id();
        let mut runner = s.build();
        if regenerate {
            runner.cast(reknit).target_object(host).resolve();
            assert_eq!(
                runner.state().objects[&host]
                    .replacement_definitions
                    .iter_all()
                    .filter(|definition| definition.shield_kind
                        == engine::types::ability::ShieldKind::Regeneration
                        && !definition.is_consumed)
                    .count(),
                1
            );
        }
        let events = if zero_toughness {
            runner.cast(removal).resolve().events().to_vec()
        } else {
            runner
                .cast(removal)
                .target_object(host)
                .resolve()
                .events()
                .to_vec()
        };
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert!(runner.state().stack.is_empty() && runner.state().resolution_stack.is_empty());
        assert_eq!(
            runner.state().objects[&host].zone,
            if regenerate {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            }
        );
        assert_eq!(events.iter().filter(|event| matches!(event, GameEvent::Regenerated { object_id } if *object_id == host)).count(), usize::from(regenerate));
        assert_eq!(events.iter().filter(|event| matches!(event, GameEvent::CreatureDestroyed { object_id, .. } if *object_id == host)).count(), usize::from(!regenerate && !zero_toughness));
        assert_eq!(events.iter().filter(|event| matches!(event, GameEvent::ZoneChanged { object_id, from: Some(Zone::Battlefield), .. } if *object_id == host)).count(), usize::from(!regenerate));
        if regenerate {
            let object = &runner.state().objects[&host];
            assert!(object.tapped);
            assert_eq!(object.damage_marked(Reader::Outside), 0);
            // CR 701.19a: the next destruction spends the one-shot shield;
            // its retained definition is not another available regeneration.
            assert!(object
                .replacement_definitions
                .iter_all()
                .all(|definition| definition.shield_kind
                    != engine::types::ability::ShieldKind::Regeneration
                    || definition.is_consumed));
            assert_eq!(
                object
                    .replacement_definitions
                    .iter_all()
                    .filter(|definition| definition.shield_kind
                        == engine::types::ability::ShieldKind::Regeneration
                        && definition.is_consumed)
                    .count(),
                1
            );
        }
        assert!(events.iter().any(|event| matches!(event, GameEvent::EffectResolved { source_id, .. } if *source_id == removal)));
    }
}
