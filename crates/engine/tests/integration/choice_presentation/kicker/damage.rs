use super::*;
use engine::game::object_reads::Reader;
use engine::types::ability::{
    AbilityCondition, AdditionalCostInstancePayment, CostPaidObjectRecord, MultiTargetSpec,
    PlayerFilter, QuantityExpr, SubAbilityLink, TargetChoiceTiming, UnlessPayModifier,
};
use engine::types::game_state::{
    AssistState, CastTimingRoute, CastingPermissionIndex, CastingVariant, ConvokeMode,
    DeferredHandDiscardCost, DeferredLifeGainCost, DeferredSpellSacrifice, DeferredSpellTap,
    DistributionUnit, GraveyardPermissionId, GraveyardPermissionLatch, PermissionGrant,
    PrepaidSpellFinalization, SpellAlternativeCostElection as Election, TargetSelectionConstraint,
    TopOfLibraryCastLatch,
};
use engine::types::keywords::{FlashbackCost, Keyword};

const BURST: &str = "Burst Lightning";
const DINO: &str = "Colossal Dreadmaw";

fn clean(name: &str, creature: bool) -> (GameRunner, ObjectId, TargetRef, ObjectId) {
    let (mut s, id) = board(name, "RRRRRRR");
    let dino = card(&mut s, P1, DINO, Zone::Battlefield);
    let bears = card(&mut s, P1, BEARS, Zone::Battlefield);
    let mut r = start(s, id);
    let target = if creature {
        TargetRef::Object(dino)
    } else {
        TargetRef::Player(P1)
    };
    select(&mut r, vec![target.clone()]);
    (r, id, target, bears)
}

fn resolve(r: &mut GameRunner, id: ObjectId) {
    r.resolve_top();
    assert!(r.state().stack.is_empty());
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(zone(r, id), Zone::Graveyard);
}

#[test]
fn damage_instructions() {
    for (name, creature, cost, amounts, spent) in [
        (BURST, false, "{4}", [4, 2], [5, 1]),
        ("Roil Eruption", false, "{5}", [5, 3], [7, 2]),
        ("Shivan Fire", true, "{4}", [4, 2], [5, 1]),
        ("Firebending Lesson", true, "{4}", [5, 2], [5, 1]),
        (BURST, true, "{4}", [4, 2], [5, 1]),
    ] {
        for i in [0, 1] {
            let (mut r, id, target, bears) = clean(name, creature);
            let a = &offer(&r, id).1.ability;
            assert_eq!(a.targets.as_slice(), std::slice::from_ref(&target));
            if creature {
                assert!(a.target_pins[0].is_some() && a.target_occurrence_is_current(0, r.state()));
            }
            expected_offer(&r, id, cost, single(), Some(amounts));
            answer(&mut r, i);
            let a = finished(&r, id, if i == 0 { &[First] } else { &[] }, spent[i]).unwrap();
            assert_eq!(a.context.additional_cost_paid, i == 0);
            assert_eq!(a.targets.as_slice(), std::slice::from_ref(&target));
            if creature {
                assert!(a.target_pins[0].is_some() && a.target_occurrence_is_current(0, r.state()));
            }
            resolve(&mut r, id);
            assert_eq!(r.state().players[0].life, 20);
            assert_eq!(r.state().objects[&bears].damage_marked(Reader::Outside), 0);
            if let TargetRef::Object(obj) = target {
                assert_eq!(
                    r.state().objects[&obj].damage_marked(Reader::Outside),
                    amounts[i]
                );
                assert_eq!(r.state().players[1].life, 20);
            } else {
                assert_eq!(r.state().players[1].life, 20 - amounts[i] as i32);
            }
        }
    }
}

fn pending(state: &mut GameState) -> &mut PendingCast {
    let WaitingFor::OptionalCostChoice { pending_cast, .. } = &mut state.waiting_for else {
        panic!("lost offer")
    };
    pending_cast
}

// A bad declaration and an unprovable instruction have distinct wire contracts.
enum Projection {
    Legacy,
    Declaration,
    Damage,
}
use Projection::{Damage, Declaration, Legacy};

fn check_fork(
    original: &GameRunner,
    case: &str,
    expected: Projection,
    change: impl FnOnce(&mut GameState),
) {
    let mut state = original.state().clone();
    let mut view = choice(original, P0);
    assert_eq!(
        view["outcomes"][0]["label"]["damage_instruction"]["amount"],
        4
    );
    assert_eq!(
        view["outcomes"][1]["label"]["damage_instruction"]["amount"],
        2
    );
    let original_view = view.clone();
    change(&mut state);
    if matches!(expected, Declaration) {
        for row in view["outcomes"].as_array_mut().unwrap() {
            row["label"]
                .as_object_mut()
                .unwrap()
                .remove("damage_instruction");
        }
    }
    for _ in 0..2 {
        let filtered = filter_state_for_viewer(&state, P0);
        let frame = serde_json::to_value(ClientGameStateRef::wrap_filtered(
            &state,
            &filtered,
            Some(P0),
        ))
        .unwrap();
        let actual = frame["derived"].get("choice_presentation");
        match expected {
            Legacy => assert!(actual.is_none(), "{case}"),
            Declaration | Damage => assert_eq!(actual, Some(&view), "{case}"),
        }
    }
    // Only the embedded wait, object or announcement was perturbed. Re-project
    // after repairing those carriers on the same fork.
    state.waiting_for = original.state().waiting_for.clone();
    state.objects = original.state().objects.clone();
    state.stack = original.state().stack.clone();
    assert_eq!(
        wire(&state, Some(P0))["derived"]["choice_presentation"],
        original_view,
        "repair {case}"
    );
}

fn mana_one() -> AbilityCost {
    AbilityCost::Mana { cost: price("{1}") }
}

#[test]
fn damage_context_gift_recipient() {
    let (r, _, _, _) = clean(BURST, false);
    check_fork(&r, "promised Gift in context", Declaration, |s| {
        pending(s).ability.context.gift_recipient = Some(P1);
    });
}

#[test]
fn damage_object_gift_recipient() {
    let (r, id, _, _) = clean(BURST, false);
    check_fork(&r, "promised Gift on spell", Declaration, |s| {
        s.objects.get_mut(&id).unwrap().gift_recipient = Some(P1);
    });
}

#[test]
fn damage_blight_in_flight() {
    use engine::game::game_object::ObjectIncarnationRefExt;
    let (mut s, id) = board(BURST, "RRRRR");
    let bears = card(&mut s, P0, BEARS, Zone::Battlefield);
    let mut r = start(s, id);
    select(&mut r, vec![TargetRef::Player(P1)]);
    check_fork(&r, "unfinished Blight payment", Declaration, |s| {
        pending(s).blight_in_flight = Some(ObjectIncarnationRef::from_object(&s.objects[&bears]));
    });
}

#[test]
fn damage_with_injected_assist() {
    let (r, id, _, _) = clean(BURST, false);
    let p = offer(&r, id).1;
    assert_eq!(p.assist_state, AssistState::NotOffered);
    assert_eq!(p.cost, price("{R}"));
    assert!(p.additional_cost_queue.is_empty());
    // Synthetic projection fixture. Yume, Chronicler of Valor is the nearest printed
    // grant, but the current card data applies Assist to Yume itself.
    // CR 702.132a: with Assist injected here, only the kicked total has generic mana
    // a helper can pay.
    check_fork(
        &r,
        "injected Assist on the kicked branch",
        Declaration,
        |s| {
            s.objects
                .get_mut(&id)
                .unwrap()
                .keywords
                .push(Keyword::Assist);
        },
    );
}

#[test]
fn damage_route_evidence() {
    let (r, id, _, other) = clean(BURST, false);
    expected_offer(&r, id, "{4}", single(), Some([4, 2]));
    let record = AdditionalCostInstancePayment::new(Origin::Other, 1);
    let (mut s, goblin) = board("Sprouting Goblin", "CRG");
    card(&mut s, P0, "Defiler of Instinct", Zone::Battlefield);
    card(&mut s, P0, "Goblin Influx Array", Zone::Battlefield);
    let mut ordered = build(s);
    manual(&mut ordered, goblin);
    answer(&mut ordered, 0);
    answer(&mut ordered, 0);
    let WaitingFor::OrderCostReductions { outcomes, .. } = &ordered.state().waiting_for else {
        panic!("no order")
    };
    let order = outcomes[0].order.clone();
    ordered
        .act(GameAction::OrderCostReductions {
            order,
            hybrid_announcement: vec![],
        })
        .unwrap();
    let locked = ordered.state().pending_cast.as_ref().unwrap();
    assert!(
        !locked.accepted_cost_reductions.is_empty() && locked.cost_reduction_election.is_some()
    );
    let (s, modal_id) = board("Inscription of Abundance", "GGGGG");
    let modal = start(s, modal_id);
    let modal = offer(&modal, modal_id)
        .1
        .deferred_modal_choice
        .clone()
        .unwrap();
    macro_rules! veto {
        ($p:ident,$change:expr) => {
            check_fork(&r, stringify!($change), Declaration, |state| {
                let $p = pending(state);
                $change;
            })
        };
    }
    macro_rules! object {
        ($o:ident,$change:expr) => {
            check_fork(&r, stringify!($change), Declaration, |state| {
                let $o = state.objects.get_mut(&id).unwrap();
                $change;
            })
        };
    }
    veto!(p, p.ability.context.additional_cost_paid = true);
    veto!(p, p.ability.context.additional_cost_payment_count = 1);
    veto!(
        p,
        p.ability
            .context
            .additional_cost_payments
            .push(record.clone())
    );
    object!(o, o.kickers_paid.push(First));
    object!(o, o.additional_cost_payment_count = 1);
    object!(o, o.additional_cost_payments.push(record));
    object!(o, o.additional_cost = None);
    object!(
        o,
        o.additional_cost = Some(AdditionalCost::Kicker {
            costs: vec![mana_one()],
            repeatability: Repeat::Once
        })
    );
    assert_eq!(
        offer(&r, id).1.alternative_cost_election,
        Election::Undecided
    );
    check_fork(&r, "declined", Damage, |s| {
        pending(s).alternative_cost_election = Election::Declined
    });
    veto!(p, p.alternative_cost_election = Election::Accepted);
    for election in [Election::Offered, Election::Legacy] {
        check_fork(&r, "ambiguous election", Legacy, |s| {
            pending(s).alternative_cost_election = election
        });
    }
    veto!(p, p.ability.context.alternative_mana_cost_paid = true);
    veto!(p, p.alt_cost_grant_source = Some(other));
    veto!(p, p.ability.context.alt_cost_grant_source = Some(other));
    veto!(
        p,
        p.alternative_cost_keyword = Some(Keyword::Flashback(FlashbackCost::Mana(price("{R}"))))
    );
    veto!(
        p,
        p.ability.context.graveyard_permission_authority =
            Some(CastingVariant::GraveyardPermission {
                source: other,
                frequency: Default::default(),
                slot_type: None,
                graveyard_destination_replacement: None
            })
    );
    veto!(
        p,
        p.ability.context.graveyard_permission_latch = Some(GraveyardPermissionLatch {
            permission: GraveyardPermissionId {
                source: other,
                grant: PermissionGrant::Static { index: 0 }
            },
            extra_cost: None,
            enters_with_counter: None,
            enter_tapped: Default::default(),
            cast_limit: Default::default(),
            mana_spend_permission: None,
            enters_modifications: Default::default()
        })
    );
    veto!(
        p,
        p.ability.context.top_of_library_cast_latch = Some(Box::new(TopOfLibraryCastLatch {
            spell_id: id,
            source: other,
            frequency: Default::default(),
            alt_cost: None,
            mana_spend_permission: None,
            enters_modifications: Default::default()
        }))
    );
    veto!(
        p,
        p.linked_exile
            .push(engine::game::game_object::LinkedAbilitySource {
                creator: ObjectIncarnationRef {
                    object_id: other,
                    incarnation: r.state().objects[&other].incarnation
                },
                characteristic_set: r.state().objects[&other].characteristic_set()
            })
    );
    veto!(p, p.declared_mana_additions.push(price("{1}")));
    veto!(
        p,
        p.accepted_cost_reductions = locked.accepted_cost_reductions.clone()
    );
    veto!(
        p,
        p.cost_reduction_election = locked.cost_reduction_election.clone()
    );
    veto!(
        p,
        p.deferred_tapped_permanents.push(DeferredSpellTap {
            object_ids: vec![other],
            cost: AbilityCost::Tap,
            replicate_ordinal: None
        })
    );
    veto!(
        p,
        p.deferred_sacrificed_permanents
            .push(DeferredSpellSacrifice::Selected {
                object_id: other,
                filter: TargetFilter::Any,
                instance: None,
                payment_start: None,
                origin: Origin::Other
            })
    );
    veto!(p, p.unpaid_replicate_energy = 1);
    for flag in [false, true] {
        veto!(p, p.restore_face_down_in_origin_zone = Some(flag));
    }
    veto!(p, p.casting_variant = CastingVariant::Adventure);
    veto!(
        p,
        p.casting_permission_index = Some(CastingPermissionIndex(0))
    );
    veto!(
        p,
        p.cast_timing_permission = Some(CastTimingRoute::Permission)
    );
    check_fork(&r, "exile", Declaration, |s| {
        pending(s).origin_zone = Zone::Exile;
        s.objects.get_mut(&id).unwrap().zone = Zone::Exile;
    });
    check_fork(&r, "wrong origin", Legacy, |s| {
        pending(s).origin_zone = Zone::Exile
    });
    veto!(p, p.base_cost = None);
    veto!(p, p.base_cost = Some(price("{2}")));
    veto!(p, p.cost = price("{2}"));
    veto!(p, p.chosen_modes.push(0));
    veto!(p, p.deferred_modal_choice = Some(modal));
    veto!(p, p.distribute = Some(DistributionUnit::Damage));
    veto!(
        p,
        p.target_constraints
            .push(TargetSelectionConstraint::DifferentTargetPlayers)
    );
    veto!(p, p.declared_kickers_to_pay.push(First));
    veto!(p, p.deferred_target_selection = true);
    veto!(p, p.keyword_queue_before_targets = true);
    veto!(
        p,
        p.additional_cost_payment_mode = Some(ConvokeMode::Convoke)
    );
    veto!(p, p.prepaid_actual_mana_spent = Some(1));
    veto!(p, p.deferred_required_additional_cost = Some(mana_one()));
    veto!(
        p,
        p.deferred_hand_discard_cost = Some(DeferredHandDiscardCost::WholeHand)
    );
    veto!(
        p,
        p.deferred_life_gain_cost = Some(DeferredLifeGainCost::Owed {
            recipients: vec![P1],
            amount: 1,
            staged: Default::default(),
            paused_on: None
        })
    );
    veto!(
        p,
        p.prepaid_finalization = Some(Box::new(PrepaidSpellFinalization {
            phyrexian_choices: None,
            pre_payment_checks: None
        }))
    );
    veto!(p, p.convoked_creatures.push(other));
    veto!(p, p.delved_cards.push(other));
    for mode in [
        AssistState::Offered,
        AssistState::Committed {
            helper: P1,
            generic: 1,
        },
        AssistState::PaymentStarted {
            helper: P1,
            generic: 1,
        },
        AssistState::Paid {
            helper: P1,
            generic: 1,
        },
    ] {
        veto!(p, p.assist_state = mode);
    }
    veto!(
        p,
        p.pinned_pool_units.push(engine::types::mana::ManaPipId(1))
    );
    veto!(p, p.cancel_restore_prepared_source = Some(other));
    for mode in [
        CastPaymentMode::Manual,
        CastPaymentMode::AutoExceptSacrificialMana,
    ] {
        check_fork(&r, "payment mode", Damage, |s| {
            pending(s).payment_mode = mode
        });
    }
    check_fork(&r, "activation", Legacy, |s| {
        pending(s).activation_ability_index = Some(0)
    });
    veto!(p, p.ability.context.chosen_modes.push(0));
}

#[test]
fn damage_declaration_boundary() {
    let (r, _, _, _) = clean(BURST, false);
    let (mut s, id) = board(BURST, "RRRRR");
    card(&mut s, P0, "Anhelo, the Painter", Zone::Battlefield);
    card(&mut s, P0, BEARS, Zone::Battlefield);
    let q = start(s, id);
    let key = queued(&q, id, Origin::Casualty, 0);
    for fault in 0..11 {
        check_fork(&r, &format!("H1 {fault}"), Legacy, |s| {
            let WaitingFor::OptionalCostChoice {
                pending_cast: p,
                times_kicked,
                origin,
                ..
            } = &mut s.waiting_for
            else {
                unreachable!()
            };
            match fault {
                0 => p.additional_cost_prompt = Some(key),
                1 => p.paying_additional_cost = Some(key),
                2 => p.additional_cost_queue = offer(&q, id).1.additional_cost_queue.clone(),
                3 => p.ability.context.kickers_paid.push(First),
                4 => p.declined_kickers.push(First),
                5 => *times_kicked = 1,
                6 => p.additional_cost_flow = None,
                7 => *origin = Origin::Casualty,
                8 => s.stack.iter_mut().next().unwrap().controller = P1,
                9 => p.object_id = ObjectId(0),
                _ => p.ability.controller = P1,
            }
        });
    }
}

fn change_amount(effect: &mut Effect, value: QuantityExpr) {
    let Effect::DealDamage { amount, .. } = effect else {
        panic!("not damage")
    };
    *amount = value;
}
fn change_filter(effect: &mut Effect, filter: TargetFilter) {
    let Effect::DealDamage { target, .. } = effect else {
        panic!("not damage")
    };
    *target = filter;
}

#[test]
fn damage_binding() {
    use std::sync::Arc;
    let (r, id, _, _) = clean(BURST, true);
    let (shivan, source, _, _) = clean("Shivan Fire", true);
    let creature = offer(&shivan, source)
        .1
        .ability
        .effect
        .target_filter()
        .unwrap()
        .clone();
    for fault in 'a'..='g' {
        check_fork(&r, &format!("H2{fault}"), Declaration, |s| match fault {
            'a' => change_amount(
                &mut pending(s).ability.effect,
                QuantityExpr::Fixed { value: 3 },
            ),
            'b' => change_amount(
                &mut pending(s).ability.sub_ability.as_mut().unwrap().effect,
                QuantityExpr::Fixed { value: 5 },
            ),
            'c' => change_filter(&mut pending(s).ability.effect, creature.clone()),
            'd' => change_amount(
                &mut Arc::make_mut(&mut s.objects.get_mut(&id).unwrap().base_abilities)[0].effect,
                QuantityExpr::Fixed { value: 3 },
            ),
            'e' => change_amount(
                &mut Arc::make_mut(&mut s.objects.get_mut(&id).unwrap().abilities)[0]
                    .sub_ability
                    .as_mut()
                    .unwrap()
                    .effect,
                QuantityExpr::Fixed { value: 5 },
            ),
            'f' => pending(s).ability.target_pins[0] = None,
            'g' => {
                pending(s).ability.target_pins[0]
                    .as_mut()
                    .unwrap()
                    .incarnation += 1
            }
            _ => unreachable!(),
        });
    }
}

fn check_bound_filter(child: bool) {
    use std::sync::Arc;
    let (r, id, _, _) = clean(BURST, false);
    // P1 is legal for Player. Controller refers to P0 but, as a context
    // reference, preserves the parent's target list during the swap.
    let filter = if child {
        TargetFilter::Controller
    } else {
        TargetFilter::Player
    };
    check_fork(&r, "bound filter", Declaration, |s| {
        let spell = s.objects.get_mut(&id).unwrap();
        let def = &mut Arc::make_mut(&mut spell.base_abilities)[0];
        let def = if child {
            def.sub_ability.as_mut().unwrap()
        } else {
            def
        };
        change_filter(&mut def.effect, filter.clone());
        spell.abilities = spell.base_abilities.clone();
        let a = &mut pending(s).ability;
        let a = if child {
            a.sub_ability.as_mut().unwrap()
        } else {
            a
        };
        change_filter(&mut a.effect, filter);
    });
}

#[test]
fn damage_bound_root_filter() {
    check_bound_filter(false);
}

#[test]
fn damage_bound_inherited_target() {
    check_bound_filter(true);
}

fn check_restriction_tail(include_pending: bool) {
    use std::sync::Arc;
    let (s, rage) = board("Urza's Rage", "RRRRRRRRRRRR");
    let mut source = start(s, rage);
    select(&mut source, vec![TargetRef::Player(P1)]);
    let printed = &source.state().objects[&rage].base_abilities[0];
    let resolved = &offer(&source, rage).1.ability;
    let tail = resolved
        .sub_ability
        .as_ref()
        .unwrap()
        .sub_ability
        .as_ref()
        .unwrap();
    assert!(matches!(tail.effect, Effect::AddRestriction { .. }));
    let (r, id, _, _) = clean(BURST, false);
    assert_eq!(tail.source_id, id);
    assert_eq!(tail.controller, P0);
    // Borrow only the restriction, leaving Rage's uncounterable static behind.
    let restriction = printed
        .sub_ability
        .as_ref()
        .unwrap()
        .sub_ability
        .as_ref()
        .unwrap();
    assert_eq!(*restriction.effect, tail.effect);
    let attach_definition = |s: &mut GameState| {
        let spell = s.objects.get_mut(&id).unwrap();
        let def = &mut Arc::make_mut(&mut spell.base_abilities)[0];
        def.sub_ability.as_mut().unwrap().sub_ability = Some(restriction.clone());
        spell.abilities = spell.base_abilities.clone();
    };
    if include_pending {
        check_fork(&r, "bound restriction tail", Declaration, |s| {
            attach_definition(s);
            pending(s).ability.sub_ability.as_mut().unwrap().sub_ability = Some(tail.clone());
        });
    } else {
        check_fork(
            &r,
            "definition restriction tail",
            Declaration,
            attach_definition,
        );
    }
}

#[test]
fn damage_bound_restriction_tail() {
    check_restriction_tail(true);
}

#[test]
fn damage_definition_restriction_tail() {
    check_restriction_tail(false);
}

#[test]
fn damage_pending_tree() {
    for child in [false, true] {
        let (r, _, _, _) = clean(BURST, false);
        for fault in 0..26 {
            check_fork(&r, &format!("H2 child={child} {fault}"), Declaration, |s| {
                let a = &mut pending(s).ability;
                let node = if child {
                    a.sub_ability.as_mut().unwrap()
                } else {
                    a
                };
                match fault {
                    0 | 1 => change_amount(&mut node.effect, QuantityExpr::Fixed { value: -fault }),
                    2 => change_amount(
                        &mut node.effect,
                        QuantityExpr::Ref {
                            qty: engine::types::ability::QuantityRef::LifeAboveStarting,
                        },
                    ),
                    3 => node.effect = Effect::NoOp,
                    4 => node.condition = Some(AbilityCondition::additional_cost_paid_any()),
                    5 => {
                        node.sub_link = if child {
                            SubAbilityLink::ContinuationStep
                        } else {
                            SubAbilityLink::SequentialSibling
                        }
                    }
                    6 => change_filter(&mut node.effect, TargetFilter::Player),
                    7 => node.optional = true,
                    8 => node.optional_targeting = true,
                    9 => node.repeat_for = Some(QuantityExpr::Fixed { value: 2 }),
                    10 => {
                        node.unless_pay = Some(UnlessPayModifier {
                            kind: Default::default(),
                            payer: TargetFilter::Controller,
                            cost: mana_one(),
                        })
                    }
                    11 => node.forward_result = true,
                    12 => node.player_scope = Some(PlayerFilter::Opponent),
                    13 => node.target_choice_timing = TargetChoiceTiming::Resolution,
                    14 => node
                        .target_constraints
                        .push(TargetSelectionConstraint::DifferentTargetPlayers),
                    15 => node.multi_target = Some(MultiTargetSpec::fixed(1, 2)),
                    16 => node.distribution = Some(vec![(TargetRef::Player(P1), 1)]),
                    17 => node.distribute = Some(DistributionUnit::Damage),
                    18 => node.else_ability = Some(node.clone()),
                    19 => node.targets.push(TargetRef::Player(P0)),
                    20 if child => node.sub_ability = Some(node.clone()),
                    20 => node.sub_ability = None,
                    21 if child => node.source_id = ObjectId(0),
                    21 => node.targets.clear(),
                    22 if child => node.controller = P1,
                    22 => node.target_chooser = Some(TargetFilter::Player),
                    23 => node.optional_player = Some(TargetFilter::Player),
                    24 => node.scoped_player = Some(P1),
                    _ => node.chosen_x = Some(1),
                }
            });
        }
    }
}

#[test]
fn damage_redactions_and_recast() {
    let (mut r, id, _, _) = clean(BURST, false);
    let first = expected_offer(&r, id, "{4}", single(), Some([4, 2]));
    assert_eq!(first, choice(&r, P0)["interaction_id"]);
    redactions(&r, id);
    r.act(GameAction::CancelCast).unwrap();
    legacy(&r);
    assert!(r.state().stack.is_empty());
    assert_eq!(zone(&r, id), Zone::Hand);
    assert_eq!(r.state().players[0].mana_pool.total(), 7);
    assert!(r.state().objects[&id].kickers_paid.is_empty());
    cast(&mut r, id);
    select(&mut r, vec![TargetRef::Player(P0)]);
    assert_ne!(first, expected_offer(&r, id, "{4}", single(), Some([4, 2])));
    answer(&mut r, 1);
    assert_eq!(
        finished(&r, id, &[], 1).unwrap().targets,
        [TargetRef::Player(P0)]
    );
    resolve(&mut r, id);
    assert_eq!(r.state().players[0].life, 18);
}

#[test]
fn damage_delegated() {
    for delegated in [false, true] {
        for action in [
            GameAction::DecideOptionalCost { index: 0 },
            GameAction::DecideOptionalCost { index: 1 },
            GameAction::CancelCast,
        ] {
            let (mut r, id, seat) = kicker_with_controller(BURST, delegated);
            assert_eq!(authorized_submitters(r.state()), [seat]);
            let view = choice(&r, seat);
            for (i, n) in [4, 2].into_iter().enumerate() {
                assert_eq!(
                    view["outcomes"][i]["label"]["damage_instruction"]["amount"],
                    n
                );
            }
            let before = checkpoint(r.state());
            assert!(apply(
                r.state_mut(),
                if delegated { P0 } else { P1 },
                action.clone()
            )
            .is_err());
            assert_eq!(checkpoint(r.state()), before);
            apply(r.state_mut(), seat, action.clone()).unwrap();
            assert!(wire(r.state(), Some(seat))["derived"]
                .get("choice_presentation")
                .is_none());
            if matches!(action, GameAction::CancelCast) {
                assert_eq!(zone(&r, id), Zone::Hand);
                assert!(r.state().stack.is_empty());
                continue;
            }
            let paid = matches!(action, GameAction::DecideOptionalCost { index: 0 });
            let a = finished(
                &r,
                id,
                if paid { &[First] } else { &[] },
                if paid { 5 } else { 1 },
            )
            .unwrap();
            assert_eq!(a.targets, [TargetRef::Player(P1)]);
            assert_eq!(a.controller, P0);
        }
    }
}

#[test]
fn damage_shield() {
    use engine::types::ability::{PreventionAmount, ShieldKind};
    for i in [0, 1] {
        let (mut s, id) = board(BURST, "WRRRRR");
        let hands = card(&mut s, P0, "Mending Hands", Zone::Hand);
        let mut r = start(s, hands);
        select(&mut r, vec![TargetRef::Player(P1)]);
        resolve(&mut r, hands);
        let shield = |r: &GameRunner| {
            r.state()
                .pending_damage_replacements
                .iter()
                .filter(|d| !d.is_consumed)
                .map(|d| d.shield_kind)
                .collect::<Vec<_>>()
        };
        let next = |n| ShieldKind::Prevention {
            amount: PreventionAmount::Next(n),
        };
        assert_eq!(shield(&r), [next(4)]);
        cast(&mut r, id);
        select(&mut r, vec![TargetRef::Player(P1)]);
        expected_offer(&r, id, "{4}", single(), Some([4, 2]));
        answer(&mut r, i);
        finished(
            &r,
            id,
            if i == 0 { &[First] } else { &[] },
            if i == 0 { 5 } else { 1 },
        );
        resolve(&mut r, id);
        assert_eq!(r.state().players[1].life, 20);
        assert_eq!(shield(&r), if i == 0 { vec![] } else { vec![next(2)] });
    }
}

#[test]
fn damage_target_tax() {
    for taxed in [false, true] {
        for i in [0, 1] {
            let (mut s, id) = board(BURST, "RRRRR");
            let terror = card(&mut s, P1, "Terror of the Peaks", Zone::Battlefield);
            let mut r = start(s, id);
            select(
                &mut r,
                vec![if taxed {
                    TargetRef::Object(terror)
                } else {
                    TargetRef::Player(P1)
                }],
            );
            assert_eq!(
                offer(&r, id).1.deferred_required_additional_cost.is_some(),
                taxed
            );
            expected_offer(&r, id, "{4}", single(), (!taxed).then_some([4, 2]));
            if taxed {
                let mut fork = r.state().clone();
                pending(&mut fork).deferred_required_additional_cost = None;
                assert_eq!(
                    wire(&fork, Some(P0))["derived"]["choice_presentation"]["outcomes"],
                    choice(&r, P0)["outcomes"]
                );
            }
            answer(&mut r, i);
            finished(
                &r,
                id,
                if i == 0 { &[First] } else { &[] },
                if i == 0 { 5 } else { 1 },
            );
            assert_eq!(r.state().players[0].life, if taxed { 17 } else { 20 });
        }
    }
}

#[test]
fn damage_kicked_reduction() {
    use engine::types::counter::CounterType;
    for owner in [P0, P1] {
        for i in [0, 1] {
            let (mut s, id) = board(BURST, "RRRRR");
            let gecko = card(&mut s, owner, "Vine Gecko", Zone::Battlefield);
            let mut r = start(s, id);
            select(&mut r, vec![TargetRef::Player(P1)]);
            expected_offer(&r, id, "{4}", single(), Some([4, 2]));
            answer(&mut r, i);
            let reduced = owner == P0 && i == 0;
            finished(
                &r,
                id,
                if i == 0 { &[First] } else { &[] },
                if i == 1 {
                    1
                } else if reduced {
                    4
                } else {
                    5
                },
            );
            assert_eq!(r.state().stack.len(), 1 + usize::from(reduced));
            if reduced {
                r.resolve_top();
            }
            assert_eq!(
                r.state().objects[&gecko]
                    .counters(Reader::Outside)
                    .get(&CounterType::Plus1Plus1)
                    .copied()
                    .unwrap_or(0),
                u32::from(reduced)
            );
            resolve(&mut r, id);
            assert_eq!(r.state().players[1].life, if i == 0 { 16 } else { 18 });
        }
    }
}

#[test]
fn damage_live_substitutions() {
    for (owner, delve, fuel) in [
        (P0, false, false),
        (P1, false, false),
        (P0, true, true),
        (P0, true, false),
    ] {
        for i in [0, 1] {
            let (mut s, id) = board(BURST, "RRRRR");
            let statue = card(&mut s, owner, "Inspiring Statuary", Zone::Battlefield);
            let payment = if delve {
                card(&mut s, P0, "Teval, Arbiter of Virtue", Zone::Battlefield);
                fuel.then(|| card(&mut s, P0, "Forest", Zone::Graveyard))
            } else {
                Some(card(&mut s, P0, CHALICE, Zone::Battlefield))
            };
            let mut r = build(s);
            bind_interaction_authority(r.state_mut(), InteractionSessionId("substitute".into()))
                .unwrap();
            r.state_mut().objects.get_mut(&statue).unwrap().tapped = delve;
            cast(&mut r, id);
            select(&mut r, vec![TargetRef::Player(P1)]);
            let p = offer(&r, id).1;
            assert!(p.additional_cost_payment_mode.is_none());
            assert!(!p.ability.context.additional_cost_paid);
            assert!(p.ability.context.additional_cost_payments.is_empty());
            let available = owner == P0 && payment.is_some();
            expected_offer(&r, id, "{4}", single(), (!available).then_some([4, 2]));
            answer(&mut r, i);
            if available {
                assert!(
                    matches!(
                        r.state().waiting_for,
                        WaitingFor::ManaPayment {
                            convoke_mode: Some(ConvokeMode::Improvise),
                            ..
                        }
                    ),
                    "{}",
                    r.waiting_for_kind()
                );
                if i == 0 {
                    let object_id = payment.unwrap();
                    r.act(GameAction::TapForConvoke {
                        object_id,
                        mana_type: ManaType::Colorless,
                    })
                    .unwrap();
                    assert!(matches!(
                        r.state().waiting_for,
                        WaitingFor::ManaPayment { .. }
                    ));
                    let p = r.state().pending_cast.as_ref().unwrap();
                    assert!(p.convoked_creatures.is_empty());
                    assert_eq!(p.delved_cards.contains(&object_id), delve);
                    assert!(r.state().players[0]
                        .mana_pool
                        .units()
                        .any(|u| u.is_convoke_payment()));
                }
                r.act(GameAction::PassPriority).unwrap();
            }
            let spent = if i == 1 {
                1
            } else if available {
                4
            } else {
                5
            };
            finished(&r, id, if i == 0 { &[First] } else { &[] }, spent);
            assert_eq!(r.state().players[0].mana_pool.total(), 5 - spent as usize);
            if delve {
                if let Some(card) = payment {
                    assert_eq!(
                        zone(&r, card),
                        if i == 0 { Zone::Exile } else { Zone::Graveyard }
                    );
                }
                assert_eq!(r.state().stack.len(), 2);
                r.resolve_top();
                assert_eq!(r.state().players[0].life, 19);
            } else {
                assert_eq!(
                    r.state().objects[&payment.unwrap()].tapped,
                    available && i == 0
                );
            }
            resolve(&mut r, id);
            assert_eq!(r.state().players[1].life, if i == 0 { 16 } else { 18 });
        }
    }
}

#[test]
fn damage_structural_exclusions() {
    for (name, cost, budget) in [
        ("Fight with Fire", "{5}{R}", "RRRRRRRRR"),
        ("Urza's Rage", "{8}{R}", "RRRRRRRRRRRR"),
        ("Scorching Lava", "{R}", "RRR"),
        ("Gift of Growth", "{2}", "GGGG"),
    ] {
        let (mut s, id) = board(name, budget);
        let dino = card(&mut s, P1, DINO, Zone::Battlefield);
        let bears = card(&mut s, P1, BEARS, Zone::Battlefield);
        let mut r = build(s);
        bind_interaction_authority(r.state_mut(), InteractionSessionId("negative".into())).unwrap();
        r.state_mut().objects.get_mut(&bears).unwrap().tapped = true;
        cast(&mut r, id);
        let target = match name {
            "Urza's Rage" => TargetRef::Player(P1),
            "Gift of Growth" => TargetRef::Object(bears),
            _ => TargetRef::Object(dino),
        };
        select(&mut r, vec![target]);
        let a = &offer(&r, id).1.ability;
        let sub = a.sub_ability.as_ref().unwrap();
        match name {
            "Fight with Fire" => {
                assert_eq!(sub.multi_target, Some(MultiTargetSpec::fixed(0, 10)));
                assert_eq!(sub.distribute, Some(DistributionUnit::Damage));
                assert_eq!(
                    sub.effect.target_filter(),
                    Some(&TargetFilter::ParentTarget)
                );
            }
            "Urza's Rage" => assert!(matches!(
                sub.sub_ability.as_ref().unwrap().effect,
                Effect::AddRestriction { .. }
            )),
            "Scorching Lava" => assert!(matches!(sub.effect, Effect::Unimplemented { .. })),
            _ => assert!(matches!(
                sub.sub_ability.as_ref().unwrap().condition,
                Some(AbilityCondition::AdditionalCostPaidInstead)
            )),
        }
        typed(&r, id, cost, single());
        r.act(GameAction::CancelCast).unwrap();
        assert_eq!(zone(&r, id), Zone::Hand);
        assert_eq!(r.state().players[0].mana_pool.total(), budget.len());
        assert!(r.state().objects[&bears].tapped);
    }
}

#[test]
fn damage_draw_swap_and_rider() {
    for blink in [false, true] {
        for i in [0, 1] {
            let (mut s, id) = if blink {
                board("Blink of an Eye", "UUUU")
            } else {
                board("Field Research", "UUUUUU")
            };
            for _ in 0..4 {
                card(&mut s, P0, "Forest", Zone::Library);
            }
            let dino = card(&mut s, P1, DINO, Zone::Battlefield);
            card(&mut s, P1, BEARS, Zone::Battlefield);
            let mut r = start(s, id);
            if blink {
                select(&mut r, vec![TargetRef::Object(dino)]);
            }
            let sub = offer(&r, id).1.ability.sub_ability.as_ref().unwrap();
            assert!(matches!(sub.effect, Effect::Draw { .. }));
            assert!(if blink {
                matches!(
                    sub.condition,
                    Some(AbilityCondition::AdditionalCostPaid { .. })
                )
            } else {
                matches!(
                    sub.condition,
                    Some(AbilityCondition::AdditionalCostPaidInstead)
                )
            });
            typed(&r, id, if blink { "{1}{U}" } else { "{2}{U}" }, single());
            answer(&mut r, i);
            finished(
                &r,
                id,
                if i == 0 { &[First] } else { &[] },
                if blink { [4, 2][i] } else { [6, 3][i] },
            );
            resolve(&mut r, id);
            assert_eq!(
                r.state().players[0].hand.len(),
                if blink { 1 - i } else { 3 - i }
            );
            if blink {
                assert_eq!(zone(&r, dino), Zone::Hand);
            }
        }
    }
}

#[test]
fn damage_paid_objects() {
    let (mut s, id) = board(BURST, "RRRRR");
    card(&mut s, P0, "Anhelo, the Painter", Zone::Battlefield);
    let bears = card(&mut s, P0, BEARS, Zone::Battlefield);
    let mut paid = start(s, id);
    queued(&paid, id, Origin::Casualty, 0);
    answer(&mut paid, 0);
    payment(&mut paid, &[bears]);
    typed(&paid, id, "{4}", single());
    answer(&mut paid, 1);
    payment(&mut paid, &[bears]);
    if matches!(paid.state().waiting_for, WaitingFor::TargetSelection { .. }) {
        select(&mut paid, vec![TargetRef::Player(P1)]);
    }
    let a = finished(&paid, id, &[], 1).unwrap();
    let snapshot = a.cost_paid_object.clone().unwrap();
    assert!(!a.cost_paid_objects.is_empty());
    let stamp = paid.state().objects[&id]
        .cast_cost_paid_object
        .clone()
        .unwrap();
    let (r, spell, _, _) = clean(BURST, false);
    for fault in 0..6 {
        check_fork(
            &r,
            &format!("paid object {fault}"),
            Declaration,
            |s| match fault {
                0 => pending(s).ability.cost_paid_object = Some(snapshot.clone()),
                1 => pending(s).ability.cost_paid_objects = a.cost_paid_objects.clone(),
                2 => pending(s)
                    .ability
                    .cost_paid_objects
                    .push(CostPaidObjectRecord::MembershipOnly(bears)),
                3 => s.objects.get_mut(&spell).unwrap().cast_cost_paid_object = Some(stamp.clone()),
                4 => {
                    pending(s)
                        .ability
                        .sub_ability
                        .as_mut()
                        .unwrap()
                        .cost_paid_object = Some(snapshot.clone())
                }
                _ => {
                    pending(s)
                        .ability
                        .sub_ability
                        .as_mut()
                        .unwrap()
                        .cost_paid_objects = a.cost_paid_objects.clone()
                }
            },
        );
    }
    // Diagnostic only. No assertion depends on losing the original target.
    for _ in 0..3 {
        if paid.state().stack.is_empty()
            || !matches!(paid.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        paid.resolve_top();
        keep_targets(&mut paid);
        eprintln!(
            "Casualty trace: {} entries, {}, life {:?}, targets {:?}",
            paid.state().stack.len(),
            paid.waiting_for_kind(),
            paid.state()
                .players
                .iter()
                .map(|p| p.life)
                .collect::<Vec<_>>(),
            paid.state()
                .stack
                .iter()
                .filter_map(|e| match &e.kind {
                    StackEntryKind::Spell {
                        ability: Some(a), ..
                    } => Some(&a.targets),
                    _ => None,
                })
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn damage_effective_grant() {
    let (mut s, id) = board(BURST, "RRRRR");
    let anhelo = card(&mut s, P0, "Anhelo, the Painter", Zone::Battlefield);
    card(&mut s, P0, BEARS, Zone::Battlefield);
    let mut r = start(s, id);
    assert_eq!(
        queued(&r, id, Origin::Casualty, 0).grant_source,
        Some(anhelo)
    );
    answer(&mut r, 1);
    select(&mut r, vec![TargetRef::Player(P1)]);
    typed(&r, id, "{4}", single());
    let (mut prior_board, _) = board(BURST, "RRRRR");
    let spell = card(&mut prior_board, P0, BURST, Zone::Hand);
    assert_ne!(spell, id);
    let mut prior = start(prior_board, spell);
    select(&mut prior, vec![TargetRef::Player(P1)]);
    answer(&mut prior, 1);
    finished(&prior, spell, &[], 1);
    let mut fork = r.state().clone();
    fork.spells_cast_this_turn_by_player = prior.state().spells_cast_this_turn_by_player.clone();
    let view = &wire(&fork, Some(P0))["derived"]["choice_presentation"];
    for (i, n) in [4, 2].into_iter().enumerate() {
        assert_eq!(
            view["outcomes"][i]["label"]["damage_instruction"]["amount"],
            n
        );
    }
}
