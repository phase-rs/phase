use super::*;
use engine::types::game_state::{ActivePlayerControl, AutoMayChoice, MayTriggerAutoChoiceScope};

fn compare(t: &impl Transport, state: &GameState, actor: PlayerId) -> Value {
    let mut view = Value::Null;
    for viewer in [P0, P1] {
        let actual = t.view(state, viewer);
        assert_eq!(
            actual,
            json!(ClientGameStateRef::wrap(state, Some(viewer)))["derived"]["choice_presentation"]
        );
        if viewer == actor {
            view = actual;
        } else {
            assert!(actual.is_null());
        }
    }
    assert!(json!(ClientGameStateRef::wrap(state, None))["derived"]
        .get("choice_presentation")
        .is_none());
    view
}

pub fn check(t: &mut impl Transport, db: &CardDatabase) {
    for (name, payer, actor, funds) in [
        ("Dawn of Hope", P0, P0, 2),
        ("Smothering Tithe", P1, P1, 2),
        ("Smothering Tithe", P0, P1, 2),
        ("Mana Vault", P0, P0, 4),
        ("Horn of Plenty", P0, P0, 1),
        ("Dawn of Hope", P0, P1, 2),
        ("Well of Lost Dreams", P0, P0, 4),
    ] {
        let boards::Board {
            mut r,
            source,
            lands,
            library,
        } = boards::board(db, name, payer, 2, funds);
        if actor != payer {
            let s = r.state_mut();
            s.turn_decision_controller = Some(actor);
            s.turn_decision_control_timestamp = Some(1);
            s.active_full_turn_control = Some(ActivePlayerControl {
                controller: actor,
                timestamp: 1,
            });
        }
        bind_interaction_authority(r.state_mut(), InteractionSessionId("resolution".into()))
            .unwrap();
        // The server names the seats on its first action, even a refused one.
        let wrong = if actor == P0 { P1 } else { P0 };
        t.install(r.state().clone());
        assert!(!t.act(wrong, GameAction::DecideOptionalEffect { accept: true }));
        let start = &t.state();
        let v = compare(t, start, actor);
        t.reconnect(actor);
        assert_eq!(compare(t, &t.state(), actor), v);
        assert_eq!(v["source"]["object_id"], json!(source));
        assert_eq!(
            v["interaction_id"],
            json!(start.active_interaction_slots[0].interaction_id)
        );
        if name == "Well of Lost Dreams" {
            assert_eq!(v["question"]["type"], "Generic");
            assert!(v["question"].get("consequence").is_none());
            continue;
        }
        assert_eq!(v["question"]["type"], "PayResolutionMana");
        let expected = match name {
            "Dawn of Hope" => {
                let player = if actor == payer {
                    json!({"type":"You"})
                } else {
                    json!({"type":"Player","id":payer})
                };
                json!({"answer":{"type":"Accept"},"instruction":{"type":"Draw","player":player,"count":1}})
            }
            "Mana Vault" => {
                json!({"answer":{"type":"Accept"},"instruction":{"type":"UntapSource"}})
            }
            "Smothering Tithe" => {
                let creator = if payer == P0 {
                    json!({"type":"You"})
                } else {
                    json!({"type":"Player","id":P0})
                };
                json!({"answer":{"type":"Decline"},"instruction":{"type":"CreateToken","player":creator,"count":1,"kind":"Treasure"}})
            }
            "Horn of Plenty" => Value::Null,
            _ => unreachable!(),
        };
        assert_eq!(v["question"].get("consequence"), Some(&expected));
        assert_eq!(v.get("default_answer"), Some(&Value::Null));
        if name == "Smothering Tithe" {
            // Answer the original offer on the live session before any fixture reset.
            let pay = exact_choice(
                start,
                actor,
                &GameAction::DecideOptionalEffect { accept: true },
            );
            assert!(
                t.submit(actor, pay),
                "the reconnected player must be able to answer"
            );
            let paid = t.state();
            assert!(compare(t, &paid, actor).is_null());
            assert!(matches!(paid.waiting_for, WaitingFor::Priority { .. }));
            assert!(paid.stack.is_empty());
            assert_eq!(paid.battlefield, start.battlefield);
            let newly_tapped = lands
                .iter()
                .filter(|id| !start.objects[id].tapped && paid.objects[id].tapped)
                .count();
            assert_eq!(newly_tapped, 2);
        }
        for accept in [false, true] {
            for checked in [false, true] {
                t.install(start.clone());
                let mut direct = start.clone();
                let answer = GameAction::DecideOptionalEffect { accept };
                assert!(!t.act(wrong, answer.clone()));
                assert_eq!(compare(t, &t.state(), actor), v);
                if checked {
                    let id = lands.iter().find(|id| !start.objects[id].tapped).unwrap();
                    let tap = engine::ai_support::legal_actions_full(start).2[id]
                        .iter()
                        .find(|a| matches!(a, GameAction::TapLandForMana { .. }))
                        .unwrap()
                        .clone();
                    let input = exact_choice(start, actor, &tap);
                    assert!(t.submit(actor, input));
                    engine::game::engine::apply(&mut direct, actor, tap).unwrap();
                    let state = t.state();
                    assert!(state.objects[id].tapped);
                    assert_eq!(compare(t, &state, actor)["question"], v["question"]);
                    let input = exact_choice(&state, actor, &answer);
                    assert!(t.submit(actor, input.clone()));
                    let after = t.state();
                    assert!(!t.submit(actor, input));
                    assert_eq!(t.state().waiting_for, after.waiting_for);
                    assert_eq!(
                        t.state().players[payer.0 as usize].mana_pool,
                        after.players[payer.0 as usize].mana_pool
                    );
                } else {
                    assert!(t.act(actor, answer.clone()));
                }
                engine::game::engine::apply(&mut direct, actor, answer).unwrap();
                let end = t.state();
                assert!(compare(t, &end, actor).is_null());
                assert!(matches!(end.waiting_for, WaitingFor::Priority { .. }));
                assert_eq!(end.battlefield, direct.battlefield);
                assert_eq!(
                    end.players[payer.0 as usize].hand,
                    direct.players[payer.0 as usize].hand
                );
                assert_eq!(
                    end.players[payer.0 as usize].mana_pool,
                    direct.players[payer.0 as usize].mana_pool
                );
                for id in &lands {
                    assert_eq!(end.objects[id].tapped, direct.objects[id].tapped);
                }
                match name {
                    "Horn of Plenty" => {
                        assert_eq!(end.delayed_triggers.len(), usize::from(accept));
                        assert_eq!(end.objects[&lands[0]].tapped, checked || accept);
                        assert!(!end.players[0].hand.contains(&library[0]));
                    }
                    "Mana Vault" => assert_eq!(end.objects[&source].tapped, !accept),
                    "Dawn of Hope" => assert_eq!(end.players[0].hand.contains(&library[1]), accept),
                    _ => assert_eq!(
                        end.battlefield.len(),
                        start.battlefield.len() + usize::from(!accept)
                    ),
                }
            }
        }
        if matches!(
            start.waiting_for,
            WaitingFor::OptionalEffectChoice {
                may_trigger_key: Some(_),
                ..
            }
        ) {
            t.install(start.clone());
            assert!(t.act(
                actor,
                GameAction::DecideOptionalEffectAndRemember {
                    choice: AutoMayChoice::Decline,
                    scope: MayTriggerAutoChoiceScope::ExactInstance
                }
            ));
            assert!(compare(t, &t.state(), actor).is_null());
        }
    }
}
