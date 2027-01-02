use super::*;
use engine::game::combat::AttackTarget;
use engine::game::game_object::ObjectIncarnationRefExt;
use engine::game::scenario::GameRunner;
use engine::types::ability::Effect;
use engine::types::events::GameEvent;
use engine::types::game_state::{AutoMayChoice, MayTriggerAutoChoiceScope};
use engine::types::identifiers::ObjectIncarnationRef;

pub(crate) fn setup(players: u8, phase: Phase) -> GameScenario {
    let mut s = GameScenario::new_n_player(players, 42);
    s.at_phase(phase);
    s
}

pub(crate) fn pass(r: &mut GameRunner) -> Vec<GameEvent> {
    r.pass_holding_team().unwrap()
}

pub(crate) fn resolve(r: &mut GameRunner, source: ObjectId) -> Vec<GameEvent> {
    let top = r.state().stack.back().expect("stack entry");
    assert_eq!(top.source_id, source);
    let id = top.id;
    let mut events = vec![];
    for _ in 0..8 {
        events.extend(pass(r));
        if r.state().stack.back().is_none_or(|e| e.id != id)
            || !matches!(r.state().waiting_for, WaitingFor::Priority { .. })
        {
            return events;
        }
    }
    panic!("stack did not advance")
}

pub(crate) fn play(r: &mut GameRunner, id: ObjectId) {
    let card_id = r.state().objects[&id].card_id;
    r.act(GameAction::PlayLand {
        object_id: id,
        card_id,
    })
    .unwrap();
    assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
}

pub(crate) fn cast(r: &mut GameRunner, id: ObjectId) {
    let card_id = r.state().objects[&id].card_id;
    r.act(GameAction::CastSpell {
        object_id: id,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    assert_eq!(r.state().objects[&id].zone, Zone::Stack);
}

pub(crate) fn activate(
    r: &mut GameRunner,
    source_id: ObjectId,
    ability_index: usize,
    target: TargetRef,
) {
    r.act(GameAction::ActivateAbility {
        source_id,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
        r.act(GameAction::ChooseTarget {
            target: Some(target.clone()),
        })
        .unwrap();
    }
    let top = r.state().stack.back().unwrap();
    assert_eq!(top.source_id, source_id);
    assert_eq!(top.ability().unwrap().targets, [target]);
}

pub(crate) fn choose(r: &mut GameRunner, source: ObjectId, id: ObjectId) {
    let WaitingFor::TriggerTargetSelection {
        source_id,
        target_slots,
        ..
    } = &r.state().waiting_for
    else {
        panic!("{:?}", r.state().waiting_for)
    };
    assert_eq!(*source_id, Some(source));
    assert!(target_slots[0]
        .legal_targets
        .contains(&TargetRef::Object(id)));
    r.act(GameAction::SelectTargets {
        targets: vec![TargetRef::Object(id)],
    })
    .unwrap();
}

// CR 115.1d: declare targets when putting the trigger on the stack.
pub(crate) fn announced(r: &mut GameRunner, source: ObjectId, id: ObjectId) {
    if matches!(
        r.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ) {
        choose(r, source, id)
    }
    let top = r.state().stack.back().expect("missing return trigger");
    assert_eq!(top.source_id, source);
    let StackEntryKind::TriggeredAbility {
        ability,
        trigger_event: Some(_),
        ..
    } = &top.kind
    else {
        panic!("expected trigger")
    };
    let root = ability
        .triggered_definition()
        .unwrap()
        .execute
        .as_ref()
        .unwrap();
    assert!(root.optional);
    assert_eq!(*root.effect, ability.effect);
    assert!(matches!(
        ability.effect,
        Effect::ChangeZone {
            origin: Some(Zone::Graveyard),
            ..
        }
    ));
    assert_eq!(ability.targets, [TargetRef::Object(id)]);
    assert_eq!(
        ability.target_pin_at(0),
        Some(ObjectIncarnationRef::from_object(&r.state().objects[&id]))
    );
}

pub(crate) fn hit(r: &mut GameRunner, attacker: ObjectId, victim: PlayerId) {
    let before = r.life(victim);
    r.advance_to_combat();
    r.declare_attackers(&[(attacker, AttackTarget::Player(victim))])
        .unwrap();
    for _ in 0..32 {
        if r.state().phase == Phase::CombatDamage && r.life(victim) < before {
            return;
        }
        match r.state().waiting_for {
            WaitingFor::Priority { .. } => {
                pass(r);
            }
            WaitingFor::DeclareBlockers { .. } => {
                r.declare_blockers(&[]).unwrap();
            }
            ref other => panic!("{other:?}"),
        }
    }
    panic!("no combat damage")
}

pub(crate) fn next_main(r: &mut GameRunner) {
    for _ in 0..64 {
        if r.state().active_player == P1 && r.state().phase == Phase::PreCombatMain {
            return;
        }
        match r.state().waiting_for {
            WaitingFor::Priority { .. } => {
                pass(r);
            }
            WaitingFor::DeclareAttackers { .. } => {
                r.declare_attackers(&[]).unwrap();
            }
            WaitingFor::DeclareBlockers { .. } => {
                r.declare_blockers(&[]).unwrap();
            }
            ref other => panic!("{other:?}"),
        }
    }
    panic!("no next main")
}

const P2: PlayerId = PlayerId(2);
const WITNESS: &str = "Eternal Witness";
const INK: &str = "Ink-Eyes, Servant of Oni";
const BLOOD: &str = "Bloodghast";
const MILL: &str = "Narcomoeba";

pub fn offers(db: &CardDatabase, mut visit: impl FnMut(&str, GameRunner, ObjectId, Zone)) {
    for (key, name, player, owner) in [
        ("Witness", WITNESS, P0, P0),
        ("Bloodghast", BLOOD, P0, P0),
        ("Ink", INK, P0, P1),
        ("DelegatedWitness", WITNESS, P1, P1),
        ("DelegatedBloodghast", BLOOD, P1, P1),
        ("DelegatedInk", INK, P1, P2),
        ("Generic", MILL, P0, P0),
    ] {
        let mut s = setup(3, Phase::PreCombatMain);
        let mut add = |p, n: &str, z| s.add_real_card(p, n, z, db);
        let mind = (player == P1).then(|| {
            add(P1, "Island", Zone::Library);
            add(P0, "Mindslaver", Zone::Battlefield)
        });
        let (source, id, action) = match name {
            WITNESS => {
                for _ in 0..3 {
                    add(player, "Forest", Zone::Battlefield);
                }
                add(owner, "Shock", Zone::Graveyard);
                (
                    add(player, name, Zone::Hand),
                    add(owner, "Shock", Zone::Graveyard),
                    None,
                )
            }
            BLOOD => {
                let id = add(owner, name, Zone::Graveyard);
                (id, id, Some(add(player, "Forest", Zone::Hand)))
            }
            INK => (
                add(player, name, Zone::Battlefield),
                add(owner, "Grizzly Bears", Zone::Graveyard),
                None,
            ),
            MILL => {
                let id = add(owner, name, Zone::Library);
                for n in ["Island", "Swamp"] {
                    add(owner, n, Zone::Library);
                }
                (
                    id,
                    id,
                    Some(add(player, "Enigma Eidolon", Zone::Battlefield)),
                )
            }
            _ => unreachable!(),
        };
        if key == "DelegatedInk" {
            // Loaded local games use commander names for the seat labels.
            for (seat, label) in [(P1, "Bea"), (P2, "Cam")] {
                let avatar = s.add_creature(seat, label, 2, 2).id();
                s.with_commander(avatar);
            }
        }
        if mind.is_some() || name == MILL {
            let (color, n) = if mind.is_some() {
                (ManaType::Colorless, 4)
            } else {
                (ManaType::Blue, 1)
            };
            s.with_mana_pool(
                P0,
                (0..n)
                    .map(|_| ManaUnit::new(color, ObjectId(0), false, vec![]))
                    .collect(),
            );
        }
        let mut r = s.build();
        engine::game::rehydrate_game_from_card_db(r.state_mut(), db);
        if let Some(mind) = mind {
            activate(&mut r, mind, 0, TargetRef::Player(P1));
            resolve(&mut r, mind);
            next_main(&mut r);
            assert_eq!(r.state().turn_decision_controller, Some(P0));
        }
        match name {
            WITNESS => {
                cast(&mut r, source);
                resolve(&mut r, source);
                announced(&mut r, source, id);
            }
            INK => {
                hit(&mut r, source, owner);
                announced(&mut r, source, id);
            }
            BLOOD => play(&mut r, action.unwrap()),
            MILL => {
                let eidolon = action.unwrap();
                activate(&mut r, eidolon, 0, TargetRef::Player(P0));
                resolve(&mut r, eidolon);
            }
            _ => unreachable!(),
        }
        resolve(&mut r, source);
        visit(
            key,
            r,
            id,
            if name == WITNESS {
                Zone::Hand
            } else {
                Zone::Battlefield
            },
        );
    }
}

pub(super) fn compare(t: &impl Transport) -> Value {
    let state = t.state();
    let mut result = Value::Null;
    for seat in [P0, P1, P2] {
        let view = t.view(&state, seat);
        assert_eq!(
            view,
            json!(ClientGameStateRef::wrap(&state, Some(seat)))["derived"]["choice_presentation"]
        );
        if seat == P0 {
            result = view;
        } else {
            assert!(view.is_null());
        }
    }
    assert!(
        json!(ClientGameStateRef::wrap(&state, None))["derived"]["choice_presentation"].is_null()
    );
    result
}

pub fn check(t: &mut impl Transport, db: &CardDatabase) {
    offers(db, |key, mut r, id, dest| {
        bind_interaction_authority(r.state_mut(), InteractionSessionId("returns".into())).unwrap();
        t.install(r.state().clone());
        assert!(!t.act(P1, GameAction::DecideOptionalEffect { accept: true }));
        let start = t.state();
        let before = json!(start);
        let v = compare(t);
        assert_eq!(compare(t), v);
        assert_eq!(json!(t.state()), before);
        assert!(!before.to_string().contains("choice_presentation"));
        t.reconnect(P0);
        assert_eq!(compare(t), v);
        assert_eq!(
            v["interaction_id"],
            json!(start.active_interaction_slots[0].interaction_id)
        );
        let WaitingFor::OptionalEffectChoice {
            player,
            description,
            may_trigger_key,
            same_card_may_trigger_choice_available,
            ..
        } = &start.waiting_for
        else {
            panic!("{key}")
        };
        let relative = |p| {
            if p == P0 {
                json!({"type":"You"})
            } else {
                json!({"type":"Player","id":p})
            }
        };
        let obj = &start.objects[&id];
        let owner = relative(obj.owner);
        let to = if dest == Zone::Hand {
            json!({"type":"Hand","player":owner})
        } else {
            json!({"type":"Battlefield","controller":relative(*player)})
        };
        let question = if key == "Generic" {
            json!({"type":"Generic","description":description})
        } else {
            json!({"type":"MoveCard","card":{"object_id":id,"name":obj.name},"from":{"type":"Graveyard","player":owner},"to":to})
        };
        assert_eq!(v["question"], question, "{key}");
        let outcomes = ["Accept","Decline"].map(|answer| {
            let label = if key=="Generic" {json!({"type":answer})} else {json!({"type":"MoveCard","answer":{"type":answer}})};
            json!({"label":label,"answer":{"type":answer},"tone":"neutral","remembered_label":may_trigger_key.as_ref().map(|_|json!({"type":format!("Always{answer}")}))})
        });
        assert_eq!(v["outcomes"], json!(outcomes));
        assert_eq!(v.get("default_answer"), Some(&Value::Null));
        let mut scopes = vec![None];
        if may_trigger_key.is_some() {
            scopes.push(Some(MayTriggerAutoChoiceScope::ExactInstance));
            if *same_card_may_trigger_choice_available {
                scopes.push(Some(MayTriggerAutoChoiceScope::SameCard));
            }
        }
        let mut reconnected = true;
        for scope in scopes {
            for accept in [true, false] {
                if !reconnected {
                    t.install(start.clone());
                }
                reconnected = false;
                let input = exact_choice(&start, P0, &GameAction::DecideOptionalEffect { accept });
                if let Some(scope) = scope {
                    // Remembering is a separate preference action, outside the two exact answers.
                    let choice = if accept {
                        AutoMayChoice::Accept
                    } else {
                        AutoMayChoice::Decline
                    };
                    assert!(
                        t.act(
                            P0,
                            GameAction::DecideOptionalEffectAndRemember { choice, scope }
                        ),
                        "{key}"
                    );
                } else {
                    assert!(t.submit(P0, input.clone()), "{key}");
                }
                let end = t.state();
                assert!(compare(t).is_null());
                assert!(matches!(end.waiting_for, WaitingFor::Priority { .. }));
                assert_eq!(
                    end.objects[&id].zone,
                    if accept { dest } else { Zone::Graveyard }
                );
                if accept {
                    assert_eq!(end.objects[&id].controller, *player);
                }
                assert!(!t.submit(P0, input));
                assert_eq!(json!(t.state()), json!(end));
            }
        }
    });
}
