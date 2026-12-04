//! Printed chooser-local instructions resolve through public game actions.
use engine::database::synthesis::synthesize_planechase;
use engine::game::deck_loading::create_planar_deck_card;
use engine::game::planechase::{active_plane, restamp_planar_objects_to_controller, PlanarDieFace};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{ContinuousModification, Duration, TargetFilter};
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::card_type::{CardType, CoreType};
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastPaymentMode, GameRng, StackEntryKind, WaitingFor, ZoneOpponentChooserPurpose,
};
use engine::types::identifiers::ObjectId;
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
    assert_eq!((*count, *up_to), (1, false));
    let rows = json!(prior_choices);
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), previous.len());
    for (row, (player, id)) in rows.iter().zip(previous) {
        assert_eq!(row["player"], json!(player));
        assert_eq!(row["chosen"]["id"], json!(id));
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

#[test]
fn malformed_local_choice_cannot_return_a_previously_milled_creature() {
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    let draw = s.add_card_to_library_top(P0, "Independent draw");
    let stale = s.add_creature_to_library_top(P0, "Earlier mill", 2, 2).id();
    let eligible = s
        .add_creature_to_graveyard(P1, "Opponent creature", 2, 2)
        .id();
    // Mutate only the chooser's nominal. Mill and draw witness that rejection
    // is local and cannot move the contents of the earlier instruction's set.
    let text = format!(
        "Mill a card. {} Draw a card.",
        DREDGE.replace("a creature", "a target creature")
    );
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Malformed choice", false, &text)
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
    assert_done(&r);
    for id in [stale, eligible, spell] {
        assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
    }
    assert_eq!(r.state().objects[&draw].zone, Zone::Hand);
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
