use super::*;
use engine::game::scenario::GameRunner;
use engine::types::counter::CounterType;

pub fn bind(r: &mut GameRunner) {
    bind_interaction_authority(r.state_mut(), InteractionSessionId("elections".into())).unwrap();
}

pub fn board(
    db: &CardDatabase,
    name: &str,
    grant: bool,
    actor: PlayerId,
) -> (GameRunner, ObjectId) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    for p in [P0, P1] {
        s.add_real_card(p, "Forest", Zone::Library, db);
    }
    let id = s.add_real_card(P0, name, Zone::Hand, db);
    let lion = (name == "Bone Shards")
        .then(|| s.add_real_card(P1, "Silvercoat Lion", Zone::Battlefield, db));
    let (generic, color, colored) = match name {
        "Bone Shards" => {
            s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
            s.add_real_card(P0, "Forest", Zone::Hand, db);
            (0, ManaType::Black, 1)
        }
        "Fireblast" => {
            for _ in 0..2 {
                s.add_real_card(P0, "Mountain", Zone::Battlefield, db);
            }
            (4, ManaType::Red, 2)
        }
        "Force of Will" => {
            s.add_real_card(P0, "Opt", Zone::Hand, db);
            (3, ManaType::Blue, 2)
        }
        _ => unreachable!(),
    };
    if grant {
        let source = s.add_real_card(P0, "As Foretold", Zone::Battlefield, db);
        s.with_counter(source, CounterType::Time, 5);
    }
    let shock = (name == "Force of Will").then(|| s.add_real_card(P1, "Shock", Zone::Hand, db));
    let slaver = if actor == P1 {
        // CR 723.5a: the controller's hand and mana are separate from the caster's.
        for _ in 0..5 {
            s.add_real_card(P0, "Island", Zone::Battlefield, db);
        }
        s.add_real_card(P1, "Mountain", Zone::Battlefield, db);
        s.add_real_card(P1, "Counterspell", Zone::Hand, db);
        s.with_mana_pool(
            P1,
            (0..4)
                .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
                .collect(),
        );
        Some(s.add_real_card(P1, "Mindslaver", Zone::Battlefield, db))
    } else {
        s.with_mana_pool(
            P0,
            std::iter::repeat_n(ManaType::Colorless, generic)
                .chain(std::iter::repeat_n(color, colored))
                .map(|m| ManaUnit::new(m, ObjectId(0), false, vec![]))
                .collect(),
        );
        s.with_mana_pool(
            P1,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
        );
        None
    };
    let mut r = s.build();
    engine::game::rehydrate_game_from_card_db(r.state_mut(), db);
    let names = r.state().objects.values().map(|o| o.name.clone()).collect();
    let subset = CardDatabase::from_json_str(&db.export_subset_json(&names)).unwrap();
    engine::game::install_card_db(r.state_mut(), Arc::new(subset));
    if let Some(slaver) = slaver {
        bind(&mut r);
        control_next_turn(&mut r, slaver);
    }
    let cast = |r: &mut GameRunner, object_id| {
        r.act(GameAction::CastSpell {
            object_id,
            card_id: r.state().objects[&object_id].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    };
    if let Some(shock) = shock {
        boards::pass(&mut r);
        cast(&mut r, shock);
        r.act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P0)],
        })
        .unwrap();
        if matches!(
            r.state().waiting_for,
            WaitingFor::Priority { player: P1, .. }
        ) {
            boards::pass(&mut r);
        }
    }
    cast(&mut r, id);
    if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
        let target = match name {
            "Fireblast" => TargetRef::Player(P1),
            "Bone Shards" => TargetRef::Object(lion.unwrap()),
            _ => TargetRef::Object(shock.unwrap()),
        };
        r.act(GameAction::SelectTargets {
            targets: vec![target],
        })
        .unwrap();
    }
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::OptionalCostChoice {
            player: P0,
            cost: AdditionalCost::Choice(_),
            ..
        }
    ));
    (r, id)
}

pub fn check(t: &mut impl Transport, db: &CardDatabase) {
    for (name, grant, actor) in [
        ("Force of Will", false, P0),
        ("Force of Will", true, P0),
        ("Force of Will", false, P1),
        ("Fireblast", false, P0),
        ("Bone Shards", false, P0),
    ] {
        let (mut r, id) = board(db, name, grant, actor);
        if actor == P0 {
            bind(&mut r);
        }
        let wrong = if actor == P0 { P1 } else { P0 };
        t.install(r.state().clone());
        assert!(!t.act(wrong, GameAction::DecideOptionalCost { index: 1 }));
        for second in [false, true].into_iter().take(if grant { 2 } else { 1 }) {
            let state = t.state();
            let before = json!(state);
            let view = t.view(&state, actor);
            assert_eq!(
                view,
                json!(ClientGameStateRef::wrap(&state, Some(actor)))["derived"]
                    ["choice_presentation"]
            );
            assert!(t.view(&state, wrong).is_null());
            assert!(json!(ClientGameStateRef::wrap(&state, None))["derived"]
                .get("choice_presentation")
                .is_none());
            assert_eq!(json!(t.state()), before);
            if name == "Bone Shards" {
                assert!(view.is_null());
            } else {
                let caster = if actor == P0 {
                    json!({"type":"You"})
                } else {
                    json!({"type":"Player","id":P0})
                };
                let alternative = if second {
                    json!({"type":"Mana","cost":{"type":"Cost","shards":[],"generic":0}})
                } else if name == "Fireblast" {
                    Value::Null
                } else {
                    json!({"type":"ExileFromHand","color":"Blue","count":1,"life":1})
                };
                let otherwise = if grant && !second {
                    "NextAlternative"
                } else {
                    "ManaCost"
                };
                assert_eq!(
                    view["question"],
                    json!({"type":"ChooseCastingCost","caster":caster,"alternative":alternative,"otherwise":{"type":otherwise}})
                );
                assert_eq!(view["source"], json!({"name":name,"object_id":id}));
                assert_eq!(
                    view["interaction_id"],
                    json!(state.active_interaction_slots[0].interaction_id)
                );
            }
            if view.is_object() {
                t.reconnect(actor);
                assert_eq!(t.view(&t.state(), actor), view);
                let accept = exact_choice(&state, actor, &GameAction::DecideOptionalCost { index: 0 });
                assert!(t.submit(actor, accept.clone()));
                assert!(!t.submit(actor, accept));
            }
            for index in [0, 1] {
                let action = GameAction::DecideOptionalCost { index };
                let input = exact_choice(&state, actor, &action);
                t.install(state.clone());
                assert!(!t.submit(wrong, input.clone()));
                assert_eq!(json!(t.state()), before);
                assert!(t.act(actor, action));
                let direct = json!(t.state());
                t.install(state.clone());
                assert!(t.submit(actor, input.clone()));
                assert_eq!(json!(t.state()), direct);
                assert!(!t.submit(actor, input));
                assert_eq!(json!(t.state()), direct);
            }
        }
    }
}
