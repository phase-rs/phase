//! Printed chooser-local instructions resolve through public game actions.
use engine::database::synthesis::synthesize_planechase;
use engine::game::deck_loading::create_planar_deck_card;
use engine::game::engine::apply;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::planechase::{active_plane, restamp_planar_objects_to_controller, PlanarDieFace};
use engine::game::printed_cards::snapshot_object_face;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::transform::transform_permanent;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{ContinuousModification, Duration, TargetFilter};
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::card::LayoutKind;
use engine::types::card_type::{CardType, CoreType};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastPaymentMode, GameRng, PersistedGameState, PersistedRestoreFinalization, StackEntryKind,
    WaitingFor, ZoneOpponentChooserPurpose,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::json;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);
const DREDGE: &str = "Each opponent chooses a creature card in their graveyard. Put those cards onto the battlefield under your control.";
const SANS: &str = "wHeN YoU pLAnESWalK tO tHIs pLAnE, eACh pLAyER cHoOSeS a nOnBlACk cREaTuRE tHEy cONtrOl. dEsTRoy tHOsE cREatUReS.\nwHeNEveR cHoAS EnSUEs, pERfoRm tHe foLLowiNG pROceSs X tiMEs, wHErE X iS tHe nUmBEr oF tImeS yOU'vE roLLeD tHe PlaNAr diE tHIs tuRN. eAcH oPPonENt LOseS 3 LiFE uNLeSs tHAt pLAyEr sAcRiFicEs A nOnLaND pErManENt OR diSCaRds a cArD.";

fn sorted(ids: &[ObjectId]) -> Vec<ObjectId> {
    let mut ids = ids.to_vec();
    ids.sort();
    ids
}

fn assert_prompt(
    wait: &WaitingFor,
    seat: PlayerId,
    pool: &[ObjectId],
    previous: &[(PlayerId, ObjectId)],
) {
    let previous: Vec<_> = previous
        .iter()
        .map(|&(player, id)| (player, Some(id)))
        .collect();
    assert_choice_prompt(wait, seat, pool, false, &previous);
}

fn assert_choice_prompt(
    wait: &WaitingFor,
    seat: PlayerId,
    pool: &[ObjectId],
    optional: bool,
    previous: &[(PlayerId, Option<ObjectId>)],
) {
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        count,
        up_to,
        prior_choices,
        ..
    } = wait
    else {
        panic!("expected a selection, got {wait:?}");
    };
    assert_eq!(*player, seat);
    assert_eq!(sorted(cards), sorted(pool));
    assert_eq!((*count, *up_to), (1, optional));
    let rows = json!(prior_choices);
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), previous.len());
    for (row, (player, id)) in rows.iter().zip(previous) {
        assert_eq!(row["player"], json!(player));
        match id {
            Some(id) => assert_eq!(row["chosen"]["id"], json!(id)),
            None => assert!(row["chosen"].is_null()),
        }
    }
}

fn assert_batch(events: &[GameEvent], from: Zone, to: Zone, ids: &[ObjectId]) {
    let mut moves = Vec::new();
    for event in events {
        if let GameEvent::ZoneChanged {
            object_id,
            from: Some(origin),
            to: dest,
            record,
            ..
        } = event
        {
            if *origin != from || *dest != to {
                continue;
            }
            moves.push(*object_id);
            let peers = if to == Zone::Battlefield {
                &record.co_entered
            } else {
                &record.co_departed
            };
            let expected: Vec<_> = ids.iter().copied().filter(|id| id != object_id).collect();
            assert_eq!(sorted(peers), sorted(&expected));
        }
    }
    assert_eq!(sorted(&moves), sorted(ids));
}

fn assert_done(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().resolution_stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn dredge_game(
    mut scenario: GameScenario,
    active: PlayerId,
    seats: &[PlayerId],
    order: &[PlayerId],
    team: bool,
) {
    scenario.at_phase(Phase::PreCombatMain);
    if active != P0 {
        scenario.add_artifact_from_oracle(
            P0,
            "Vedalken Orrery",
            "You may cast spells as though they had flash.",
        );
    }
    scenario.with_mana_pool(
        P0,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Dredge the Mire", false, DREDGE)
        .with_mana_cost(ManaCost::Cost {
            generic: 3,
            shards: vec![ManaCostShard::Black],
        })
        .id();
    let mut pools = std::collections::HashMap::new();
    let mut untouched = Vec::new();
    for &seat in seats {
        let pool = [0, 1].map(|i| {
            scenario
                .add_creature_to_graveyard(seat, &format!("Grave {} candidate {i}", seat.0), 2, 2)
                .id()
        });
        untouched.push(scenario.add_land_to_graveyard(seat, "Land").id());
        pools.insert(seat, pool);
        untouched.push(pool[0]);
        if !order.contains(&seat) {
            untouched.push(pool[1]);
        }
    }
    let mut r = scenario.build();
    r.state_mut().active_player = active;
    let card_id = r.state().objects[&spell].card_id;
    r.act(GameAction::CastSpell {
        object_id: spell,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    if matches!(r.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        r.act(GameAction::PassPriority).unwrap();
    }
    assert_eq!(r.state().stack.last().unwrap().source_id, spell);
    assert_eq!(r.state().objects[&spell].zone, Zone::Stack);
    let mut events = Vec::new();
    for _ in 0..8 {
        if r.state().stack.is_empty()
            || !matches!(r.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        events.extend(r.pass_holding_team().unwrap());
    }
    if team {
        assert!(
            matches!(&r.state().waiting_for, WaitingFor::ChooseFromZoneOpponentChooser {
            player, candidates, purpose: ZoneOpponentChooserPurpose::PerPlayerChoiceOrder, .. }
            if *player == P2 && candidates == &[P2,P3])
        );
        r.act(GameAction::ChooseZoneOpponentChooser { opponent: order[0] })
            .unwrap();
    }
    let mut previous = Vec::new();
    for (i, &seat) in order.iter().enumerate() {
        let pool = pools[&seat];
        assert_prompt(&r.state().waiting_for, seat, &pool, &previous);
        let view = filter_state_for_viewer(r.state(), seat);
        assert_prompt(&view.waiting_for, seat, &pool, &previous);
        for &s in order {
            assert_eq!(r.state().objects[&pools[&s][1]].zone, Zone::Graveyard);
        }
        let result = r
            .act(GameAction::SelectCards {
                cards: vec![pool[1]],
            })
            .unwrap();
        previous.push((seat, pool[1]));
        if let Some(&next) = order.get(i + 1) {
            assert_prompt(&result.waiting_for, next, &pools[&next], &previous);
        }
        events.extend(result.events);
    }
    let ids: Vec<_> = previous.iter().map(|(_, id)| *id).collect();
    assert_batch(&events, Zone::Graveyard, Zone::Battlefield, &ids);
    for (seat, id) in previous {
        let object = &r.state().objects[&id];
        assert_eq!(
            (object.owner, object.controller, object.zone),
            (seat, P0, Zone::Battlefield)
        );
    }
    for id in untouched {
        assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
    }
    assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
    assert_done(&r);
}

#[test]
fn dredge_the_mire_returns_public_choices_together_in_turn_order() {
    for (active, order) in [(P0, [P1, P2]), (P2, [P2, P1])] {
        dredge_game(
            GameScenario::new_n_player(3, 42),
            active,
            &[P0, P1, P2],
            &order,
            false,
        );
    }
}

#[test]
fn dredge_the_mire_skips_empty_opponents_and_resolves_with_no_choices() {
    dredge_game(
        GameScenario::new_n_player(3, 42),
        P0,
        &[P0, P2],
        &[P2],
        false,
    );
    dredge_game(GameScenario::new_n_player(3, 42), P0, &[P0], &[], false);
}

#[test]
fn dredge_the_mire_opponents_elect_their_choice_order() {
    dredge_game(
        GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42),
        P0,
        &[P0, P1, P2, P3],
        &[P3, P2],
        true,
    );
}

fn riches_board(seats: &[PlayerId]) -> (GameScenario, ObjectId, Vec<ObjectId>, Vec<ObjectId>) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in [P0, P1, P2] {
        scenario.with_library_top(seat, &["Island"]);
    }
    scenario.with_mana_pool(
        P0,
        (0..7)
            .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
            .collect(),
    );
    let db = crate::support::shared_card_db().unwrap();
    let spell = scenario.add_real_card(P0, "Rags", Zone::Graveyard, db);
    if seats.contains(&P0) {
        scenario.add_creature(P0, "First caster creature", 2, 2);
        scenario.add_creature(P0, "Second caster creature", 2, 2);
    }
    let first = if seats.contains(&P1) {
        vec![
            scenario.add_creature(P1, "Other creature", 2, 2).id(),
            scenario.add_creature(P1, "Second creature", 2, 2).id(),
        ]
    } else {
        vec![]
    };
    let second = if seats.contains(&P2) {
        vec![scenario.add_creature(P2, "Only creature", 2, 2).id()]
    } else {
        vec![]
    };
    (scenario, spell, first, second)
}

fn resolve_riches(runner: &mut GameRunner, spell: ObjectId) {
    // CR 115.10a + CR 608.2d: Riches has no targets. Opponents choose creatures during resolution.
    let cast = runner.cast(spell).modal_back_face(true).commit();
    assert_eq!(cast.state().objects[&spell].name, "Riches");
    let ability = cast.state().stack.last().unwrap().ability().unwrap();
    assert!(ability.targets.is_empty());
    cast.resolve();
}

fn assert_riches_finished(runner: &GameRunner, spell: ObjectId, taken: &[ObjectId]) {
    assert_done(runner);
    // CR 702.127a: aftermath exiles the spell after resolution.
    assert_eq!(runner.state().objects[&spell].zone, Zone::Exile);
    for id in taken {
        let object = &runner.state().objects[id];
        assert_eq!((object.zone, object.controller), (Zone::Battlefield, P0));
    }
}

#[test]
fn riches_takes_the_hexproof_creature_and_the_other_pick_together() {
    let (mut scenario, spell, _, _) = riches_board(&[]);
    let db = crate::support::shared_card_db().unwrap();
    let zidane = scenario.add_real_card(P2, "Zidane, Tantalus Thief", Zone::Battlefield, db);
    // CR 603.10d: Each opponent's loss triggers an ability that retains its event observation.
    let other = scenario.add_real_card(P1, "Zidane, Tantalus Thief", Zone::Battlefield, db);
    let scout = scenario.add_real_card(P1, "Gladecover Scout", Zone::Battlefield, db);
    let mut runner = scenario.build();
    resolve_riches(&mut runner, spell);
    assert_prompt(&runner.state().waiting_for, P1, &[other, scout], &[]);
    // CR 101.4 + CR 702.11b: hexproof does not prevent a choice, and both
    // opponents choose before either creature changes control.
    let before = runner
        .act(GameAction::SelectCards { cards: vec![scout] })
        .unwrap();
    assert_prompt(&before.waiting_for, P2, &[zidane], &[(P1, scout)]);
    assert!(!before
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::ControllerChanged { .. })));
    assert_eq!(runner.state().objects[&scout].controller, P1);
    assert_eq!(runner.state().objects[&zidane].controller, P2);

    let after = runner
        .act(GameAction::SelectCards {
            cards: vec![zidane],
        })
        .unwrap();
    let changes: Vec<_> = after
        .events
        .iter()
        .filter_map(|event| match event {
            GameEvent::ControllerChanged {
                object_id,
                old_controller,
                new_controller,
                evidence,
            } => {
                // CR 603.10d + CR 608.2e: Both events see the same pre-transfer controller.
                let observation = runner
                    .state()
                    .control_change_observation(*evidence)
                    .unwrap();
                let watcher = observation
                    .watchers
                    .iter()
                    .find(|watcher| watcher.identity.reference.object_id == zidane)
                    .unwrap();
                assert_eq!(watcher.lki.controller, P2);
                Some((*object_id, *old_controller, *new_controller))
            }
            _ => None,
        })
        .collect();
    assert_eq!(changes.len(), 2);
    assert!(changes.contains(&(scout, P1, P0)));
    assert!(changes.contains(&(zidane, P2, P0)));
    runner.advance_until_stack_empty();
    assert_riches_finished(&runner, spell, &[scout, zidane]);
    assert_eq!(runner.state().objects[&other].controller, P1);
}

#[test]
fn riches_can_be_cast_without_a_creature_its_caster_controls() {
    let (scenario, spell, first, second) = riches_board(&[P1, P2]);
    let mut runner = scenario.build();
    resolve_riches(&mut runner, spell);
    assert_prompt(&runner.state().waiting_for, P1, &first, &[]);
    runner
        .act(GameAction::SelectCards {
            cards: vec![first[0]],
        })
        .unwrap();
    assert_prompt(&runner.state().waiting_for, P2, &second, &[(P1, first[0])]);
    runner
        .act(GameAction::SelectCards {
            cards: second.clone(),
        })
        .unwrap();
    assert_riches_finished(&runner, spell, &[first[0], second[0]]);
}

#[test]
fn riches_skips_empty_opponents_and_resolves_when_every_pool_is_empty() {
    for seats in [&[P0, P2][..], &[P0][..]] {
        let (scenario, spell, _, second) = riches_board(seats);
        let mut runner = scenario.build();
        let caster_creatures: Vec<_> = runner
            .state()
            .battlefield
            .iter()
            .copied()
            .filter(|id| runner.state().objects[id].controller == P0)
            .collect();
        resolve_riches(&mut runner, spell);
        // CR 608.2d: an opponent with no legal option makes no choice.
        if seats.contains(&P2) {
            assert_prompt(&runner.state().waiting_for, P2, &second, &[]);
            runner
                .act(GameAction::SelectCards {
                    cards: second.clone(),
                })
                .unwrap();
        }
        let still_controlled = [caster_creatures, second].concat();
        assert_riches_finished(&runner, spell, &still_controlled);
    }
}

#[test]
fn riches_control_survives_cleanup_until_the_casters_next_turn() {
    let (scenario, spell, first, second) = riches_board(&[P0, P1, P2]);
    let mut runner = scenario.build();
    let db = crate::support::shared_card_db().unwrap();
    let riches = db.get_face_by_name("Riches").unwrap();
    let parsed = phase_parser::parser::oracle::parse_oracle_text(
        riches.oracle_text.as_deref().unwrap(),
        &riches.name,
        &["Aftermath".into()],
        &["Sorcery".into()],
        &[],
    );
    runner
        .state_mut()
        .objects
        .get_mut(&spell)
        .unwrap()
        .back_face
        .as_mut()
        .unwrap()
        .abilities = parsed.abilities;
    resolve_riches(&mut runner, spell);
    assert_prompt(&runner.state().waiting_for, P1, &first, &[]);
    runner
        .act(GameAction::SelectCards {
            cards: vec![first[1]],
        })
        .unwrap();
    assert_prompt(&runner.state().waiting_for, P2, &second, &[(P1, first[1])]);
    runner
        .act(GameAction::SelectCards {
            cards: second.clone(),
        })
        .unwrap();
    let taken = [first[1], second[0]];
    assert_riches_finished(&runner, spell, &taken);
    // CR 611.2a + CR 514.2: neither control effect expires at cleanup.
    let next_turn = runner.state().turn_number + 3;
    for _ in 0..120 {
        if runner.state().turn_number == next_turn {
            break;
        }
        match runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).unwrap();
            }
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().unwrap();
            }
            ref wait => panic!("unexpected turn-advance prompt: {wait:?}"),
        }
    }
    assert_eq!(runner.state().turn_number, next_turn);
    assert_eq!(runner.state().active_player, P0);
    assert_riches_finished(&runner, spell, &taken);
}

#[test]
fn riches_asks_the_active_opponent_first_when_cast_with_flash_permission() {
    let (mut scenario, spell, first, second) = riches_board(&[P0, P1, P2]);
    scenario.add_artifact_from_oracle(
        P0,
        "Vedalken Orrery",
        "You may cast spells as though they had flash.",
    );
    let mut runner = scenario.build();
    runner.state_mut().active_player = P2;
    // CR 702.8a + CR 101.4: P0 has priority on P2's turn; P2 chooses first.
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    resolve_riches(&mut runner, spell);
    assert_prompt(&runner.state().waiting_for, P2, &second, &[]);
    runner
        .act(GameAction::SelectCards {
            cards: second.clone(),
        })
        .unwrap();
    assert_prompt(&runner.state().waiting_for, P1, &first, &[(P2, second[0])]);
    runner
        .act(GameAction::SelectCards {
            cards: vec![first[0]],
        })
        .unwrap();
    assert_riches_finished(&runner, spell, &[first[0], second[0]]);
}

#[test]
fn riches_keeps_the_first_pick_across_a_save() {
    let (scenario, spell, first, second) = riches_board(&[P0, P1, P2]);
    let mut runner = scenario.build();
    resolve_riches(&mut runner, spell);
    assert_prompt(&runner.state().waiting_for, P1, &first, &[]);
    runner
        .act(GameAction::SelectCards {
            cards: vec![first[1]],
        })
        .unwrap();
    assert_prompt(&runner.state().waiting_for, P2, &second, &[(P1, first[1])]);
    let saved = serde_json::to_vec(&PersistedGameState::capture(runner.state().clone())).unwrap();
    let state = serde_json::from_slice::<PersistedGameState>(&saved)
        .unwrap()
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .unwrap()
        .finalize_after_rehydration(|_| Ok(()))
        .unwrap();
    let mut restored = GameRunner::from_state(state);
    let view = filter_state_for_viewer(restored.state(), P2);
    assert_prompt(&view.waiting_for, P2, &second, &[(P1, first[1])]);
    assert_eq!(restored.state().objects[&first[1]].controller, P1);
    restored
        .act(GameAction::SelectCards {
            cards: second.clone(),
        })
        .unwrap();
    assert_riches_finished(&restored, spell, &[first[1], second[0]]);
}

#[test]
fn malformed_local_choice_cannot_return_a_previously_milled_creature() {
    // Only the nominal varies. Both choices occupy the final pair after a real
    // mill and draw, so the valid control must open the opponent's prompt.
    let targeted = DREDGE.replace("a creature", "a target creature");
    for (choice, valid) in [(DREDGE, true), (targeted.as_str(), false)] {
        let mut s = GameScenario::new_n_player(3, 42);
        s.at_phase(Phase::PreCombatMain);
        let draw = s.add_card_to_library_top(P0, "Independent draw");
        let stale = s.add_creature_to_library_top(P0, "Earlier mill", 2, 2).id();
        let eligible = s
            .add_creature_to_graveyard(P1, "Opponent creature", 2, 2)
            .id();
        let text = format!("Mill a card. Draw a card. {choice}");
        let spell = s
            .add_spell_to_hand_from_oracle(P0, "Choice after mill and draw", false, &text)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut r = s.build();
        let card_id = r.state().objects[&spell].card_id;
        r.act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
        r.resolve_top();
        if valid {
            assert_prompt(&r.state().waiting_for, P1, &[eligible], &[]);
            pick(&mut r, P1, Some(eligible));
            assert_eq!(r.state().objects[&eligible].zone, Zone::Battlefield);
            assert_eq!(r.state().objects[&eligible].controller, P0);
        } else {
            assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
            assert_eq!(r.state().objects[&eligible].zone, Zone::Graveyard);
        }
        assert_done(&r);
        for id in [stale, spell] {
            assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
        }
        assert_eq!(r.state().objects[&draw].zone, Zone::Hand);
    }
}

#[test]
fn planeswalking_to_sans_mercy_destroys_the_three_chosen_creatures_together() {
    let mut s = GameScenario::new_with_format(FormatConfig::planechase(), 3, 42);
    s.at_phase(Phase::PreCombatMain);
    let seats = [P0, P1, P2];
    let unchosen = seats.map(|p| {
        s.add_creature(p, "Sibling", 2, 2)
            .with_color(vec![ManaColor::Red])
            .id()
    });
    let black = seats.map(|p| {
        s.add_creature(p, "Black and green", 2, 2)
            .with_color(vec![ManaColor::Black, ManaColor::Green])
            .id()
    });
    let borrowed = s
        .add_creature(P1, "Borrowed", 2, 2)
        .with_color(vec![ManaColor::Green])
        .id();
    let colorless = s.add_creature(P1, "Colorless", 2, 2).id();
    let last = s
        .add_creature(P2, "Last", 2, 2)
        .with_color(vec![ManaColor::White])
        .id();
    let selected = [borrowed, colorless, last];
    let mut r = s.build();
    let state = r.state_mut();
    state.add_transient_continuous_effect(
        borrowed,
        P0,
        Duration::Permanent,
        TargetFilter::SpecificObject { id: borrowed },
        vec![ContinuousModification::ChangeController],
        None,
    );
    engine::game::layers::mark_layers_full(state);
    engine::game::layers::evaluate_layers(state);
    let mut front = CardFace {
        name: "Departure".into(),
        card_type: CardType {
            core_types: vec![CoreType::Plane],
            ..Default::default()
        },
        ..Default::default()
    };
    synthesize_planechase(&mut front);
    let origin = create_planar_deck_card(state, &front, P0);
    state.planar_deck.retain(|id| *id != origin);
    state.objects.get_mut(&origin).unwrap().face_down = false;
    state.command_zone.push_back(origin);
    state.planar_controller = Some(P0);
    let parsed = phase_parser::parser::oracle::parse_oracle_text(
        SANS,
        "sAnS mERcY",
        &[],
        &["pLAnE".into()],
        &["sECreT".into(), "LaIR".into()],
    );
    let mut face = CardFace {
        name: "sAnS mERcY".into(),
        card_type: front.card_type.clone(),
        triggers: parsed.triggers,
        ..Default::default()
    };
    synthesize_planechase(&mut face);
    let dest = create_planar_deck_card(state, &face, P0);
    restamp_planar_objects_to_controller(state);
    state.rng = GameRng::seed_from_u64(6);
    let roll = r.act(GameAction::RollPlanarDie).unwrap();
    assert!(roll.events.iter().any(|e| matches!(
        e,
        GameEvent::PlanarDieRolled {
            face: PlanarDieFace::Planeswalk,
            ..
        }
    )));
    let mut events = roll.events;
    for _ in 0..12 {
        if active_plane(r.state()) == Some(dest) {
            break;
        }
        events.extend(r.pass_holding_team().unwrap());
    }
    let movements: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::Planeswalked {
                player_id,
                from,
                to,
            } => Some((*player_id, *from, *to)),
            _ => None,
        })
        .collect();
    assert_eq!(movements, [(P0, Some(origin), Some(dest))]);
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(r.state().stack.len(), 1, "one arrival for one planeswalk");
    let StackEntryKind::TriggeredAbility {
        source_id,
        description,
        ..
    } = &r.state().stack[0].kind
    else {
        panic!("expected the destination plane's arrival trigger");
    };
    assert_eq!(*source_id, dest);
    assert_eq!(description.as_deref(), SANS.lines().next());
    for _ in 0..8 {
        if !matches!(r.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        events.extend(r.pass_holding_team().unwrap());
    }
    assert!(
        matches!(r.state().waiting_for, WaitingFor::ChooseFromZoneChoice {source_id,..} if source_id == dest)
    );
    let mut prior = vec![];
    for (i, seat) in seats.into_iter().enumerate() {
        assert_prompt(
            &r.state().waiting_for,
            seat,
            &[selected[i], unchosen[i]],
            &prior,
        );
        for id in selected {
            assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
        }
        events.extend(
            r.act(GameAction::SelectCards {
                cards: vec![selected[i]],
            })
            .unwrap()
            .events,
        );
        prior.push((seat, selected[i]));
    }
    assert_batch(&events, Zone::Battlefield, Zone::Graveyard, &selected);
    for (id, owner) in selected.into_iter().zip([P1, P1, P2]) {
        assert!(r.state().players[usize::from(owner.0)]
            .graveyard
            .contains(&id));
    }
    for id in unchosen.into_iter().chain(black) {
        assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
    }
    assert_eq!(active_plane(r.state()), Some(dest));
    assert_done(&r);
}

const HORUS: &str = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)\nI — For each opponent, gain control of up to one target nonlegendary creature that player controls for as long as this Saga remains on the battlefield.\nII — Draw a card for each creature you control but don't own.\nIII — Starting with you, each player chooses a creature. Destroy each creature chosen this way.";
const YANGCHEN: &str = "(As this Saga enters and after your draw step, add a lore counter.)\nI — Starting with you, each player chooses up to one permanent with mana value 3 or greater from among permanents your opponents control. Exile those permanents.\nII — You may have target opponent draw three cards. If you do, draw three cards.\nIII — Exile this Saga, then return it to the battlefield transformed under your control.";
const AVATAR: &str = "Flying\nWhenever you cast your second spell each turn, airbend up to one other target nonland permanent. (Exile it. While it's exiled, its owner may cast it for {2} rather than its mana cost.)";

fn saga(s: &mut GameScenario, owner: PlayerId, text: &str, hand: bool) -> ObjectId {
    let horus = text == HORUS;
    let name = if horus {
        "The Horus Heresy"
    } else {
        "The Legend of Yangchen"
    };
    let mut card = if hand {
        s.add_enchantment_to_hand_from_oracle(owner, name, "")
    } else {
        s.add_enchantment_from_oracle(owner, name, "")
    };
    card.with_subtypes(vec!["Saga"]).from_oracle_text(text);
    card.with_mana_cost(ManaCost::Cost {
        generic: 3,
        shards: if horus {
            vec![
                ManaCostShard::Blue,
                ManaCostShard::Black,
                ManaCostShard::Red,
            ]
        } else {
            vec![ManaCostShard::White; 2]
        },
    });
    let id = card.id();
    if horus {
        s.with_counter(id, CounterType::Lore, 2);
    }
    id
}

fn start_chapter(r: &mut GameRunner, saga: ObjectId, lore: u32) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..12 {
        if r.state().stack.last().is_some_and(|entry| matches!(&entry.kind, StackEntryKind::TriggeredAbility { source_id, ability,.. } if *source_id == saga && ability.targets.is_empty())) { break; }
        events.extend(r.pass_holding_team().unwrap());
    }
    assert_eq!(r.state().stack.len(), 1);
    assert!(
        matches!(&r.state().stack[0].kind, StackEntryKind::TriggeredAbility {source_id, ability,..} if *source_id == saga && ability.targets.is_empty())
    );
    assert_eq!(
        r.state().objects[&saga]
            .counters(Reader::Outside)
            .get(&CounterType::Lore)
            .copied(),
        Some(lore)
    );
    assert!(events.iter().any(|e| matches!(e, GameEvent::CounterAdded { object_id, counter_type: CounterType::Lore, .. } if *object_id == saga)));
    for _ in 0..8 {
        if r.state().stack.is_empty()
            || !matches!(r.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        events.extend(r.pass_holding_team().unwrap());
    }
    events
}

fn check_shared_prompt(
    r: &GameRunner,
    seat: PlayerId,
    pool: &[ObjectId],
    optional: bool,
    prior: &[(PlayerId, Option<ObjectId>)],
) {
    assert_choice_prompt(&r.state().waiting_for, seat, pool, optional, prior);
    let view = filter_state_for_viewer(r.state(), if seat == P0 { P1 } else { P0 });
    assert_choice_prompt(
        &view.waiting_for,
        seat,
        &vec![ObjectId(0); pool.len()],
        optional,
        prior,
    );
}

fn pick(r: &mut GameRunner, seat: PlayerId, id: Option<ObjectId>) -> Vec<GameEvent> {
    apply(
        r.state_mut(),
        seat,
        GameAction::SelectCards {
            cards: id.into_iter().collect(),
        },
    )
    .unwrap()
    .events
}

#[test]
fn horus_chapter_three_repeated_creature_is_destroyed_once_before_saga_sacrifice() {
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::Draw);
    let source = saga(&mut s, P0, HORUS, false);
    let a = s
        .add_creature(P2, "Shrouded creature", 2, 2)
        .with_keyword(Keyword::Shroud)
        .id();
    let b = s.add_creature(P0, "Second creature", 2, 2).id();
    let survivor = s.add_creature(P1, "Unchosen", 2, 2).id();
    let phased = s.add_creature(P0, "Phased out", 2, 2).id();
    let mut r = s.build();
    engine::game::phasing::phase_out_object(
        r.state_mut(),
        phased,
        engine::game::game_object::PhaseOutCause::Directly,
        &mut vec![],
    );
    let mut events = start_chapter(&mut r, source, 3);
    let pool = [a, b, survivor];
    let mut prior = Vec::new();
    for (actor, cards) in [
        (P1, vec![a]),
        (P0, vec![]),
        (P0, vec![source]),
        (P0, vec![a, a]),
    ] {
        assert!(apply(r.state_mut(), actor, GameAction::SelectCards { cards }).is_err());
        check_shared_prompt(&r, P0, &pool, false, &prior);
    }
    for (seat, id) in [(P0, a), (P1, a), (P2, b)] {
        check_shared_prompt(&r, seat, &pool, false, &prior);
        for id in pool {
            assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
        }
        events.extend(pick(&mut r, seat, Some(id)));
        prior.push((seat, Some(id)));
    }
    let (batch, sacrifice)=events.split_at(events.iter().position(|event| matches!(event, GameEvent::ZoneChanged{object_id,to:Zone::Graveyard,..} if *object_id == source)).expect("final chapter saga sacrifice"));
    assert_batch(batch, Zone::Battlefield, Zone::Graveyard, &[a, b]);
    assert_batch(sacrifice, Zone::Battlefield, Zone::Graveyard, &[source]);
    for id in [a, b, source] {
        assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
    }
    for id in [survivor, phased] {
        assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
    }
    assert_done(&r);
}

#[test]
fn shared_chapters_skip_empty_pools_and_yangchen_accepts_all_declines() {
    for (horus, eligible) in [(true, false), (false, false), (false, true)] {
        let mut s = GameScenario::new_n_player(3, 42);
        s.at_phase(Phase::Draw);
        // The extra instruction seeds a real prior set in this resolution.
        let with_mill = YANGCHEN.replacen("I — ", "I — Mill a card. ", 1);
        let (text, stale) = match (horus, eligible) {
            (true, _) => (HORUS, None),
            (false, false) => (YANGCHEN, None),
            (false, true) => (
                with_mill.as_str(),
                Some(s.add_card_to_library_top(P0, "Earlier mill")),
            ),
        };
        let source = saga(&mut s, P0, text, false);
        let decoy = s
            .add_artifact_from_oracle(P0, "Own high mana value", "")
            .with_mana_cost(ManaCost::generic(4))
            .id();
        let candidate = eligible.then(|| {
            s.add_artifact_from_oracle(P1, "Opposing artifact", "")
                .with_mana_cost(ManaCost::generic(4))
                .id()
        });
        let mut r = s.build();
        if !horus {
            install_avatar_face(&mut r, &[source]);
        }
        let mut events = start_chapter(&mut r, source, if horus { 3 } else { 1 });
        if let (Some(id), Some(stale)) = (candidate, stale) {
            let earlier = r
                .state()
                .chain_tracked_set_id
                .expect("earlier mill bound its set");
            assert_eq!(r.state().tracked_object_sets[&earlier], [stale]);
            check_shared_prompt(&r, P0, &[id], true, &[]);
            events.extend(pick(&mut r, P0, None));
            let fresh = r
                .state()
                .chain_tracked_set_id
                .expect("first decline bound a set");
            assert_ne!(fresh, earlier);
            let mut prior = vec![(P0, None)];
            for seat in [P1, P2] {
                assert_eq!(r.state().chain_tracked_set_id, Some(fresh));
                assert!(r.state().tracked_object_sets[&fresh].is_empty());
                check_shared_prompt(&r, seat, &[id], true, &prior);
                events.extend(pick(&mut r, seat, None));
                prior.push((seat, None));
            }
            // ChangeZoneAll consumes the set it reads, even if there is nothing to exile.
            assert!(!r.state().tracked_object_sets.contains_key(&fresh));
            assert_eq!(r.state().tracked_object_sets[&earlier], [stale]);
            assert_eq!(r.state().objects[&stale].zone, Zone::Graveyard);
            assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
        }
        assert_batch(&events, Zone::Battlefield, Zone::Exile, &[]);
        assert_eq!(
            r.state().objects[&source].zone,
            if horus {
                Zone::Graveyard
            } else {
                Zone::Battlefield
            }
        );
        assert_eq!(r.state().objects[&decoy].zone, Zone::Battlefield);
        assert_done(&r);
    }
}

fn settle(r: &mut GameRunner) {
    r.state_mut().layers_dirty.mark_full();
    evaluate_layers(r.state_mut());
}

fn install_other_face(r: &mut GameRunner, front: ObjectId, donor: ObjectId, layout: LayoutKind) {
    let mut back = snapshot_object_face(&r.state().objects[&donor]);
    back.layout_kind = Some(layout);
    r.state_mut().objects.get_mut(&front).unwrap().back_face = Some(back);
}

fn install_avatar_face(r: &mut GameRunner, fronts: &[ObjectId]) {
    let mut faces = GameScenario::new();
    let avatar = faces
        .add_creature(P0, "Avatar Yangchen", 4, 5)
        .as_legendary()
        .with_subtypes(vec!["Avatar"])
        .from_oracle_text(AVATAR)
        .id();
    let mut back = snapshot_object_face(&faces.build().state().objects[&avatar]);
    back.layout_kind = Some(LayoutKind::Transform);
    for front in fronts {
        r.state_mut().objects.get_mut(front).unwrap().back_face = Some(back.clone());
    }
}

#[test]
fn yangchen_chapter_one_starts_with_controller_and_exiles_distinct_opposing_permanents() {
    let mut s = GameScenario::new_n_player(4, 42);
    s.at_phase(Phase::PreCombatMain);
    s.add_artifact_from_oracle(
        P0,
        "Vedalken Orrery",
        "You may cast spells as though they had flash.",
    );
    s.with_mana_pool(
        P0,
        (0..5)
            .map(|_| ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]))
            .collect(),
    );
    let source = saga(&mut s, P0, YANGCHEN, true);
    let physical = saga(&mut s, P2, YANGCHEN, false);
    let a = s
        .add_artifact_from_oracle(P0, "Stolen artifact", "")
        .controlled_by(P3)
        .with_mana_cost(ManaCost::generic(3))
        .with_keyword(Keyword::Shroud)
        .id();
    let survivor = s
        .add_creature(P1, "Opposing four", 2, 2)
        .with_mana_cost(ManaCost::generic(4))
        .id();
    let own = s
        .add_creature(P3, "Stolen by chapter controller", 2, 2)
        .controlled_by(P0)
        .with_mana_cost(ManaCost::generic(4))
        .id();
    let low = s
        .add_creature(P2, "Opposing two", 2, 2)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let mut r = s.build();
    install_avatar_face(&mut r, &[source, physical]);
    assert_eq!(r.state().objects[&physical].effective_mana_value(), 5);
    transform_permanent(r.state_mut(), physical, &mut vec![]).unwrap();
    settle(&mut r);
    let avatar = &r.state().objects[&physical];
    assert_eq!(
        (
            &*avatar.name,
            avatar.mana_cost.mana_value(),
            avatar.effective_mana_value()
        ),
        ("Avatar Yangchen", 0, 5)
    );
    r.state_mut().active_player = P2;
    let card_id = r.state().objects[&source].card_id;
    r.act(GameAction::CastSpell {
        object_id: source,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    if matches!(r.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        r.act(GameAction::PassPriority).unwrap();
    }
    let mut events = start_chapter(&mut r, source, 1);
    let pool = [a, survivor, physical];
    let mut prior = Vec::new();
    for (seat, id) in [
        (P0, Some(a)),
        (P1, None),
        (P2, Some(a)),
        (P3, Some(physical)),
    ] {
        check_shared_prompt(&r, seat, &pool, true, &prior);
        assert!(apply(
            r.state_mut(),
            seat,
            GameAction::SelectCards { cards: vec![own] }
        )
        .is_err());
        check_shared_prompt(&r, seat, &pool, true, &prior);
        for id in pool {
            assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
        }
        events.extend(pick(&mut r, seat, id));
        prior.push((seat, id));
    }
    assert_batch(&events, Zone::Battlefield, Zone::Exile, &[a, physical]);
    for id in [source, survivor, own, low] {
        assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
    }
    for id in [a, physical] {
        assert_eq!(r.state().objects[&id].zone, Zone::Exile);
    }
    assert_eq!(
        r.state().objects[&source].counters(Reader::Outside)[&CounterType::Lore],
        1
    );
    assert_done(&r);
}

#[test]
fn yangchen_shared_team_election_restores_and_refreshes_after_departure() {
    use engine::types::game_state::{PersistedGameState, PersistedRestoreFinalization};
    let mut format = FormatConfig::archenemy();
    format.archenemy_player = Some(P0);
    let mut s = GameScenario::new_with_format(format, 4, 42);
    s.at_phase(Phase::Draw);
    let source = saga(&mut s, P2, YANGCHEN, false);
    let a = s
        .add_creature(P0, "Enemy creature", 2, 2)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    let b = s
        .add_artifact_from_oracle(P0, "Enemy artifact", "")
        .with_mana_cost(ManaCost::generic(4))
        .id();
    let departed = s
        .add_creature(P1, "Borrowed by the archenemy", 2, 2)
        .controlled_by(P0)
        .with_mana_cost(ManaCost::generic(4))
        .id();
    let teammate = s
        .add_creature(P3, "Teammate's creature", 2, 2)
        .with_mana_cost(ManaCost::generic(4))
        .id();
    let mut r = s.build();
    install_avatar_face(&mut r, &[source]);
    r.state_mut().active_player = P2;
    r.state_mut().priority_player = P1;
    r.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    let mut events = start_chapter(&mut r, source, 1);
    let pool = [a, b, departed];
    check_shared_prompt(&r, P2, &pool, true, &[]);
    events.extend(pick(&mut r, P2, Some(a)));
    assert!(
        matches!(&r.state().waiting_for,WaitingFor::ChooseFromZoneOpponentChooser {player,candidates,prior_choices,..} if *player == P1 && candidates == &[P1,P3] && json!(prior_choices)[0]["chosen"]["id"]==json!(a))
    );
    apply(
        r.state_mut(),
        P1,
        GameAction::ChooseZoneOpponentChooser { opponent: P1 },
    )
    .unwrap();
    let prior = [(P2, Some(a))];
    check_shared_prompt(&r, P1, &pool, true, &prior);
    let serialized = serde_json::to_vec(&PersistedGameState::capture(r.state().clone())).unwrap();
    let state = serde_json::from_slice::<PersistedGameState>(&serialized)
        .unwrap()
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .unwrap()
        .finalize_after_rehydration(|_| Ok(()))
        .unwrap();
    let mut r = GameRunner::from_state(state);
    check_shared_prompt(&r, P1, &pool, true, &prior);
    apply(r.state_mut(), P1, GameAction::Concede { player_id: P1 }).unwrap();
    check_shared_prompt(&r, P3, &[a, b], true, &prior);
    events.extend(pick(&mut r, P3, Some(a)));
    check_shared_prompt(&r, P0, &[a, b], true, &[(P2, Some(a)), (P3, Some(a))]);
    events.extend(pick(&mut r, P0, Some(b)));
    assert_batch(&events, Zone::Battlefield, Zone::Exile, &[a, b]);
    assert_eq!(r.state().objects[&teammate].zone, Zone::Battlefield);
    assert_done(&r);
}

#[test]
fn transformed_outlaw_keeps_mirrorweave_mana_value_until_cleanup() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PostCombatMain);
    s.with_library_top(P1, &["Top card"]);
    let outlaw=s.add_creature(P0,"Kruin Outlaw",2,2).with_subtypes(vec!["Human","Rogue","Werewolf"]).with_mana_cost(ManaCost::Cost{generic:1,shards:vec![ManaCostShard::Red;2]}).from_oracle_text("First strike\nAt the beginning of each upkeep, if no spells were cast last turn, transform this creature.").id();
    let back=s.add_creature_to_graveyard(P0,"Terror of Kruin Pass",3,3).with_subtypes(vec!["Werewolf"]).from_oracle_text("Double strike\nWerewolves you control have menace. (A creature with menace can't be blocked except by two or more creatures.)\nAt the beginning of each upkeep, if a player cast two or more spells last turn, transform this creature.").id();
    let vanguard = s.add_real_card(P1, "Elite Vanguard", Zone::Battlefield, db);
    let mirror = s.add_real_card(P0, "Mirrorweave", Zone::Hand, db);
    let moon = s.add_real_card(P0, "Moonmist", Zone::Hand, db);
    s.with_mana_pool(
        P0,
        [
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Green,
            ManaType::Green,
        ]
        .into_iter()
        .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
        .collect(),
    );
    let mut r = s.build();
    install_other_face(&mut r, outlaw, back, LayoutKind::Transform);
    assert_eq!(r.state().objects[&outlaw].effective_mana_value(), 3);
    r.cast(mirror).target_object(vanguard).resolve();
    settle(&mut r);
    for turned in [false, true] {
        if turned {
            r.cast(moon).resolve();
            settle(&mut r);
        }
        let obj = &r.state().objects[&outlaw];
        assert_eq!(obj.transformed, turned);
        assert!(obj.layer1_copy_effect.is_some());
        assert!(obj.card_types.subtypes.iter().any(|t| t == "Human"));
        assert_eq!(
            (&*obj.name, obj.effective_mana_value()),
            ("Elite Vanguard", 1)
        );
    }
    let turn = r.state().turn_number;
    r.advance_to_upkeep();
    assert_eq!(r.state().turn_number, turn + 1);
    assert_eq!(
        (r.state().active_player, r.state().phase),
        (P1, Phase::Upkeep)
    );
    settle(&mut r);
    let obj = &r.state().objects[&outlaw];
    assert!(obj.transformed && obj.layer1_copy_effect.is_none());
    assert_eq!(
        (
            &*obj.name,
            obj.mana_cost.mana_value(),
            obj.effective_mana_value()
        ),
        ("Terror of Kruin Pass", 0, 3)
    );
}

#[test]
fn avatar_face_copy_and_two_faced_token_copy_have_distinct_mana_values() {
    let db = crate::support::shared_card_db().unwrap();
    for token_copy in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let physical = saga(&mut s, if token_copy { P0 } else { P1 }, YANGCHEN, false);
        let spell = s.add_real_card(
            P0,
            if token_copy {
                "Cackling Counterpart"
            } else {
                "Clone"
            },
            Zone::Hand,
            db,
        );
        s.with_mana_pool(
            P0,
            (0..4)
                .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
                .collect(),
        );
        let mut r = s.build();
        install_avatar_face(&mut r, &[physical]);
        transform_permanent(r.state_mut(), physical, &mut vec![]).unwrap();
        settle(&mut r);
        let copy = if token_copy {
            r.cast(spell).target_object(physical).resolve();
            // CR 704.5j: keep the legendary token and put the physical Saga in its owner's graveyard.
            let WaitingFor::ChooseLegend {
                player,
                candidates,
                legend_name,
            } = &r.state().waiting_for
            else {
                panic!(
                    "expected the legend rule after Cackling Counterpart: {:?}",
                    r.state().waiting_for
                );
            };
            assert_eq!(*player, P0);
            assert_eq!(legend_name, "Avatar Yangchen");
            let token = *candidates
                .iter()
                .find(|id| r.state().objects[id].is_token)
                .unwrap();
            assert_eq!(sorted(candidates), sorted(&[physical, token]));
            r.act(GameAction::ChooseLegend { keep: token }).unwrap();
            assert_eq!(r.state().objects[&physical].zone, Zone::Graveyard);
            token
        } else {
            r.cast(spell)
                .replacement_choice(0)
                .copy_target(physical)
                .resolve();
            spell
        };
        settle(&mut r);
        let obj = &r.state().objects[&copy];
        assert_eq!(obj.zone, Zone::Battlefield);
        assert_eq!(
            (&*obj.name, obj.mana_cost.mana_value()),
            ("Avatar Yangchen", 0)
        );
        if token_copy {
            assert!(obj.transformed);
            assert_eq!(obj.back_face.as_ref().unwrap().mana_cost.mana_value(), 5);
            assert_eq!(obj.effective_mana_value(), 5);
        } else {
            assert!(obj.back_face.is_none());
            assert_eq!(obj.effective_mana_value(), 0);
        }
    }
}

#[test]
fn stored_face_cost_excludes_modal_meld_and_face_down_alternatives() {
    use engine::game::game_object::MergeKind;
    let mut s = GameScenario::new();
    let visible = s
        .add_creature(P0, "Back", 2, 2)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let other = s
        .add_creature_to_graveyard(P0, "Front", 4, 4)
        .with_mana_cost(ManaCost::generic(7))
        .id();
    let mut r = s.build();
    install_other_face(&mut r, visible, other, LayoutKind::Modal);
    let obj = r.state_mut().objects.get_mut(&visible).unwrap();
    obj.modal_back_face = true;
    assert_eq!(obj.effective_mana_value(), 2);
    obj.modal_back_face = false;
    obj.transformed = true;
    assert_eq!(obj.effective_mana_value(), 2);
    obj.back_face.as_mut().unwrap().layout_kind = Some(LayoutKind::Transform);
    assert_eq!(obj.effective_mana_value(), 7);
    obj.face_down = true;
    assert_eq!(obj.effective_mana_value(), 2);
    obj.face_down = false;
    obj.merge_kind = Some(MergeKind::Meld);
    assert_eq!(obj.effective_mana_value(), 2);
}

#[test]
fn shared_chapter_faces_bind_only_the_whole_set_reader() {
    use phase_parser::parser::oracle::parse_oracle_text;
    let parse = |text: &str, name: &str, ty: &str, subtype: &str| {
        json!(parse_oracle_text(
            text,
            name,
            &[],
            &[ty.into()],
            &[subtype.into()]
        ))
    };
    for (name, text, index) in [
        ("The Horus Heresy", HORUS, 2),
        ("The Legend of Yangchen", YANGCHEN, 0),
    ] {
        let parsed = parse(text, name, "Enchantment", "Saga");
        let chapters = parsed["triggers"].as_array().unwrap();
        assert_eq!(chapters.len(), 3);
        for (i, chapter) in chapters.iter().enumerate() {
            assert_eq!(chapter["saga_chapter"], i + 1);
        }
        assert_eq!(chapters[1]["execute"]["effect"]["type"], "Draw");
        assert_eq!(
            chapters[2 - index]["execute"]["effect"]["type"],
            if index == 2 {
                "GainControl"
            } else {
                "ChangeZone"
            }
        );
        let head = &chapters[index]["execute"];
        let effect = &head["effect"];
        assert_eq!(head["starting_with"], "You");
        assert_eq!(effect["type"], "ChooseFromZone");
        assert_eq!(effect["chooser"], json!({"Each":"AllPlayers"}));
        assert_eq!(effect["zone_owner"], "AllOwners");
        assert_eq!(effect["zone"], "Battlefield");
        assert_eq!(effect["candidate_source"], "Direct");
        assert_eq!(effect["count"], 1);
        assert_eq!(effect["up_to"], index == 0);
        let reader = &head["sub_ability"];
        assert_eq!(reader["sub_link"], "SequentialSibling");
        assert!(reader["sub_ability"].is_null() && reader["starting_with"].is_null());
        for node in [head, reader] {
            assert!(
                node["multi_target"].is_null()
                    && node["player_scope"].is_null()
                    && node["target_prompt"].is_null()
            );
            assert_eq!(node["optional"], false);
        }
        assert_eq!(
            reader["effect"]["target"],
            json!({"type":"TrackedSet","id":0})
        );
        if index == 0 {
            assert_eq!(effect["filter"]["type_filters"], json!(["Permanent"]));
            assert_eq!(effect["filter"]["controller"], "Opponent");
            assert_eq!(
                effect["filter"]["properties"],
                json!([{"type":"Cmc","comparator":"GE","value":{"type":"Fixed","value":3}}])
            );
            assert_eq!(reader["effect"]["type"], "ChangeZoneAll");
            assert_eq!(reader["effect"]["origin"], "Battlefield");
            assert_eq!(reader["effect"]["destination"], "Exile");
            assert!(reader["effect"]["enters_under"].is_null());
        } else {
            assert_eq!(effect["filter"]["type_filters"], json!(["Creature"]));
            assert_eq!(reader["effect"]["type"], "DestroyAll");
            assert_eq!(reader["effect"]["cant_regenerate"], false);
        }
    }
    let back = parse(AVATAR, "Avatar Yangchen", "Creature", "Avatar");
    assert_eq!(
        back["triggers"][0]["execute"]["effect"]["type"],
        "ChangeZone"
    );
    for (name, text, ty, clause, kind, field, expected) in [
        (
            "Sadistic Shell Game",
            "Starting with the next opponent in turn order, each player chooses a creature you don't control. Destroy the chosen creatures.",
            "Sorcery",
            "/abilities/0/effect",
            "ChooseFromZone",
            "zone_owner",
            json!("AllOwners"),
        ),
        (
            "Grenzo's Rebuttal",
            "Create a 4/4 red Ogre creature token. Starting with you, each player chooses an artifact, a creature, and a land from among the permanents controlled by the player to their left. Destroy each permanent chosen this way.",
            "Sorcery",
            "/abilities/0/sub_ability/effect",
            "Unimplemented",
            "description",
            json!("choose an artifact, a creature, and a land from among the permanents controlled by the player to their left"),
        ),
        (
            "Rejoin the Fight",
            "Mill three cards. Then starting with the next opponent in turn order, each opponent chooses a creature card in your graveyard that hasn't been chosen. Return each card chosen this way to the battlefield under your control.",
            "Sorcery",
            "/abilities/0/sub_ability/effect",
            "ChooseFromZone",
            "zone_owner",
            json!("Controller"),
        ),
        (
            "Harsh Mercy",
            "Each player chooses a creature type. Destroy all creatures that aren't of a type chosen this way. They can't be regenerated.",
            "Sorcery",
            "/abilities/0/effect",
            "Choose",
            "choice_type",
            json!("CreatureType"),
        ),
        (
            "Caught in a Parallel Universe",
            "When you encounter Caught in a Parallel Universe, each player chooses a creature controlled by the player to their left. Each player creates a token that's a copy of the creature they chose, except it has menace. (Then planeswalk away from this phenomenon.)",
            "Phenomenon",
            "/triggers/0/execute/effect",
            "EachPlayerCopyChosen",
            "choose_scope",
            json!({"type": "Neighbor", "direction": {"type": "Left"}}),
        ),
    ] {
        let result = parse(text, name, ty, "");
        let effect = result.pointer(clause).expect(name);
        assert_eq!(effect["type"], kind, "{name}: {effect}");
        assert_eq!(effect[field], expected, "{name}: {effect}");
        if name == "Rejoin the Fight" {
            let choice = &result["abilities"][0]["sub_ability"];
            assert_eq!(choice["starting_with"], "NextOpponentAfterController");
            assert_eq!(effect["chooser"], json!({"Each": {"scope": "Opponents", "repetition": "Distinct"}}));
            assert_eq!(effect["zone"], "Graveyard");
            assert_eq!(choice["sub_ability"]["effect"]["type"], "ChangeZoneAll");
        }
        if name == "Sadistic Shell Game" {
            let choice = &result["abilities"][0];
            assert_eq!(choice["starting_with"], "NextOpponentAfterController");
            assert_eq!(effect["chooser"], json!({"Each": "AllPlayers"}));
            assert_eq!(effect["filter"]["filters"][1]["type"], "Not");
            assert_eq!(effect["filter"]["filters"][1]["filter"]["controller"], "You");
            assert_eq!(choice["sub_ability"]["effect"]["type"], "DestroyAll");
        }
    }
}

/// CR 101.4 + CR 608.2e: from the last priority pass through each opponent's pick, every step of
/// Dredge the Mire's resolution re-applied from its journal slice reaches the live prompt and
/// resolution frames, and a save restored at each prompt keeps its journal.
#[test]
fn dredge_the_mire_choices_reapply_from_their_journal() {
    use engine::analysis::repetition_delta::slice_between;
    use engine::game::period_batch::apply_slice;
    use engine::types::game_state::{GameState, PersistedGameState, PersistedRestoreFinalization};
    let reapplies = |from: &GameState, to: &GameState| {
        let slice = slice_between(from, to).expect("one turn's journal extends the other");
        let mut applied = from.clone();
        assert_eq!(apply_slice(&mut applied, &slice), Ok(()));
        assert_eq!(applied.waiting_for, to.waiting_for);
        applied
    };
    let save = |state: &GameState| {
        serde_json::to_value(PersistedGameState::capture(state.clone())).unwrap()
    };
    let restored = |save: serde_json::Value| {
        serde_json::from_value::<PersistedGameState>(save)
            .unwrap()
            .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
            .unwrap()
            .finalize_after_rehydration(|_| Ok(()))
            .unwrap()
    };
    let journal = |state: &GameState| serde_json::to_value(&state.resolved_rules_journal).unwrap();
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Dredge the Mire", false, DREDGE)
        .with_mana_cost(ManaCost::Cost {
            generic: 3,
            shards: vec![ManaCostShard::Black],
        })
        .id();
    let mut pools = Vec::new();
    for seat in [P1, P2] {
        let pool = [0, 1].map(|i| {
            scenario
                .add_creature_to_graveyard(seat, &format!("Grave {} candidate {i}", seat.0), 2, 2)
                .id()
        });
        pools.push((seat, pool));
    }
    let mut r = scenario.build();
    let card_id = r.state().objects[&spell].card_id;
    r.act(GameAction::CastSpell {
        object_id: spell,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    if matches!(r.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        r.act(GameAction::PassPriority).unwrap();
    }
    let mut from = r.state().clone();
    for _ in 0..8 {
        if !matches!(r.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        from = r.state().clone();
        r.pass_holding_team().unwrap();
    }
    let mut previous = Vec::new();
    for (seat, pool) in pools {
        assert_prompt(&r.state().waiting_for, seat, &pool, &previous);
        assert_eq!(
            reapplies(&from, r.state()).resolution_stack,
            r.state().resolution_stack
        );
        let mut legacy = save(r.state());
        let back = restored(legacy.clone());
        assert_prompt(&back.waiting_for, seat, &pool, &previous);
        assert_eq!(back.resolution_stack, r.state().resolution_stack);
        assert!(
            journal(&back) == journal(r.state()),
            "restoring wrote the journal"
        );
        // The legacy (v97) frame form lacks `current` and `nominee`; the journal is left as saved.
        let frame = legacy["state"]["resolution_frames"]["frames"]
            .as_array_mut()
            .expect("typed frames")
            .iter_mut()
            .rfind(|frame| frame["type"] == "PerPlayerZoneChoice")
            .expect("reach: the per-player frame is saved");
        let data = frame["data"].as_object_mut().expect("frame data");
        assert!(data.remove("current").is_some(), "reach: current is saved");
        data.remove("nominee");
        let back = restored(legacy);
        assert_eq!(
            back.active_per_player_zone_choice()
                .and_then(|frame| frame.current),
            Some(seat)
        );
        assert_prompt(&back.waiting_for, seat, &pool, &previous);
        assert_eq!(back.resolution_stack, r.state().resolution_stack);
        assert!(
            journal(&back) == journal(r.state()),
            "restoring the legacy save wrote the journal"
        );
        from = r.state().clone();
        r.act(GameAction::SelectCards {
            cards: vec![pool[1]],
        })
        .unwrap();
        previous.push((seat, pool[1]));
    }
    // The completed continuation leaves the stack by a raw pop, so the last step compares the prompt.
    reapplies(&from, r.state());
    assert_done(&r);
}
