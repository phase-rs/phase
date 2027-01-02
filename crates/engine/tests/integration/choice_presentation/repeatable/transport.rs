// Shared production casts for the native, hosted WASM and server boundaries.
use engine::database::card_db::CardDatabase;
use engine::game::derived_views::ClientGameStateRef;
use engine::game::interaction::{
    bind_interaction_authority, derive_viewer_interaction, resolve_interaction_response,
};
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{
    AbilityCost, AdditionalCost, AdditionalCostInstance, AdditionalCostInstancePayment as Payment,
    AdditionalCostOrigin as Origin, AdditionalCostRepeatability, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::{
    InteractionOpportunityResponse, InteractionResponse, InteractionSessionId,
    InteractionSubmission,
};
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::{json, Value};
use std::sync::Arc;

pub trait Transport {
    fn install(&mut self, state: GameState);
    fn state(&self) -> GameState;
    // Local runners have no connection lifecycle.
    fn reconnect(&mut self, _seat: PlayerId) {}
    fn act(&mut self, actor: PlayerId, action: GameAction) -> bool;
    fn submit(&mut self, actor: PlayerId, input: InteractionSubmission) -> bool;
    fn view(&self, state: &GameState, seat: PlayerId) -> Value;
}

pub(crate) fn exact_choice(
    state: &GameState,
    seat: PlayerId,
    expected: &GameAction,
) -> InteractionSubmission {
    let filtered = filter_state_for_viewer(state, seat);
    let interaction = derive_viewer_interaction(state, &filtered, seat);
    let offer = &interaction.opportunities[0];
    let InteractionOpportunityResponse::ExactChoices { choices } = &offer.response else {
        panic!()
    };
    choices
        .iter()
        .map(|choice| InteractionSubmission {
            interaction_id: offer.interaction_id.clone(),
            response: InteractionResponse::Choose {
                choice_id: choice.id.clone(),
            },
        })
        .find(|input| {
            resolve_interaction_response(state, seat, input)
                .as_ref()
                .ok()
                == Some(expected)
        })
        .unwrap()
}

fn control_next_turn(r: &mut engine::game::scenario::GameRunner, slaver: ObjectId) {
    r.act(GameAction::PassPriority).unwrap();
    r.activate(slaver, 0)
        .target_player(P0)
        .pay_with(&[slaver])
        .resolve();
    for _ in 0..200 {
        if r.state().turn_decision_controller == Some(P1)
            && r.state().active_player == P0
            && r.state().phase == Phase::PreCombatMain
        {
            break;
        }
        let action = match r.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            _ => panic!("{}", r.waiting_for_kind()),
        };
        r.act(action).unwrap();
    }
    assert_eq!(r.state().turn_decision_controller, Some(P1));
    assert_eq!(
        (r.state().active_player, r.state().phase),
        (P0, Phase::PreCombatMain)
    );
}

pub mod boards {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../engine/tests/integration/choice_presentation/resolution_payment/boards.rs"
    ));
}
pub mod elections {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../engine/tests/integration/choice_presentation/casting_cost/transport.rs"
    ));
}
pub mod returns {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../engine/tests/integration/choice_presentation/graveyard_return/transport.rs"
    ));
}
pub mod suspend {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../engine/tests/integration/choice_presentation/suspended_cast/transport.rs"
    ));
}
mod resolution {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../engine/tests/integration/choice_presentation/resolution_payment/transport.rs"
    ));
}

pub fn run(t: &mut impl Transport, db: &Arc<CardDatabase>) {
    returns::check(t, db);
    suspend::check(t, db);
    resolution::check(t, db);
    elections::check(t, db);
    for (name, origin, color, budget, hidden, depth) in [
        (
            "Crossover Collaboration",
            Origin::Teamwork,
            ManaColor::Red,
            3,
            false,
            0,
        ),
        (
            "Crossover Collaboration",
            Origin::Teamwork,
            ManaColor::Red,
            3,
            true,
            0,
        ),
        (
            "Ghastly Discovery",
            Origin::Conspire,
            ManaColor::Blue,
            3,
            false,
            0,
        ),
        (
            "Ghastly Discovery",
            Origin::Conspire,
            ManaColor::Blue,
            3,
            true,
            0,
        ),
        (
            "Too Evil to Stay Dead",
            Origin::Teamwork,
            ManaColor::Black,
            3,
            false,
            0,
        ),
        ("Burn Trail", Origin::Conspire, ManaColor::Red, 4, false, 0),
        (
            "Join the Maestros",
            Origin::Casualty,
            ManaColor::Black,
            5,
            false,
            0,
        ),
        (
            "Join the Maestros",
            Origin::Casualty,
            ManaColor::Black,
            5,
            true,
            0,
        ),
        (
            "Light 'Em Up",
            Origin::Casualty,
            ManaColor::Red,
            2,
            false,
            0,
        ),
        (
            "Rob the Archives",
            Origin::Casualty,
            ManaColor::Red,
            5,
            false,
            0,
        ),
        (
            "Beseech the Mirror",
            Origin::Bargain,
            ManaColor::Black,
            4,
            false,
            0,
        ),
        (
            "Beseech the Mirror",
            Origin::Bargain,
            ManaColor::Black,
            4,
            true,
            0,
        ),
        (
            "Torch the Tower",
            Origin::Bargain,
            ManaColor::Red,
            5,
            false,
            0,
        ),
        (
            "Arco-Flagellant",
            Origin::Squad,
            ManaColor::Black,
            7,
            false,
            2,
        ),
        ("Pyromatics", Origin::Replicate, ManaColor::Red, 8, false, 2),
        ("Pyromatics", Origin::Replicate, ManaColor::Red, 6, false, 1),
        ("Pyromatics", Origin::Replicate, ManaColor::Red, 5, false, 1),
        ("Pyromatics", Origin::Replicate, ManaColor::Red, 6, true, 1),
        ("Pyromatics", Origin::Replicate, ManaColor::Red, 5, true, 1),
    ] {
        for delegated in [false, true] {
            if hidden && delegated {
                continue;
            }
            let seat = if delegated { P1 } else { P0 };
            let mut s = GameScenario::new_n_player(3, 42);
            s.at_phase(Phase::PreCombatMain);
            let id = s.add_real_card(
                if hidden { P1 } else { P0 },
                name,
                if hidden { Zone::Library } else { Zone::Hand },
                db,
            );
            for player in [P0, P1, PlayerId(2)] {
                for _ in 0..3 {
                    s.add_real_card(player, "Forest", Zone::Library, db);
                }
            }
            let tap = matches!(origin, Origin::Teamwork | Origin::Conspire);
            let mut payment = match name {
                "Crossover Collaboration" => vec!["Grizzly Bears"],
                "Too Evil to Stay Dead" => vec!["Serra Angel"],
                "Burn Trail" => vec!["Goblin Piker", "Hill Giant"],
                "Ghastly Discovery" => vec!["Merfolk of the Pearl Trident", "Storm Crow"],
                _ => vec![],
            }
            .into_iter()
            .map(|x| s.add_real_card(P0, x, Zone::Battlefield, db))
            .collect::<Vec<_>>();
            let food = matches!(origin, Origin::Bargain | Origin::Casualty).then(|| {
                s.add_real_card(
                    P0,
                    if origin == Origin::Casualty && name != "Rob the Archives" {
                        "Grizzly Bears"
                    } else {
                        "Memnite"
                    },
                    Zone::Battlefield,
                    db,
                )
            });
            payment.extend(food);
            let bear = if name == "Too Evil to Stay Dead" {
                s.add_real_card(P0, "Silvercoat Lion", Zone::Graveyard, db);
                Some(s.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db))
            } else {
                matches!(name, "Torch the Tower" | "Light 'Em Up" | "Burn Trail").then(|| {
                    s.add_real_card(PlayerId(2), "Grizzly Bears", Zone::Battlefield, db);
                    s.add_real_card(PlayerId(2), "Grizzly Bears", Zone::Battlefield, db)
                })
            };
            let other = s.add_basic_land(P1, if tap { color } else { ManaColor::Red });
            let mut lands = vec![];
            let units =
                |m| ManaUnit::new(m, engine::types::identifiers::ObjectId(0), false, vec![]);
            let gonti = if hidden {
                let mut mana = vec![
                    ManaType::Colorless,
                    ManaType::Colorless,
                    ManaType::Black,
                    ManaType::Black,
                    ManaType::Colorless,
                    ManaType::Colorless,
                    ManaType::Colorless,
                    ManaType::Red,
                    ManaType::Red,
                ];
                if tap {
                    mana.truncate(6);
                    mana.push(if origin == Origin::Conspire {
                        ManaType::Blue
                    } else {
                        ManaType::Red
                    });
                } else if origin == Origin::Casualty {
                    mana.truncate(7);
                    mana.extend([ManaType::Colorless, ManaType::Black]);
                } else if food.is_some() {
                    mana.truncate(5);
                    mana.extend([ManaType::Black; 3]);
                }
                if budget == 6 {
                    mana.push(ManaType::Red);
                }
                s.with_mana_pool(P0, mana.into_iter().map(units).collect());
                Some(s.add_real_card(P0, "Gonti, Lord of Luxury", Zone::Hand, db))
            } else {
                for _ in 0..budget {
                    lands.push(s.add_basic_land(P0, color));
                }
                None
            };
            let slaver = delegated.then(|| {
                s.with_mana_pool(P1, (0..4).map(|_| units(ManaType::Colorless)).collect());
                s.add_real_card(P1, "Mindslaver", Zone::Battlefield, db)
            });
            let mut r = s.build();
            engine::game::rehydrate_game_from_card_db(r.state_mut(), db);
            engine::game::install_card_db(r.state_mut(), db.clone());
            bind_interaction_authority(r.state_mut(), InteractionSessionId("repeat".into()))
                .unwrap();
            if let Some(slaver) = slaver {
                control_next_turn(&mut r, slaver);
            }
            if let Some(g) = gonti {
                r.act(GameAction::CastSpell {
                    object_id: g,
                    card_id: r.state().objects[&g].card_id,
                    targets: vec![],
                    payment_mode: CastPaymentMode::Auto,
                })
                .unwrap();
                r.resolve_top();
                if matches!(
                    r.state().waiting_for,
                    WaitingFor::TriggerTargetSelection { .. }
                ) {
                    r.act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(P1)),
                    })
                    .unwrap();
                }
                r.resolve_top();
                assert!(
                    matches!(&r.state().waiting_for,WaitingFor::DigChoice{cards,..} if cards.contains(&id))
                );
                r.act(GameAction::SelectCards { cards: vec![id] }).unwrap();
                assert!(r.state().objects[&id].face_down);
                assert_eq!(r.state().players[0].mana_pool.total(), budget);
                assert_eq!(
                    r.state().players[0]
                        .mana_pool
                        .count_color(if origin == Origin::Conspire {
                            ManaType::Blue
                        } else if food.is_some() {
                            ManaType::Black
                        } else {
                            ManaType::Red
                        }),
                    if tap || origin == Origin::Casualty {
                        1
                    } else if food.is_some() {
                        3
                    } else {
                        budget - 3
                    }
                );
            }
            let initial = r.state();
            if !payment.is_empty() {
                let (cost, spent) = match name {
                    "Crossover Collaboration" => (json!({"type":"Teamwork","power":2}), 3),
                    "Too Evil to Stay Dead" => (json!({"type":"Teamwork","power":4}), 3),
                    "Burn Trail" => (json!({"type":"Conspire"}), 4),
                    "Ghastly Discovery" => (json!({"type":"Conspire"}), 3),
                    "Join the Maestros" => (json!({"type":"Casualty","power":2}), 5),
                    "Light 'Em Up" => (json!({"type":"Casualty","power":2}), 2),
                    "Rob the Archives" => (json!({"type":"Casualty","power":1}), 2),
                    "Torch the Tower" => (json!({"type":"Bargain"}), 1),
                    "Beseech the Mirror" => (json!({"type":"Bargain"}), 4),
                    _ => panic!("unexpected sacrifice fixture"),
                };
                object_transport(
                    t,
                    initial,
                    seat,
                    ObjectCast {
                        id,
                        payment,
                        bear,
                        other,
                        origin,
                        cost,
                        spent,
                    },
                );
                continue;
            }
            let target = TargetRef::Player(if hidden { P1 } else { PlayerId(2) });
            let pre = origin == Origin::Replicate;
            let price = parse_mtgjson_mana_cost(if pre { "{1}{R}" } else { "{2}" });
            let branches: &[(u32, bool)] = match (budget, depth) {
                (5, _) => &[(1, false)],
                (_, 2) => &[(2, false), (0, true), (0, false), (1, false)],
                _ => &[(1, false), (0, true), (0, false)],
            };
            for &(n, cancel) in branches {
                t.install(initial.clone());
                assert!(t.act(
                    seat,
                    GameAction::CastSpell {
                        object_id: id,
                        card_id: initial.objects[&id].card_id,
                        targets: vec![],
                        payment_mode: CastPaymentMode::Auto
                    }
                ));
                for i in 0..=n {
                    let state = t.state();
                    if budget == 5 && i == 1 {
                        assert!(matches!(
                            state.waiting_for,
                            WaitingFor::TargetSelection { .. }
                        ));
                        break;
                    }
                    let WaitingFor::OptionalCostChoice {
                        player,
                        pending_cast: p,
                        times_kicked,
                        origin: o,
                        cost,
                        ..
                    } = &state.waiting_for
                    else {
                        panic!("missing {name} {i}")
                    };
                    assert_eq!((*player, *times_kicked, *o), (P0, i, origin));
                    assert_eq!(
                        (p.deferred_target_selection, p.keyword_queue_before_targets),
                        (pre, pre)
                    );
                    assert!(p.ability.targets.is_empty());
                    assert_eq!(
                        p.ability.context.additional_cost_payments,
                        vec![Payment::new(origin, 1); i as usize]
                    );
                    assert_eq!(p.declared_mana_additions, vec![price.clone(); i as usize]);
                    let expected = AdditionalCostInstance::new(
                        origin,
                        AdditionalCost::Optional {
                            cost: AbilityCost::Mana {
                                cost: price.clone(),
                            },
                            repeatability: AdditionalCostRepeatability::Repeatable,
                            printed_additional_cost_ordinal: None,
                        },
                    );
                    assert_eq!(cost, &expected.cost);
                    assert_eq!(p.additional_cost_prompt, Some(expected.key()));
                    assert_eq!(p.additional_cost_queue, [expected]);
                    if hidden {
                        assert!(initial.objects[&id]
                            .casting_permissions
                            .get(p.casting_permission_index.unwrap().0)
                            .is_some());
                    }
                    for viewer in [P0, P1, PlayerId(2)] {
                        let view = t.view(&state, viewer);
                        assert_eq!(
                            view,
                            json!(ClientGameStateRef::wrap(&state, Some(viewer)))["derived"]
                                ["choice_presentation"]
                        );
                        if viewer == seat && !hidden {
                            assert_eq!(
                                view["question"],
                                json!({"type":"PayKeywordCost","family":{"type":"Repeatable","cost":price,"keyword":origin,"declared":i,"next_total":i+1}})
                            );
                            assert_eq!(
                                view["interaction_id"],
                                json!(state.active_interaction_slots[0].interaction_id)
                            );
                            assert_eq!(view["source"]["object_id"], json!(id));
                        } else {
                            assert!(view.is_null());
                        }
                    }
                    assert!(json!(ClientGameStateRef::wrap(&state, None))["derived"]
                        ["choice_presentation"]
                        .is_null());
                    assert!(!t.act(
                        if delegated { P0 } else { P1 },
                        GameAction::DecideOptionalCost { index: 0 }
                    ));
                    assert_eq!(t.state().waiting_for, state.waiting_for);
                    if cancel {
                        assert!(t.act(seat, GameAction::CancelCast));
                        break;
                    }
                    if i == n {
                        assert!(t.act(seat, GameAction::DecideOptionalCost { index: 1 }));
                        break;
                    }
                    let input =
                        exact_choice(&state, seat, &GameAction::DecideOptionalCost { index: 0 });
                    assert!(t.submit(seat, input.clone()));
                    let after = t.state();
                    assert_ne!(
                        after.active_interaction_slots,
                        state.active_interaction_slots
                    );
                    assert!(!t.submit(seat, input));
                    assert_eq!(t.state().waiting_for, after.waiting_for);
                }
                if pre && !cancel {
                    assert!(matches!(
                        t.state().waiting_for,
                        WaitingFor::TargetSelection { .. }
                    ));
                    assert!(t.act(
                        seat,
                        GameAction::SelectTargets {
                            targets: vec![target.clone()]
                        }
                    ));
                }
                let state = t.state();
                let o = &state.objects[&id];
                assert!(!state.objects[&other].tapped);
                assert!(
                    state.pending_cast.is_none()
                        && matches!(state.waiting_for, WaitingFor::Priority { .. })
                );
                if cancel {
                    assert_eq!(o.zone, initial.objects[&id].zone);
                    assert_eq!(
                        o.casting_permissions,
                        initial.objects[&id].casting_permissions
                    );
                    assert!(state.stack.is_empty() && o.additional_cost_payments.is_empty());
                    assert_eq!(state.players[0].mana_pool, initial.players[0].mana_pool);
                    assert!(lands.iter().all(|l| !state.objects[l].tapped));
                    continue;
                }
                let spent = if pre { 2 + 2 * n } else { 3 + 2 * n };
                let entry = state.stack.iter().find(|e| e.id == id).unwrap();
                let StackEntryKind::Spell {
                    actual_mana_spent,
                    ability,
                    ..
                } = &entry.kind
                else {
                    panic!()
                };
                assert_eq!(*actual_mana_spent, spent);
                assert_eq!(
                    o.additional_cost_payments,
                    vec![Payment::new(origin, 1); n as usize]
                );
                if pre {
                    assert_eq!(
                        ability.as_ref().unwrap().targets.as_slice(),
                        std::slice::from_ref(&target)
                    );
                }
                if hidden {
                    assert_eq!(state.players[0].mana_pool.total(), budget - spent as usize);
                } else {
                    assert_eq!(
                        lands.iter().filter(|l| state.objects[l].tapped).count(),
                        spent as usize
                    );
                }
            }
        }
    }
}

struct ObjectCast {
    id: ObjectId,
    payment: Vec<ObjectId>,
    bear: Option<ObjectId>,
    other: ObjectId,
    origin: Origin,
    cost: Value,
    spent: u32,
}

fn object_transport(t: &mut impl Transport, initial: &GameState, seat: PlayerId, cast: ObjectCast) {
    let ObjectCast {
        id,
        payment,
        bear,
        other,
        origin,
        cost,
        spent,
    } = cast;
    let tap = matches!(origin, Origin::Teamwork | Origin::Conspire);
    let copies = matches!(origin, Origin::Casualty | Origin::Conspire);
    let hidden = initial.objects[&id].face_down;
    let announce = |t: &mut dyn Transport, action: &GameAction| {
        assert!(t.act(
            seat,
            GameAction::CastSpell {
                object_id: id,
                card_id: initial.objects[&id].card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto
            }
        ));
        if let Some(target) = bear.filter(|_| matches!(origin, Origin::Bargain | Origin::Conspire))
        {
            assert!(t.act(
                seat,
                GameAction::SelectTargets {
                    targets: vec![TargetRef::Object(target)]
                }
            ));
        }
        let state = t.state();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::OptionalCostChoice {
                player: P0,
                origin: actual,
                times_kicked: 0,
                ..
            } if actual==origin
        ));
        let input = exact_choice(&state, seat, action);
        for viewer in [P0, P1, PlayerId(2)] {
            let v = t.view(&state, viewer);
            assert_eq!(
                v,
                json!(ClientGameStateRef::wrap(&state, Some(viewer)))["derived"]
                    ["choice_presentation"]
            );
            if viewer == seat && !hidden {
                assert_eq!(
                    v["question"],
                    json!({"type":"PayKeywordCost","family":{"type":"Once","cost":cost}})
                );
                assert_eq!(v["interaction_id"], json!(input.interaction_id));
                assert_eq!(v["source"]["object_id"], json!(id));
            } else {
                assert!(v.is_null());
            }
        }
        assert!(
            json!(ClientGameStateRef::wrap(&state, None))["derived"]["choice_presentation"]
                .is_null()
        );
        input
    };
    for action in [
        GameAction::DecideOptionalCost { index: 0 },
        GameAction::DecideOptionalCost { index: 1 },
        GameAction::CancelCast,
    ] {
        t.install(initial.clone());
        let input = announce(t, &action);
        let offered = t.state();
        let wrong = if seat == P0 { P1 } else { P0 };
        assert!(!t.submit(wrong, input.clone()));
        assert_eq!(json!(t.state()), json!(offered));
        assert!(!t.act(wrong, action.clone()));
        assert_eq!(json!(t.state()), json!(offered));
        t.install(offered.clone());
        assert!(t.act(seat, action.clone()));
        let plain = t.state();
        t.install(offered);
        assert!(t.submit(seat, input.clone()));
        assert_eq!(json!(t.state()), json!(plain));
        assert!(!t.submit(seat, input.clone()));
        assert_eq!(json!(t.state()), json!(plain));
        if action == GameAction::CancelCast {
            let restored = t.state();
            assert_eq!(restored.objects[&id].zone, initial.objects[&id].zone);
            assert_eq!(
                restored.objects[&id].casting_permissions,
                initial.objects[&id].casting_permissions
            );
            assert_eq!(restored.players[0].mana_pool, initial.players[0].mana_pool);
            assert!(restored.stack.is_empty() && restored.pending_cast.is_none());
            let fresh = announce(t, &action);
            assert_ne!(input.interaction_id, fresh.interaction_id);
            let before = json!(t.state());
            assert!(!t.submit(seat, input));
            assert_eq!(json!(t.state()), before);
            continue;
        }
        let checked = t.state();
        let mut completed = None;
        for branch in [plain, checked] {
            t.install(branch);
            let paid = matches!(action, GameAction::DecideOptionalCost { index: 0 });
            if paid {
                let pay = t.state();
                assert!(
                    matches!(&pay.waiting_for,WaitingFor::PayCost{choices,..}if payment.iter().all(|k|choices.contains(k)) && choices.len()==payment.len()+usize::from(hidden && matches!(origin,Origin::Casualty|Origin::Teamwork)))
                );

                assert!(t.act(
                    seat,
                    GameAction::SelectCards {
                        cards: payment.clone()
                    }
                ));
            }
            if let Some(target) =
                bear.filter(|_| matches!(origin, Origin::Casualty | Origin::Teamwork))
            {
                assert!(matches!(
                    t.state().waiting_for,
                    WaitingFor::TargetSelection { .. }
                ));
                assert!(t.act(
                    seat,
                    GameAction::SelectTargets {
                        targets: vec![TargetRef::Object(target)]
                    }
                ));
            }
            let state = t.state();
            if let Some(previous) = completed.replace(json!(state)) {
                assert_eq!(previous, json!(state));
            }
            assert_eq!(state.stack.len(), 1 + usize::from(paid && copies));
            if paid && copies {
                assert!(matches!(
                    state.stack[1].kind,
                    StackEntryKind::TriggeredAbility { .. }
                ));
            }
            assert!(
                matches!(state.waiting_for, WaitingFor::Priority { .. })
                    && state.pending_cast.is_none()
            );
            for k in &payment {
                assert_eq!(
                    state.objects[k].zone,
                    if paid && !tap {
                        Zone::Graveyard
                    } else {
                        Zone::Battlefield
                    }
                );
                if tap {
                    assert_eq!(state.objects[k].tapped, paid);
                }
            }
            assert_eq!(state.objects[&id].zone, Zone::Stack);
            let mut row = Payment::new(origin, 1);
            row.objects_paid = u32::from(!tap);
            assert_eq!(
                state.objects[&id].additional_cost_payments,
                &[row][..usize::from(paid)]
            );
            let StackEntryKind::Spell {
                actual_mana_spent,
                ability: Some(a),
                ..
            } = &state.stack.iter().find(|e| e.id == id).unwrap().kind
            else {
                panic!()
            };

            assert_eq!(*actual_mana_spent, spent);
            assert_eq!(
                a.context.additional_cost_payments,
                state.objects[&id].additional_cost_payments
            );
            assert_eq!(
                a.targets,
                bear.map(TargetRef::Object).into_iter().collect::<Vec<_>>()
            );
            assert!(!state.objects[&other].tapped);
            if hidden {
                assert_eq!(state.players[0].mana_pool.total(), 0);
            } else {
                assert_eq!(
                    state
                        .battlefield
                        .iter()
                        .filter(|k| state.objects[k].controller == P0 && state.objects[k].tapped)
                        .count(),
                    spent as usize + if tap && paid { payment.len() } else { 0 }
                );
            }
        }
    }
}
