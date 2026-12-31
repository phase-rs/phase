use engine::database::card_db::CardDatabase;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, ShieldKind, TargetFilter};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    ActionResult, AutoPassMode, CastPaymentMode, StackResolutionPolicy, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::log::{
    GameLogEntry, LogBoundary, LogCategory, LogImportance, LogSegment, LogVisibility,
};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

fn mana(kind: ManaType) -> ManaUnit {
    ManaUnit::new(kind, ObjectId(0), false, vec![])
}

fn timeline(entries: &[GameLogEntry]) -> impl Iterator<Item = &GameLogEntry> {
    entries.iter().filter(|entry| {
        entry.presentation.visibility == LogVisibility::Public
            && matches!(
                entry.presentation.importance,
                LogImportance::Essential | LogImportance::Context
            )
    })
}

fn state_rows(result: &ActionResult) -> Vec<&[LogSegment]> {
    timeline(&result.log_entries)
        .filter(|entry| entry.category == LogCategory::State)
        .map(|entry| {
            assert_eq!(entry.presentation.importance, LogImportance::Context);
            entry.segments.as_slice()
        })
        .collect()
}

fn permanent_row(name: &str, object_id: ObjectId, suffix: &str) -> [LogSegment; 2] {
    [
        LogSegment::CardName {
            name: name.into(),
            object_id,
        },
        LogSegment::Text(suffix.into()),
    ]
}

fn announce_untargeted(runner: &mut GameRunner, object_id: ObjectId) -> ActionResult {
    runner
        .act(GameAction::CastSpell {
            object_id,
            card_id: runner.state().objects[&object_id].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap()
}

fn settle_spell(runner: &mut GameRunner) -> ActionResult {
    assert_eq!(runner.state().stack.len(), 1);
    for _ in 0..runner.state().players.len() {
        let result = runner.act(GameAction::PassPriority).unwrap();
        assert!(matches!(result.waiting_for, WaitingFor::Priority { .. }));
        if runner.state().stack.is_empty() {
            return result;
        }
    }
    panic!("spell did not resolve after all seats passed priority");
}

fn next_upkeep(runner: &mut GameRunner, mut observe: impl FnMut(&ActionResult)) -> ActionResult {
    let turn = runner.state().turn_number + 1;
    for _ in 0..64 {
        let action = match runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            ref other => panic!("unexpected prompt on the way to upkeep: {other:?}"),
        };
        let result = runner.act(action).unwrap();
        observe(&result);
        if runner.state().turn_number == turn && runner.state().phase == Phase::Upkeep {
            assert!(matches!(result.waiting_for, WaitingFor::Priority { player }
                if player == runner.state().active_player));
            return result;
        }
    }
    panic!("the next turn did not reach upkeep");
}

#[test]
fn regeneration_timeline_reports_consumption_not_shield_creation() {
    let db = CardDatabase::from_integration_fixture_cached().unwrap();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_mana_pool(
        P0,
        vec![
            mana(ManaType::Green),
            mana(ManaType::Green),
            mana(ManaType::Red),
            mana(ManaType::Red),
        ],
    );
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, &db);
    let shield_spell = scenario.add_real_card(P0, "Regenerate", Zone::Hand, &db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, &db);
    let mut runner = scenario.build();

    runner.cast(shield_spell).target_object(bear).commit();
    let shield = settle_spell(&mut runner);
    let bear_obj = &runner.state().objects[&bear];
    // CR 701.19c: creating a shield is not itself regeneration.
    assert!(bear_obj
        .replacement_definitions
        .iter_all()
        .any(|definition| {
            definition.shield_kind == ShieldKind::Regeneration && !definition.is_consumed
        }));
    assert!(!bear_obj.tapped);
    assert!(!shield
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::Regenerated { .. })));
    assert!(shield
        .log_entries
        .iter()
        .flat_map(|entry| &entry.segments)
        .all(|segment| {
            !matches!(segment, LogSegment::Text(text) if text.ends_with(" regenerates"))
        }));

    runner.cast(bolt).target_object(bear).commit();
    let damage = settle_spell(&mut runner);
    let bear_obj = &runner.state().objects[&bear];
    // CR 701.19a + CR 704.5g: the shield replaces lethal damage destruction, clearing damage and tapping the creature.
    assert_eq!(bear_obj.zone, Zone::Battlefield);
    assert_eq!(bear_obj.damage_marked(Reader::Outside), 0);
    assert!(bear_obj.tapped);
    assert_eq!(
        damage
            .events
            .iter()
            .filter(|event| matches!(event,
        GameEvent::Regenerated { object_id } if *object_id == bear))
            .count(),
        1
    );
    let expected = permanent_row("Grizzly Bears", bear, " regenerates");
    assert_eq!(state_rows(&damage), [expected.as_slice()]);
}

#[test]
fn permanent_phasing_timeline_names_host_and_indirect_attachment() {
    let db = CardDatabase::from_integration_fixture_cached().unwrap();
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_mana_pool(P0, vec![mana(ManaType::Blue); 2]);
    scenario.add_real_card(P1, "Island", Zone::Library, &db);
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, &db);
    let equipment = scenario.add_real_card(P0, "Shuko", Zone::Battlefield, &db);
    let ripple = scenario.add_real_card(P0, "Reality Ripple", Zone::Hand, &db);
    let mut runner = scenario.build();
    runner.activate(equipment, 0).target_object(bear).resolve();
    assert_eq!(
        runner.state().objects[&equipment].attached_to,
        Some(bear.into())
    );

    runner.cast(ripple).target_object(bear).commit();
    let phase_out = settle_spell(&mut runner);
    // CR 702.26g: Shuko phases out indirectly with its directly affected host.
    assert!(runner.state().objects[&bear].is_phased_out());
    assert!(runner.state().objects[&equipment].is_phased_out());
    assert_eq!(
        state_rows(&phase_out),
        [
            permanent_row("Grizzly Bears", bear, " phased out").as_slice(),
            permanent_row("Shuko", equipment, " phased out").as_slice(),
        ]
    );

    next_upkeep(&mut runner, |_| {});
    assert_eq!(runner.state().active_player, P1);
    assert!(runner.state().objects[&equipment].is_phased_out());
    let phase_in = next_upkeep(&mut runner, |_| {});
    assert_eq!(runner.state().active_player, P0);
    // CR 702.26a + CR 702.26g: they phase in together at the host controller's untap.
    assert!(runner.state().objects[&bear].is_phased_in());
    assert!(runner.state().objects[&equipment].is_phased_in());
    assert_eq!(
        state_rows(&phase_in),
        [
            permanent_row("Grizzly Bears", bear, " phased in").as_slice(),
            permanent_row("Shuko", equipment, " phased in").as_slice(),
        ]
    );
}

#[test]
fn permanent_phasing_timeline_does_not_backfill_a_later_reveal() {
    let db = CardDatabase::from_integration_fixture_cached().unwrap();
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_mana_pool(P0, vec![mana(ManaType::White); 3]);
    let secret = scenario.add_real_card(P0, "Arbor Elf", Zone::Library, &db);
    let protection = scenario.add_real_card(P0, "Teferi's Protection", Zone::Hand, &db);
    scenario.add_real_card(P1, "Island", Zone::Library, &db);
    let norn = scenario.add_real_card(P1, "Elesh Norn, Grand Cenobite", Zone::Hand, &db);
    let plains: [_; 7] =
        std::array::from_fn(|_| scenario.add_real_card(P1, "Plains", Zone::Battlefield, &db));
    let mut runner = scenario.build();
    // CR 701.40a: manifest Arbor Elf without disclosing the underlying face.
    engine::game::morph::manifest(runner.state_mut(), P0, &mut Vec::new()).unwrap();
    announce_untargeted(&mut runner, protection);
    settle_spell(&mut runner);

    next_upkeep(&mut runner, |_| {});
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    for land in plains {
        runner.activate(land, 0).resolve();
    }
    announce_untargeted(&mut runner, norn);
    settle_spell(&mut runner);
    assert!(runner.state().objects[&secret].face_down);
    assert!(runner.state().objects[&secret].is_phased_out());

    // CR 702.26a + CR 704.5f + CR 708.9: it phases in face down, then dies as a
    // 0/0 under Elesh Norn; only the later graveyard move reveals Arbor Elf.
    let batch = next_upkeep(&mut runner, |_| {});
    let phased = batch
        .events
        .iter()
        .position(|event| {
            matches!(event,
        GameEvent::PermanentPhasedIn { object_id } if *object_id == secret)
        })
        .unwrap();
    let revealed = batch
        .events
        .iter()
        .position(|event| {
            matches!(event,
        GameEvent::ZoneChanged { object_id, from: Some(Zone::Battlefield), to: Zone::Graveyard, .. }
            if *object_id == secret)
        })
        .unwrap();
    assert!(phased < revealed);
    assert_eq!(runner.state().objects[&secret].name, "Arbor Elf");

    let rows: Vec<_> = batch
        .log_entries
        .iter()
        .filter(|row| {
            matches!(
                row.segments.last(), Some(LogSegment::Text(text)) if text.ends_with(" phased in")
            )
        })
        .collect();
    let [row] = rows.as_slice() else {
        panic!("expected one phase-in row across all views: {rows:?}");
    };
    assert_eq!(row.category, LogCategory::State);
    assert_eq!(row.presentation.importance, LogImportance::Context);
    assert_eq!(row.presentation.visibility, LogVisibility::Public);
    assert_eq!(
        row.segments,
        [
            LogSegment::Text("A permanent".into()),
            LogSegment::Text(" phased in".into()),
        ]
    );
}

/// CR 702.26a + CR 704.5f: Grizzly Bears and a manifested card phase in, then die as 0/0s under
/// Elesh Norn in the same action. The Bears were face up all along; the manifested card is
/// revealed only as it dies (CR 708.9).
#[test]
fn phasing_in_names_a_face_up_permanent_that_dies_in_the_same_action() {
    let db = CardDatabase::from_integration_fixture_cached().unwrap();
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_mana_pool(P0, vec![mana(ManaType::White); 3]);
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, &db);
    let secret = scenario.add_real_card(P0, "Arbor Elf", Zone::Library, &db);
    let protection = scenario.add_real_card(P0, "Teferi's Protection", Zone::Hand, &db);
    scenario.add_real_card(P1, "Island", Zone::Library, &db);
    let norn = scenario.add_real_card(P1, "Elesh Norn, Grand Cenobite", Zone::Hand, &db);
    let plains: [_; 7] =
        std::array::from_fn(|_| scenario.add_real_card(P1, "Plains", Zone::Battlefield, &db));
    let mut runner = scenario.build();
    engine::game::morph::manifest(runner.state_mut(), P0, &mut Vec::new()).unwrap();
    announce_untargeted(&mut runner, protection);
    settle_spell(&mut runner);

    next_upkeep(&mut runner, |_| {});
    runner.advance_to_phase(Phase::PreCombatMain);
    for land in plains {
        runner.activate(land, 0).resolve();
    }
    announce_untargeted(&mut runner, norn);
    settle_spell(&mut runner);
    assert!(!runner.state().objects[&bear].face_down);
    assert!(runner.state().objects[&secret].face_down);

    let batch = next_upkeep(&mut runner, |_| {});
    for id in [bear, secret] {
        let phased = batch.events.iter().position(
            |event| matches!(event, GameEvent::PermanentPhasedIn { object_id } if *object_id == id),
        );
        let died = batch.events.iter().position(|event| {
            matches!(event,
                GameEvent::ZoneChanged { object_id, from: Some(Zone::Battlefield), to: Zone::Graveyard, .. }
                    if *object_id == id)
        });
        assert!(
            phased.is_some() && phased < died,
            "one action holds the phasing, then the death: {phased:?} {died:?}"
        );
    }

    let rows: Vec<_> = batch
        .log_entries
        .iter()
        .map(|entry| entry.segments.as_slice())
        .filter(|row| matches!(row.last(), Some(LogSegment::Text(text)) if text == " phased in"))
        .collect();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows.contains(&permanent_row("Grizzly Bears", bear, " phased in").as_slice()));
    let unnamed = [
        LogSegment::Text("A permanent".into()),
        LogSegment::Text(" phased in".into()),
    ];
    assert!(rows.contains(&unnamed.as_slice()));
}

#[test]
fn phasing_timeline_does_not_reuse_a_copy_name_after_its_aura_leaves() {
    let db = CardDatabase::from_integration_fixture_cached().unwrap();
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_mana_pool(P0, vec![mana(ManaType::Blue); 4])
        .with_mana_pool(P1, vec![mana(ManaType::White); 2]);
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, &db);
    let donor = scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, &db);
    let aura = scenario.add_real_card(P0, "Metamorphic Alteration", Zone::Hand, &db);
    let phase = scenario.add_real_card(P0, "Slip Out the Back", Zone::Hand, &db);
    let destroy = scenario.add_real_card(P1, "Disenchant", Zone::Hand, &db);
    let mut runner = scenario.build();
    runner
        .cast(aura)
        .target_object(bear)
        .copy_target(donor)
        .resolve();
    assert_eq!(runner.state().objects[&bear].name, "Llanowar Elves");

    runner.cast(phase).target_object(bear).commit();
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(destroy).target_object(aura).commit();
    assert_eq!(runner.state().stack.len(), 2);
    for seat in [P0, P1] {
        runner.state_mut().auto_pass.insert(
            seat,
            AutoPassMode::UntilStackEmpty {
                initial_stack_len: 2,
                policy: StackResolutionPolicy::Committed,
            },
        );
    }
    let result = runner.act(GameAction::PassPriority).unwrap();
    assert!(runner.state().stack.is_empty());
    // CR 611.3b: Disenchant ends the Aura's copy effect before Slip Out the Back
    // phases out the same permanent in this action; its earlier name is stale.
    let aura_left = result
        .events
        .iter()
        .position(|event| {
            matches!(event,
                GameEvent::ZoneChanged { object_id, to: Zone::Graveyard, .. } if *object_id == aura
            )
        })
        .expect("Disenchant destroys the Aura");
    let phased = result
        .events
        .iter()
        .position(|event| {
            matches!(event,
                GameEvent::PermanentPhasedOut { object_id, .. } if *object_id == bear
            )
        })
        .expect("Slip Out the Back resolves in the same action");
    assert!(aura_left < phased);
    assert_eq!(runner.state().objects[&bear].name, "Grizzly Bears");
    let expected = [
        LogSegment::Text("A permanent".into()),
        LogSegment::Text(" phased out".into()),
    ];
    let phasing_rows: Vec<_> = state_rows(&result)
        .into_iter()
        .filter(|row| matches!(row.last(), Some(LogSegment::Text(text)) if text == " phased out"))
        .collect();
    assert_eq!(phasing_rows, [expected.as_slice()]);
}

#[test]
fn player_phasing_timeline_follows_real_resolution_and_untap() {
    let db = CardDatabase::from_integration_fixture_cached().unwrap();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P1, "Island", Zone::Library, &db);
    // CR 702.26b is permanent-only. No printed card phases out a player;
    // Teferi's Protection is the nearest analogue, but phases out their permanents.
    let spell = scenario
        .add_spell_to_hand(P0, "Player Phasing Test", true)
        .with_ability(Effect::PhaseOut {
            target: TargetFilter::Controller,
            scope: engine::types::ability::EffectScope::Single,
        })
        .id();
    let mut runner = scenario.build();

    announce_untargeted(&mut runner, spell);
    let phase_out = settle_spell(&mut runner);
    assert!(runner.state().players[0].is_phased_out());
    let player = LogSegment::PlayerName {
        name: "Player 1".into(),
        player_id: P0,
    };
    assert_eq!(
        state_rows(&phase_out),
        [[player.clone(), LogSegment::Text(" phased out".into())].as_slice()]
    );

    next_upkeep(&mut runner, |_| {});
    assert_eq!(runner.state().active_player, P1);
    assert!(runner.state().players[0].is_phased_out());
    let phase_in = next_upkeep(&mut runner, |_| {});
    assert_eq!(runner.state().active_player, P0);
    assert!(runner.state().players[0].is_phased_in());
    assert_eq!(
        state_rows(&phase_in),
        [[player, LogSegment::Text(" phased in".into())].as_slice()]
    );
}

#[test]
fn four_player_commander_timeline_census_with_ten_phasing_tokens() {
    let db = CardDatabase::from_integration_fixture_cached().unwrap();
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 4, 42);
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_mana_pool(P0, vec![mana(ManaType::White); 14]);
    let secure = scenario.add_real_card(P0, "Secure the Wastes", Zone::Hand, &db);
    let protection = scenario.add_real_card(P0, "Teferi's Protection", Zone::Hand, &db);
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;
    let mut content = 0;
    let mut boundaries = 0;
    let mut count = |result: &ActionResult| {
        for row in timeline(&result.log_entries).filter(|row| row.turn == turn) {
            match row.presentation.boundary {
                LogBoundary::None => content += 1,
                LogBoundary::Phase | LogBoundary::Turn => boundaries += 1,
            }
        }
    };

    let announce = announce_untargeted(&mut runner, secure);
    assert!(matches!(
        announce.waiting_for,
        WaitingFor::ChooseXValue { player: P0, .. }
    ));
    count(&announce);
    count(&runner.act(GameAction::ChooseX { value: 10 }).unwrap());
    count(&settle_spell(&mut runner));
    // CR 111.1: Secure the Wastes created ten token permanents to phase out in one batch.
    let tokens: Vec<_> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].controller == P0)
        .collect();
    assert_eq!(tokens.len(), 10);
    assert!(tokens.iter().all(|id| runner.state().objects[id].is_token));

    count(&announce_untargeted(&mut runner, protection));
    let phase_out = settle_spell(&mut runner);
    count(&phase_out);
    let transitions = phase_out
        .events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::PermanentPhasedOut {
                    indirect: false,
                    ..
                }
            )
        })
        .count();
    let rows = state_rows(&phase_out);

    let next = next_upkeep(&mut runner, count);
    println!(
        "Commander Timeline census: {content} content rows, {boundaries} boundary rows; \
         one batch: {transitions} phase-out transitions, {} Timeline phasing rows",
        rows.len()
    );
    assert_eq!(runner.state().active_player, P1);
    assert!(next.events.iter().any(|event| matches!(event,
        GameEvent::TurnStarted { player_id: P1, turn_number } if *turn_number == turn + 1)));
    assert_eq!(transitions, 10);
    assert_eq!(
        rows.len(),
        10,
        "exactly ten Timeline rows in one apply batch"
    );
    for id in tokens {
        let token = &runner.state().objects[&id];
        assert!(token.is_phased_out());
        let expected = permanent_row(&token.name, id, " phased out");
        assert!(rows.contains(&expected.as_slice()));
    }
    // CR 508.8: no attackers, so two combat steps are skipped. The scripted turn from
    // first main has two spell casts, ten token rows, ten phasing rows and six phase boundaries.
    assert_eq!((content, boundaries), (22, 6));
}
