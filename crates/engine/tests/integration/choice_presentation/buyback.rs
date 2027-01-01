use super::kicker::{
    answer, board, capture, cascade_hit, cast, finished, hidden_offer, keep_targets,
    kicker_with_controller, legacy, offer, pay_cards, payment, pool, queued, queued_and_printed,
    required_price_offer, resolved, response, select, single, start, target_if_needed, typed, zone,
    BEARS, LION,
};
use super::*;
use engine::types::ability::{
    AdditionalCost, AdditionalCostInstancePayment as Payment, AdditionalCostOrigin as Origin,
    AdditionalCostRepeatability as Repeat, ResolvedAbility,
};
use engine::types::game_state::{
    CastingPermissionIndex, CastingVariant, PendingCast, SpellAlternativeCostElection as Election,
    SpellCostSource, StackEntryKind,
};
use engine::types::keywords::{BuybackCost, GiftKind, Keyword};
use engine::types::mana::parse_mtgjson_mana_cost as price;
pub(super) const DRAW: &str = "Whispers of the Muse";
const BOUNCE: &str = "Capsize";
const TAP: &str = "Mind Games";
fn mana_cost(c: &str) -> AbilityCost {
    AbilityCost::Mana { cost: price(c) }
}

pub(super) fn optional(c: &str) -> AdditionalCost {
    AdditionalCost::Optional {
        cost: mana_cost(c),
        repeatability: Repeat::Once,
        printed_additional_cost_ordinal: None,
    }
}

pub(super) fn presented(r: &GameRunner, id: ObjectId, c: &str) -> Value {
    let state = r.state();
    let (cost, p) = offer(r, id);
    assert_eq!(cost, &optional(c));
    assert!(matches!(
        state.waiting_for,
        WaitingFor::OptionalCostChoice {
            origin: Origin::Other,
            gift_kind: None,
            times_kicked: 0,
            ..
        }
    ));
    assert!(
        p.additional_cost_prompt.is_none()
            && p.paying_additional_cost.is_none()
            && p.additional_cost_queue.is_empty()
            && p.additional_cost_flow.is_none()
            && !p.deferred_target_selection
    );
    assert_eq!(p.additional_cost_source, SpellCostSource::Other);
    let obj = &state.objects[&id];
    assert_eq!(obj.zone, p.origin_zone);
    let face = state
        .card_db
        .as_ref()
        .unwrap()
        .get_face_by_printed_ref(obj.printed_ref.as_ref().unwrap())
        .unwrap();
    assert_eq!(face.additional_cost.as_ref(), Some(cost));
    assert!(face
        .keywords
        .contains(&Keyword::Buyback(BuybackCost::Mana(price(c)))));
    let entries = state
        .stack
        .iter()
        .filter(|e| e.id == id)
        .collect::<Vec<_>>();
    let [entry] = entries.as_slice() else {
        panic!("expected one announcement")
    };
    assert_eq!((entry.controller, entry.source_id), (P0, id));
    assert!(matches!(entry.kind, StackEntryKind::Spell {
        ability:None, actual_mana_spent:0, card_id, casting_variant
    } if card_id==p.card_id && casting_variant==p.casting_variant));
    keyword_view(r, id, c, "Buyback")
}

pub(super) fn keyword_view(r: &GameRunner, id: ObjectId, c: &str, keyword: &str) -> Value {
    family_view(
        r,
        id,
        json!({"type":"Once","cost":{"type":keyword,"cost":price(c)}}),
    )
}
pub(super) fn family_view(r: &GameRunner, id: ObjectId, family: Value) -> Value {
    binary_view(r, id, json!({"type":"PayKeywordCost","family":family}))
}

pub(super) fn binary_view(r: &GameRunner, id: ObjectId, question: Value) -> Value {
    let state = r.state();
    let obj = &state.objects[&id];
    let before = checkpoint(state);
    let seats = authorized_submitters(state);
    let [seat] = seats.as_slice() else {
        panic!("not unique")
    };
    let seat = *seat;
    let view = choice(r, seat);
    for viewer in state.players.iter().map(|p| Some(p.id)).chain([None]) {
        let filtered = filter_state_for_viewer(state, viewer.unwrap_or(P0));
        let frame =
            serde_json::to_value(ClientGameStateRef::wrap_filtered(state, &filtered, viewer))
                .unwrap();
        assert_eq!(
            frame["derived"].get("choice_presentation"),
            (viewer == Some(seat)).then_some(&view)
        );
    }
    let outcomes = ["Accept", "Decline"].map(|kind| {
        json!({
            "answer":{"type":kind}, "label":{"type":kind},
            "tone":"neutral", "remembered_label":null
        })
    });
    let mut expected = json!({
        "question":question,
        "source":{"name":obj.name,"object_id":id},
        "trigger_events":[], "done_steps":[], "later_steps":[],
        "default_answer":null, "outcomes":outcomes
    });
    if state.interaction_session_id.is_some() {
        assert_eq!(state.active_interaction_slots.len(), 1);
        expected["interaction_id"] = json!(state.active_interaction_slots[0].interaction_id);
    }
    assert_eq!(view, expected);
    assert_eq!(view, choice(r, seat));
    assert_eq!(before, checkpoint(state));
    view["interaction_id"].clone()
}

pub(super) fn project(state: &GameState, filtered: &GameState, seat: PlayerId) -> Value {
    serde_json::to_value(ClientGameStateRef::wrap_filtered(
        state,
        filtered,
        Some(seat),
    ))
    .unwrap()["derived"]["choice_presentation"]
        .clone()
}

pub(super) fn withheld(state: &GameState) {
    let before = checkpoint(state);
    for seat in state.players.iter().map(|p| Some(p.id)).chain([None]) {
        assert!(wire(state, seat)["derived"]
            .get("choice_presentation")
            .is_none());
        let filtered = filter_state_for_viewer(state, seat.unwrap_or(P0));
        let frame = serde_json::to_value(ClientGameStateRef::wrap_filtered(state, &filtered, seat))
            .unwrap();
        assert!(frame["derived"].get("choice_presentation").is_none());
    }
    assert_eq!(before, checkpoint(state));
}

pub(super) fn pending(state: &mut GameState) -> &mut PendingCast {
    let WaitingFor::OptionalCostChoice { pending_cast, .. } = &mut state.waiting_for else {
        panic!()
    };
    pending_cast
}

fn finish(r: &mut GameRunner, id: ObjectId, i: usize, spent: u32) -> &ResolvedAbility {
    let p = offer(r, id).1;
    let mut records = p.ability.context.additional_cost_payments.clone();
    let targets = p.ability.targets.clone();
    // The selected sacrifice is reserved until the cost is actually paid.
    for prior in &mut records {
        assert_eq!((prior.origin, prior.objects_paid), (Origin::Casualty, 0));
        prior.objects_paid = 1;
    }
    if i == 0 {
        records.push(Payment::new(Origin::Other, 1));
    }
    answer(r, i);
    if matches!(r.state().waiting_for, WaitingFor::ChooseXValue { .. }) {
        assert_eq!(r.state().objects[&id].name, "Wurmcalling");
        r.act(GameAction::ChooseX { value: 1 }).unwrap();
    }
    let a = finished(r, id, &[], spent).unwrap();
    assert_eq!(a.targets, targets);
    assert_eq!(a.context.additional_cost_payments, records);
    assert_eq!(r.state().objects[&id].additional_cost_payments, records);
    legacy(r);
    a
}

fn spell(name: &str, budget: &str) -> (GameRunner, ObjectId) {
    let (s, id) = board(name, budget);
    (start(s, id), id)
}

fn targeted(name: &str, budget: &str) -> (GameRunner, ObjectId, ObjectId) {
    let (mut s, id) = board(name, budget);
    let bears = card(&mut s, P0, BEARS, Zone::Battlefield);
    card(&mut s, P0, LION, Zone::Battlefield);
    let mut r = start(s, id);
    select(&mut r, vec![TargetRef::Object(bears)]);
    (r, id, bears)
}

#[test]
fn direct_target() {
    for i in [0, 1] {
        for (name, budget, c, base) in [(BOUNCE, "CCCCUU", "{3}", 3), (TAP, "CCUU", "{2}{U}", 1)] {
            let (mut r, id, bears) = targeted(name, budget);
            presented(&r, id, c);
            assert_eq!(offer(&r, id).1.ability.targets, [TargetRef::Object(bears)]);
            finish(&mut r, id, i, base + if i == 0 { 3 } else { 0 });
            r.resolve_top();
            resolved(&r);
            if name == BOUNCE {
                assert_eq!(zone(&r, bears), Zone::Hand)
            } else {
                assert!(r.state().objects[&bears].tapped);
                let lion = r.state().objects.values().find(|o| o.name == LION).unwrap();
                assert_eq!(lion.zone, Zone::Battlefield);
                assert!(!lion.tapped);
            }
            assert_eq!(
                zone(&r, id),
                if i == 0 { Zone::Hand } else { Zone::Graveyard }
            );
        }
    }
    let (mut r, id, bears) = targeted(BOUNCE, "CUU");
    assert!(finished(&r, id, &[], 3)
        .unwrap()
        .context
        .additional_cost_payments
        .is_empty());
    r.resolve_top();
    assert_eq!(zone(&r, bears), Zone::Hand);
    assert_eq!(zone(&r, id), Zone::Graveyard);
}

#[test]
fn draw_offer() {
    for i in [0, 1] {
        for bound in [true, false] {
            let (s, id) = board(DRAW, "CCCCCU");
            let mut r = if bound {
                start(s, id)
            } else {
                let mut r = build(s);
                cast(&mut r, id);
                r
            };
            let top = *r.state().library_of(P0).front().unwrap();
            let p = offer(&r, id).1;
            assert!(p.ability.targets.is_empty() && p.casting_permission_index.is_none());
            assert_eq!(p.alternative_cost_election, Election::Undecided);
            assert_eq!(presented(&r, id, "{5}").is_string(), bound);
            assert_binary_answers(&r);
            assert!(r.state().objects[&id].casting_permissions.is_empty());
            let mut broken = r.state().clone();
            pending(&mut broken).casting_permission_index = Some(CastingPermissionIndex(0));
            withheld(&broken);
            finish(&mut r, id, i, if i == 0 { 6 } else { 1 });
            r.resolve_top();
            resolved(&r);
            assert_eq!(zone(&r, top), Zone::Hand);
            assert_eq!(
                zone(&r, id),
                if i == 0 { Zone::Hand } else { Zone::Graveyard }
            );
        }
        let (mut r, id) = spell("Wurmcalling", "CCCGG");
        presented(&r, id, "{2}{G}");
        assert!(offer(&r, id).1.ability.chosen_x.is_none());
        finish(&mut r, id, i, if i == 0 { 5 } else { 2 });
        assert_eq!(
            finished(&r, id, &[], if i == 0 { 5 } else { 2 })
                .unwrap()
                .chosen_x,
            Some(1)
        );
    }
}

#[test]
fn foretold_four_branches() {
    for alt in [0, 1] {
        for i in [0, 1] {
            let (mut s, id) = board(DRAW, "CCCCCU");
            let grant = card(&mut s, P0, "As Foretold", Zone::Battlefield);
            s.with_counter(grant, engine::types::counter::CounterType::Time, 1);
            let mut r = start(s, id);
            super::casting_cost::zero(&r, id);
            let (cost, p) = offer(&r, id);
            assert_eq!(
                *cost,
                AdditionalCost::Choice(vec![mana_cost("{0}"), mana_cost("{U}")])
            );
            assert_eq!(p.additional_cost_flow, Some(optional("{5}")));
            answer(&mut r, alt);
            presented(&r, id, "{5}");
            assert_binary_answers(&r);
            assert_eq!(
                offer(&r, id).1.alternative_cost_election,
                if alt == 0 {
                    Election::Accepted
                } else {
                    Election::Declined
                }
            );
            for election in [Election::Legacy, Election::Offered, Election::Undecided] {
                if alt == 0 && election == Election::Undecided {
                    continue;
                }
                let mut bad = r.state().clone();
                pending(&mut bad).alternative_cost_election = election;
                withheld(&bad);
            }
            let ability = finish(&mut r, id, i, alt as u32 + if i == 0 { 5 } else { 0 });
            assert_eq!(
                ability.context.alt_cost_grant_source,
                (alt == 0).then_some(grant)
            );
            assert_eq!(
                r.state().alt_cost_grant_permissions_used.contains(&grant),
                alt == 0
            );
        }
    }
}

#[test]
fn provisional_announcement() {
    let (r, id, bears) = targeted(BOUNCE, "CCCCUU");
    presented(&r, id, "{3}");
    check_announcement(&r, id, bears);
}
pub(super) fn check_announcement(r: &GameRunner, id: ObjectId, bears: ObjectId) {
    let ability = offer(r, id).1.ability.clone();
    for change in 0..13 {
        let mut state = r.state().clone();
        let e = &mut state.stack[0];
        let StackEntryKind::Spell {
            card_id,
            ability: a,
            actual_mana_spent,
            casting_variant,
        } = &mut e.kind
        else {
            panic!()
        };
        match change {
            0 => state.stack.clear(),
            1 => e.id = bears,
            2 => {
                e.kind = StackEntryKind::ActivatedAbility {
                    source_id: id,
                    ability: ability.clone(),
                }
            }
            3 => card_id.0 ^= 1,
            4 => e.controller = P1,
            5 => e.source_id = bears,
            6 => *a = Some(ability.clone()),
            7 => *actual_mana_spent = 1,
            8 => *casting_variant = CastingVariant::Adventure,
            _ => {
                let mut other = e.clone();
                if change >= 11 {
                    other.controller = P1
                };
                state.stack.insert(change % 2, other);
                assert_eq!(state.stack.iter().filter(|e| e.id == id).count(), 2);
            }
        }
        withheld(&state);
    }
}

#[test]
fn occurrence_authority() {
    let (r, id) = spell(DRAW, "CCCCCU");
    presented(&r, id, "{5}");
    for change in 0..5 {
        let mut state = r.state().clone();
        let slots = &mut state.active_interaction_slots;
        assert_eq!(slots.len(), 1);
        assert_eq!(slots[0].semantic_owner, P0.0);
        match change {
            0 => slots.clear(),
            1 => slots.push(slots[0].clone()),
            2 => state.interaction_session_id = Some(InteractionSessionId(String::new())),
            3 => state.next_interaction_serial = "0".into(),
            _ => state.next_interaction_serial = "x".into(),
        }
        withheld(&state);
    }
}

#[test]
fn unusable_occurrence() {
    use engine::game::interaction::{derive_viewer_interaction, MAX_INTERACTION_STRING_LEN};

    let (r, id) = spell(DRAW, "CCCCCU");
    presented(&r, id, "{5}");
    for invalid in [
        String::new(),
        "  ".into(),
        "a".repeat(MAX_INTERACTION_STRING_LEN + 1),
    ] {
        let mut state = r.state().clone();
        state.active_interaction_slots[0].interaction_id.0 = invalid;
        // Slot ownership and lookup still agree. Only the occurrence ID is unusable.
        let filtered = filter_state_for_viewer(&state, P0);
        let interaction = derive_viewer_interaction(&state, &filtered, P0);
        assert_eq!(
            interaction.interaction_ids,
            [state.active_interaction_slots[0].interaction_id.clone()]
        );
        withheld(&state);
    }
}

#[test]
fn filtered_binding() {
    let (r, id, _) = targeted(BOUNCE, "CCCCUU");
    presented(&r, id, "{3}");
    check_filtered(&r, id, keyword("{4}"));
}
pub(super) fn check_filtered(r: &GameRunner, id: ObjectId, wrong: Keyword) {
    let state = r.state();
    let mut expected = choice(r, P0);
    for change in 0..24 {
        let mut filtered = filter_state_for_viewer(state, P0);
        assert_eq!(project(state, &filtered, P0), expected);
        let WaitingFor::OptionalCostChoice {
            player,
            pending_cast: p,
            cost,
            origin,
            gift_kind,
            times_kicked,
        } = &mut filtered.waiting_for
        else {
            panic!()
        };
        let o = filtered.objects.get_mut(&id).unwrap();
        match change {
            0 => *player = P1,
            1 => p.object_id = ObjectId(0),
            2 => p.card_id.0 ^= 1,
            3 => {
                *origin = if *origin == Origin::Casualty {
                    Origin::Bargain
                } else {
                    Origin::Casualty
                }
            }
            4 => *gift_kind = Some(GiftKind::Card),
            5 => *cost = optional("{4}"),
            6 => *times_kicked = 1,
            7 => filtered.waiting_for = WaitingFor::Priority { player: P0 },
            8 => {
                filtered.objects.remove(&id);
            }
            9 => o.id = ObjectId(0),
            10 => o.card_id.0 ^= 1,
            11 => o.incarnation += 1,
            12 => o.zone = Zone::Library,
            13 => o.name = "Hidden".into(),
            14 => o.face_down = true,
            15 => o.display_visible_to_viewer = false,
            16 => o.is_token = true,
            17 => o.is_copy = true,
            18 => {
                o.layer1_copy_effect = Some(engine::types::ability::CopyEffectInstanceRef {
                    continuous_effect_id: 1,
                    modification_index: 0,
                })
            }
            19 => o.printed_ref = None,
            20 => o.keywords.clear(),
            21 => o.keywords = vec![wrong.clone()],
            22 => o.base_printed_ref.as_mut().unwrap().face_name.clear(),
            _ => {
                o.base_printed_ref = None;
                expected["source"] = Value::Null;
                assert_eq!(project(state, &filtered, P0), expected);
                continue;
            }
        }
        let frame = serde_json::to_value(ClientGameStateRef::wrap_filtered(
            state,
            &filtered,
            Some(P0),
        ))
        .unwrap();
        assert!(
            frame["derived"].get("choice_presentation").is_none(),
            "filtered {change}"
        );
    }
}

fn keyword(c: &str) -> Keyword {
    Keyword::Buyback(BuybackCost::Mana(price(c)))
}

#[test]
fn buyback_grant_attribution() {
    use engine::types::ability::{ContinuousModification, Duration};
    use engine::types::game_state::{NextSpellModifier, PendingNextSpellModifier};

    for (name, budget, cost, printed) in [
        (BOUNCE, "CCCCUU", "{3}", true),
        ("Undergrowth", "CCRG", "{2}{R}", false),
    ] {
        let (mut s, id) = board(name, budget);
        let source = card(&mut s, P0, "Witherbloom, the Balancer", Zone::Battlefield);
        let bears = card(&mut s, P0, BEARS, Zone::Battlefield);
        let mut r = start(s, id);
        if printed {
            select(&mut r, vec![TargetRef::Object(bears)]);
            presented(&r, id, cost);
        } else {
            legacy(&r);
        }
        assert_eq!(offer(&r, id).0, &optional(cost));
        let state = r.state();
        assert_eq!(
            state.objects[&id].keywords.contains(&keyword(cost)),
            printed
        );

        // Synthetic classifier cases: no printed card grants buyback. Djinn
        // Illuminatus is the nearest printed spell-cost keyword grant (CR
        // 702.56a). Keep Witherbloom's spell filter and inject buyback only to
        // test attribution (CR 702.27a).
        for grant in [cost, "{4}"] {
            let mut battlefield = state.clone();
            let defs = &mut battlefield
                .objects
                .get_mut(&source)
                .unwrap()
                .static_definitions;
            let index = defs
                .iter_all()
                .position(|d| matches!(d.mode, StaticMode::CastWithKeyword { .. }))
                .unwrap();
            let def = defs.get_mut(index).unwrap();
            def.mode = StaticMode::CastWithKeyword {
                keyword: keyword(grant),
            };

            let mut player = state.clone();
            player
                .add_transient_continuous_effect(
                    source,
                    P0,
                    Duration::UntilEndOfTurn,
                    TargetFilter::SpecificPlayer { id: P0 },
                    vec![ContinuousModification::GrantStaticAbility {
                        definition: Box::new(def.clone()),
                    }],
                    None,
                )
                .unwrap();

            let mut next_spell = state.clone();
            next_spell
                .pending_next_spell_modifiers
                .push(PendingNextSpellModifier {
                    player: P0,
                    source_id: Some(source),
                    spell_filter: None,
                    modifier: NextSpellModifier::HasKeyword {
                        keyword: keyword(grant),
                    },
                });
            for granted in [battlefield, player, next_spell] {
                withheld(&granted);
                assert_eq!(granted.waiting_for, state.waiting_for);

                // Decline and inspect the actual cast snapshot. An identical
                // grant merges with the printed keyword, a distinct one survives.
                let mut cast = GameRunner::from_state(granted);
                answer(&mut cast, 1);
                assert!(matches!(
                    cast.state().waiting_for,
                    WaitingFor::Priority { .. }
                ));
                assert!(cast.state().pending_cast.is_none());
                assert_eq!(zone(&cast, id), Zone::Stack);
                let merged = cast.state().objects[&id]
                    .cast_spell_keywords
                    .iter()
                    .filter(|kw| matches!(kw, Keyword::Buyback(_)))
                    .cloned()
                    .collect::<Vec<_>>();
                assert!(merged.contains(&keyword(grant)));
                assert_eq!(merged.len(), 1 + usize::from(printed && grant != cost));
                if printed {
                    assert!(merged.contains(&keyword(cost)));
                }
            }
        }
    }
}

#[test]
fn controller_and_hidden() {
    for delegated in [false, true] {
        for action in [
            GameAction::DecideOptionalCost { index: 0 },
            GameAction::DecideOptionalCost { index: 1 },
            GameAction::CancelCast,
        ] {
            let (mut r, id, seat) = kicker_with_controller(DRAW, delegated);
            assert_eq!(authorized_submitters(r.state()), [seat]);
            presented(&r, id, "{5}");
            if delegated {
                let mut bad = r.state().clone();
                bad.active_interaction_slots[0].semantic_owner = P1.0;
                withheld(&bad);
            }
            let before = checkpoint(r.state());
            assert!(apply(
                r.state_mut(),
                if delegated { P0 } else { P1 },
                action.clone()
            )
            .is_err());
            assert_eq!(before, checkpoint(r.state()));
            apply(r.state_mut(), seat, action.clone()).unwrap();
            if let GameAction::DecideOptionalCost { index } = action {
                finished(&r, id, &[], if index == 0 { 6 } else { 1 });
            } else {
                assert_eq!(zone(&r, id), Zone::Hand);
                assert!(r.state().stack.is_empty());
            }
        }
    }
    for i in [0, 1] {
        let (mut r, id) = hidden_offer(DRAW);
        assert!(r.state().objects[&id].face_down);
        assert_eq!(offer(&r, id).0, &optional("{5}"));
        withheld(r.state());
        finish(&mut r, id, i, if i == 0 { 6 } else { 1 });
    }
}

fn citadel(tax: bool) -> (GameRunner, ObjectId, ObjectId) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let id = card(&mut s, P0, BOUNCE, Zone::Library);
    card(&mut s, P0, "Bolas's Citadel", Zone::Battlefield);
    let target = if tax {
        card(&mut s, P1, "Terror of the Peaks", Zone::Battlefield)
    } else {
        card(&mut s, P0, BEARS, Zone::Battlefield)
    };
    pool(&mut s, P0, if tax { "CCC" } else { "CCR" });
    let mut r = start(s, id);
    target_if_needed(&mut r, target);
    (r, id, target)
}

#[test]
fn citadel_residual() {
    for tax in [false, true] {
        for i in [0, 1] {
            let (mut r, id, target) = citadel(tax);
            presented(&r, id, "{3}");
            let before = checkpoint(r.state());
            assert!(apply(
                r.state_mut(),
                P1,
                GameAction::DecideOptionalCost { index: i }
            )
            .is_err());
            assert_eq!(checkpoint(r.state()), before);
            let p = offer(&r, id).1;
            assert_eq!(p.origin_zone, Zone::Library);
            assert_eq!(p.alternative_cost_election, Election::Accepted);
            assert!(p.ability.context.alternative_mana_cost_paid);
            let life = AbilityCost::PayLife {
                amount: engine::types::ability::QuantityExpr::Fixed { value: 3 },
            };
            let required = if tax {
                AbilityCost::Composite {
                    costs: vec![life.clone(), life],
                }
            } else {
                life
            };
            assert_eq!(p.deferred_required_additional_cost, Some(required));
            assert_eq!(p.ability.targets, [TargetRef::Object(target)]);
            assert_eq!(r.state().players[0].life, 20);
            finish(&mut r, id, i, if i == 0 { 3 } else { 0 });
            assert_eq!(r.state().players[0].life, if tax { 14 } else { 17 });
            assert_eq!(
                r.state().players[0].mana_pool.total(),
                if i == 0 { 0 } else { 3 }
            );
            r.resolve_top();
            assert_eq!(zone(&r, target), Zone::Hand);
        }
    }
}

#[test]
fn cascade_residual() {
    for i in 0..3 {
        let (mut r, elf, miss, id, bottom) = cascade_hit(DRAW, "CCCCCCCRG");
        assert_eq!(
            r.state().stack.iter().map(|e| e.id).collect::<Vec<_>>(),
            [elf, id]
        );
        presented(&r, id, "{5}");
        if i == 2 {
            r.act(GameAction::CancelCast).unwrap();
        } else {
            finish(&mut r, id, i, if i == 0 { 5 } else { 0 });
        }
        assert!(
            r.state().resolving_stack_entry.is_none()
                && r.state().objects[&id].casting_permissions.is_empty()
        );
        let stack = &r.state().stack;
        assert_eq!(stack.len(), if i == 2 { 1 } else { 2 });
        assert_eq!(stack[0].id, elf);
        if i != 2 {
            assert_eq!(stack[1].id, id);
        }
        let lib = r.state().library_of(P0);
        assert_eq!(lib.len(), if i == 2 { 3 } else { 2 });
        assert_eq!(lib.front(), Some(&bottom));
        assert!(lib.contains(&miss));
        assert_eq!(lib.contains(&id), i == 2);
    }
}

fn casualty() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let (mut s, id) = board(DRAW, "CCCCCU");
    card(&mut s, P0, "Forest", Zone::Library);
    let grant = card(&mut s, P0, "Anhelo, the Painter", Zone::Battlefield);
    let bears = card(&mut s, P0, BEARS, Zone::Battlefield);
    let r = start(s, id);
    let key = queued(&r, id, Origin::Casualty, 0);
    assert_eq!((key.origin_ordinal, key.grant_source), (0, Some(grant)));
    assert_eq!(offer(&r, id).1.additional_cost_flow, Some(optional("{5}")));
    (r, id, bears, grant)
}

#[test]
fn preceding_grant() {
    for first in [0, 1] {
        for i in [0, 1] {
            let (mut r, id, bears, grant) = casualty();
            answer(&mut r, first);
            if first == 0 {
                payment(&mut r, &[bears]);
            }
            presented(&r, id, "{5}");
            let pending = offer(&r, id).1;
            let prior = &pending.ability.context.additional_cost_payments;
            let reserved = &pending.deferred_sacrificed_permanents;
            assert_eq!(reserved.len(), usize::from(first == 0));
            assert_eq!(pending.ability.context.additional_cost_paid, first == 0);
            assert_eq!(prior.len(), usize::from(first == 0));
            if first == 0 {
                assert_eq!(zone(&r, bears), Zone::Battlefield);
                assert!(matches!(
                    reserved.as_slice(),
                    [engine::types::game_state::DeferredSpellSacrifice::Selected {
                        object_id, instance: Some(key), ..
                    }] if *object_id == bears && key.origin == Origin::Casualty
                        && key.grant_source == Some(grant) && key.origin_ordinal == 0
                ));
                assert_eq!(prior[0].origin_ordinal, 0);
                assert_eq!(
                    (prior[0].origin, prior[0].grant_source, prior[0].count),
                    (Origin::Casualty, Some(grant), 1)
                );
            }
            finish(&mut r, id, i, if i == 0 { 6 } else { 1 });
            assert_eq!(zone(&r, bears) == Zone::Graveyard, first == 0);
            if first == 0 && i == 1 {
                assert!(matches!(
                    r.state().stack[1].kind,
                    StackEntryKind::TriggeredAbility { .. }
                ));
                resolve_copy_source(&mut r, id);
                assert_eq!(r.state().stack.len(), 2);
                legacy(&r);
                r.resolve_top();
                r.resolve_top();
                resolved(&r);
                eprintln!("casualty-only original {:?}", zone(&r, id));
            }
        }
    }
}

#[test]
fn transaction_ownership() {
    let (mut scene, id) = board(BOUNCE, "CCCCUU");
    let other = card(&mut scene, P0, BEARS, Zone::Battlefield);
    card(&mut scene, P0, LION, Zone::Battlefield);
    let second = card(&mut scene, P0, DRAW, Zone::Hand);
    let mut r = start(scene, id);
    select(&mut r, vec![TargetRef::Object(other)]);
    presented(&r, id, "{3}");
    let (q, qid, _, _) = casualty();
    let queued = offer(&q, qid).1;
    for change in 0..18 {
        let mut state = r.state().clone();
        let WaitingFor::OptionalCostChoice {
            player,
            pending_cast: p,
            cost,
            origin,
            gift_kind,
            times_kicked,
        } = &mut state.waiting_for
        else {
            panic!()
        };
        match change {
            0 => *player = P1,
            1 => *origin = Origin::Casualty,
            2 => *gift_kind = Some(GiftKind::Card),
            3 => *times_kicked = 1,
            4 => p.object_id = second,
            5 => p.card_id.0 ^= 1,
            6 => p.activation_ability_index = Some(0),
            7 => p.origin_zone = Zone::Library,
            8 => p.ability.controller = P1,
            9 => p.ability.source_id = other,
            10 => p.additional_cost_prompt = queued.additional_cost_prompt,
            11 => p.paying_additional_cost = queued.additional_cost_prompt,
            12 => p.additional_cost_queue = queued.additional_cost_queue.clone(),
            13 => p.additional_cost_flow = Some(cost.clone()),
            14 => p.deferred_target_selection = true,
            15 => p.additional_cost_source = SpellCostSource::Offering,
            16 => p.additional_cost_source = SpellCostSource::Additional(Origin::Printed),
            _ => p.additional_cost_source = SpellCostSource::Emerge,
        }
        withheld(&state);
    }
}

fn live_frames() -> Value {
    let (direct, id, _) = targeted(BOUNCE, "CCCCUU");
    presented(&direct, id, "{3}");
    let (colored, id, _) = targeted(TAP, "CCUU");
    presented(&colored, id, "{2}{U}");
    let (top, id, _) = citadel(false);
    presented(&top, id, "{3}");
    let (controlled, id, seat) = kicker_with_controller(DRAW, true);
    presented(&controlled, id, "{5}");
    let (hidden, _) = hidden_offer(DRAW);
    withheld(hidden.state());
    let (s, id) = board(DRAW, "CCCCCU");
    let mut local = build(s);
    cast(&mut local, id);
    presented(&local, id, "{5}");
    let (price, _, _) = required_price_offer();
    let gift = response("Bilbo's Gambit", "CW").0;
    let (mut s, id) = board("Thieving Skydiver", "CCU");
    card(&mut s, P1, "Memnite", Zone::Battlefield);
    let variable = start(s, id);
    let repeat = spell("Arco-Flagellant", "CCCCCCB").0;
    let printed = spell("Undergrowth", "CCRG").0;
    json!({
        "Capsize":capture(&direct,P0), "MindGames":capture(&colored,P0),
        "Citadel":capture(&top,P0), "Controlled":capture(&controlled,seat),
        "Withheld":capture(&hidden,P0), "Unbound":capture(&local,P0),
        "Price":capture(&price,P0), "Gift":capture(&gift,P0),
        "Repeat":capture(&repeat,P0), "Printed":capture(&printed,P0),
        "Variable":capture(&variable,P0)
    })
}

#[test]
#[ignore = "refresh buyback adapter fixtures from live offers"]
fn capture_buyback_frames() {
    std::fs::write(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../client/src/adapter/__tests__/buyback-choices.json"),
        format!(
            "{}\n",
            serde_json::to_string_pretty(&live_frames()).unwrap()
        ),
    )
    .unwrap();
}

pub(super) fn assert_binary_answers(r: &GameRunner) {
    for actions in [
        engine::ai_support::legal_actions(r.state()),
        engine::ai_support::candidate_actions(r.state())
            .into_iter()
            .map(|c| c.action)
            .collect(),
    ] {
        assert_eq!(
            actions
                .into_iter()
                .filter_map(|a| if let GameAction::DecideOptionalCost { index } = a {
                    Some(index)
                } else {
                    None
                })
                .collect::<Vec<_>>(),
            [0, 1]
        );
    }
}

#[test]
fn binary_buyback() {
    for i in [0, 1] {
        let (mut r, id, bears) = targeted(BOUNCE, "CCCCUU");
        let first = presented(&r, id, "{3}");
        let before = checkpoint(r.state());
        assert_binary_answers(&r);
        for index in [2, usize::MAX] {
            assert!(matches!(
                r.act(GameAction::DecideOptionalCost { index }),
                Err(engine::game::engine::EngineError::InvalidAction(_))
            ));
            assert_eq!(checkpoint(r.state()), before);
            assert_eq!(presented(&r, id, "{3}"), first);
        }
        assert!(apply(
            r.state_mut(),
            P1,
            GameAction::DecideOptionalCost { index: i }
        )
        .is_err());
        assert_eq!(checkpoint(r.state()), before);
        let mut restored = restore(before);
        bind_interaction_authority(
            restored.state_mut(),
            InteractionSessionId("reloaded".into()),
        )
        .unwrap();
        assert_ne!(presented(&restored, id, "{3}"), first);
        finish(&mut restored, id, i, if i == 0 { 6 } else { 3 });
        r.act(GameAction::CancelCast).unwrap();
        assert_eq!(zone(&r, id), Zone::Hand);
        assert_eq!(r.state().players[0].mana_pool.total(), 6);
        resolved(&r);
        assert!(r.state().pending_cast.is_none());
        cast(&mut r, id);
        select(&mut r, vec![TargetRef::Object(bears)]);
        assert_ne!(presented(&r, id, "{3}"), first);
        finish(&mut r, id, i, if i == 0 { 6 } else { 3 });
    }
}

#[test]
fn modifiers() {
    for budget in ["CCCC", "CCCCG"] {
        let (mut s, id) = board("Sprout Swarm", budget);
        let contributor = (budget == "CCCC").then(|| card(&mut s, P0, BEARS, Zone::Battlefield));
        let mut r = start(s, id);
        presented(&r, id, "{3}");
        answer(&mut r, 0);
        if let Some(bears) = contributor {
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::ManaPayment {
                    convoke_mode: Some(_),
                    ..
                }
            ));
            r.act(GameAction::TapForConvoke {
                object_id: bears,
                mana_type: ManaType::Green,
            })
            .unwrap();
        }
        if matches!(r.state().waiting_for, WaitingFor::ManaPayment { .. }) {
            r.act(GameAction::PassPriority).unwrap();
        }
        if let Some(bears) = contributor {
            assert!(r.state().objects[&bears].tapped);
        } else {
            finished(&r, id, &[], 5);
        }
        assert_eq!(r.state().players[0].mana_pool.total(), 0);
        r.resolve_top();
        assert_eq!(zone(&r, id), Zone::Hand);
        assert_eq!(
            r.state()
                .objects
                .values()
                .filter(|o| o.zone == Zone::Battlefield
                    && o.is_token
                    && o.name == "Saproling Token")
                .count(),
            1
        );
    }
    for affinity in [true, false] {
        let (mut s, id) = board(BOUNCE, "CUU");
        if affinity {
            card(&mut s, P0, "Witherbloom, the Balancer", Zone::Battlefield);
        }
        let bears = card(&mut s, P0, BEARS, Zone::Battlefield);
        card(&mut s, P0, BEARS, Zone::Battlefield);
        let mut r = start(s, id);
        select(&mut r, vec![TargetRef::Object(bears)]);
        if affinity {
            presented(&r, id, "{3}");
            finish(&mut r, id, 0, 3);
        } else {
            finished(&r, id, &[], 3);
        }
        r.resolve_top();
        assert_eq!(zone(&r, bears), Zone::Hand);
        assert_eq!(
            zone(&r, id),
            if affinity {
                Zone::Hand
            } else {
                Zone::Graveyard
            }
        );
    }
}

/// CR 702.27a: The spell with buyback offers its own additional cost.
#[test]
fn memory_crystal_offers_no_buyback() {
    let (r, id) = spell("Memory Crystal", "CCC");
    assert!(!matches!(
        r.state().waiting_for,
        WaitingFor::OptionalCostChoice { .. }
    ));
    finished(&r, id, &[], 3);
}

#[test]
fn excluded_faces() {
    let (mut r, id) = spell("Innocuous Insect", "CCUUU");
    assert_eq!(offer(&r, id).0, &optional("{1}{U}"));
    assert!(r.state().objects[&id].keywords.contains(&keyword("{1}{U}")));
    withheld(r.state());
    answer(&mut r, 1);
    finished(&r, id, &[], 3);
}

fn decline_nonmana(r: &mut GameRunner, id: ObjectId, expected: AbilityCost, spent: u32) {
    let AdditionalCost::Optional { cost, .. } = offer(r, id).0 else {
        panic!("expected optional nonmana cost")
    };
    assert_eq!(cost, &expected);
    assert!(r.state().objects[&id]
        .keywords
        .contains(&Keyword::Buyback(BuybackCost::NonMana(expected))));
    withheld(r.state());
    let state = r.state();
    let battlefield = state.battlefield.clone();
    let hand = state.players[0]
        .hand
        .iter()
        .copied()
        .filter(|&card| card != id)
        .collect::<Vec<_>>();
    assert_eq!(hand.len(), 2);
    assert_eq!(state.players[0].life, 20);
    answer(r, 1);
    finished(r, id, &[], spent);
    assert_eq!(r.state().players[0].life, 20);
    assert_eq!(r.state().battlefield, battlefield);
    assert_eq!(
        r.state().players[0]
            .hand
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        hand
    );
    for object in battlefield {
        assert_eq!(zone(r, object), Zone::Battlefield);
    }
    for object in hand {
        assert_eq!(zone(r, object), Zone::Hand);
    }
}

#[test]
fn nonmana_mirrors() {
    use engine::types::ability::{
        CardSelectionMode, DiscardSelfScope, QuantityExpr, SacrificeCost, TypeFilter,
    };
    let sacrifice = |kind, count| {
        AbilityCost::Sacrifice(SacrificeCost::count(
            TargetFilter::Typed(TypedFilter::new(kind)),
            count,
        ))
    };
    let discard = |value, selection| AbilityCost::Discard {
        count: QuantityExpr::Fixed { value },
        filter: None,
        selection,
        self_scope: DiscardSelfScope::FromHand,
    };
    let life = |value| AbilityCost::PayLife {
        amount: QuantityExpr::Fixed { value },
    };
    let land = sacrifice(TypeFilter::Land, 1);
    let two_cards = discard(2, CardSelectionMode::Chosen);
    for (name, budget, spent, expected) in [
        ("Constant Mists", "CG", 2, land.clone()),
        ("Pegasus Stampede", "CW", 2, land.clone()),
        ("Reaping the Rewards", "W", 1, land),
        (
            "Walk the Aeons",
            "CCCCUU",
            6,
            sacrifice(TypeFilter::Subtype("Island".into()), 3),
        ),
        ("Demonic Collusion", "CCCBB", 5, two_cards.clone()),
        ("Slaughter", "CCBB", 4, life(4)),
        (
            "Flowstone Flood",
            "CCCR",
            4,
            AbilityCost::Composite {
                costs: vec![life(3), discard(1, CardSelectionMode::Random)],
            },
        ),
    ] {
        let (mut s, id) = board(name, budget);
        card(&mut s, P0, "Forest", Zone::Battlefield);
        card(&mut s, P0, "Island", Zone::Hand);
        card(&mut s, P0, "Forest", Zone::Hand);
        let bears = card(&mut s, P1, BEARS, Zone::Battlefield);
        let forest = card(&mut s, P1, "Forest", Zone::Battlefield);
        for _ in 0..3 {
            card(&mut s, P0, "Island", Zone::Battlefield);
        }
        let mut r = start(s, id);
        match name {
            "Walk the Aeons" => select(&mut r, vec![TargetRef::Player(P0)]),
            "Slaughter" => target_if_needed(&mut r, bears),
            "Flowstone Flood" => target_if_needed(&mut r, forest),
            _ => (),
        }
        decline_nonmana(&mut r, id, expected, spent);
    }
    let (mut r, id, shock, _) = response("Forbid", "CUU");
    target_if_needed(&mut r, shock);
    decline_nonmana(&mut r, id, two_cards, 3);
}

#[test]
fn occupied_slots() {
    let (mut r, id) = spell("Blast from the Past", "CCCCCCRR");
    select(&mut r, vec![TargetRef::Player(P1)]);
    typed(&r, id, "{2}{R}", single());
    answer(&mut r, 1);
    finished(&r, id, &[], 3);
    let (mut s, id) = board("Worthy Cause", "CCW");
    let bears = card(&mut s, P0, BEARS, Zone::Battlefield);
    card(&mut s, P0, LION, Zone::Battlefield);
    let mut r = start(s, id);
    legacy(&r);
    pay_cards(&mut r, &[bears]);
    finished(&r, id, &[], 1);
    assert_eq!(zone(&r, bears), Zone::Graveyard);
    queued_and_printed(
        "Finch Formation",
        "CCCCCU",
        Origin::Offspring,
        3,
        3,
        Some("{3}"),
    );
}

#[test]
fn repeat_reload() {
    for (name, budget, origin, base, extra) in [
        ("Arco-Flagellant", "CCCCCCB", Origin::Squad, 3, 2),
        ("Shattering Spree", "RRR", Origin::Replicate, 1, 1),
    ] {
        for i in [0, 1] {
            let (mut s, id) = board(name, budget);
            let fodder = card(&mut s, P1, "Memnite", Zone::Battlefield);
            let r = start(s, id);
            let key = super::repeatable::admitted(&r, id, origin, 0);
            let mut r = restore(checkpoint(r.state()));
            bind_interaction_authority(r.state_mut(), InteractionSessionId("again".into()))
                .unwrap();
            assert_eq!(super::repeatable::admitted(&r, id, origin, 0), key);
            for ordinal in [true, false] {
                let mut bad = r.state().clone();
                let active = pending(&mut bad).additional_cost_prompt.as_mut().unwrap();
                if ordinal {
                    active.origin_ordinal += 1;
                } else {
                    active.grant_source = Some(fodder);
                }
                withheld(&bad);
                let before = checkpoint(&bad);
                assert!(matches!(
                    apply(&mut bad, P0, GameAction::DecideOptionalCost { index: i }),
                    Err(engine::game::engine::EngineError::InvalidAction(_))
                ));
                assert_eq!(before, checkpoint(&bad));
            }
            answer(&mut r, i);
            if i == 0 {
                assert_eq!(super::repeatable::admitted(&r, id, origin, 1), key);
                answer(&mut r, 1);
            }
            target_if_needed(&mut r, fodder);
            let ability = finished(&r, id, &[], base + if i == 0 { extra } else { 0 });
            if origin == Origin::Replicate {
                assert_eq!(ability.unwrap().targets, [TargetRef::Object(fodder)]);
            }
            assert_eq!(
                r.state().objects[&id].additional_cost_payments,
                &[Payment::new(origin, 1)][..1 - i]
            );
        }
    }
}

#[test]
fn cost_shape() {
    let (r, id, _) = targeted(BOUNCE, "CCCCUU");
    presented(&r, id, "{3}");
    let mut costs = vec![
        AdditionalCost::Required(mana_cost("{3}")),
        AdditionalCost::Choice(vec![mana_cost("{3}")]),
        AdditionalCost::Kicker {
            costs: vec![mana_cost("{3}")],
            repeatability: Repeat::Once,
        },
    ];
    for change in 0..4 {
        let mut value = optional("{3}");
        let AdditionalCost::Optional {
            cost,
            repeatability,
            printed_additional_cost_ordinal,
        } = &mut value
        else {
            panic!()
        };
        match change {
            0 => *repeatability = Repeat::Repeatable,
            1 => *printed_additional_cost_ordinal = Some(0),
            2 => *cost = mana_cost("{4}"),
            _ => {
                *cost = AbilityCost::PayLife {
                    amount: engine::types::ability::QuantityExpr::Fixed { value: 3 },
                }
            }
        }
        costs.push(value);
    }
    for value in costs {
        let mut bad = r.state().clone();
        let WaitingFor::OptionalCostChoice { cost, .. } = &mut bad.waiting_for else {
            panic!()
        };
        *cost = value;
        withheld(&bad);
    }
}

#[test]
fn matching_buyback_cost_shape() {
    use engine::database::card_db::CardDatabase;

    let (r, id, _) = targeted(BOUNCE, "CCCCUU");
    presented(&r, id, "{3}");
    let db = r.state().card_db.as_ref().unwrap();
    let mut data: Value =
        serde_json::from_str(&db.export_subset_json(&[BOUNCE.to_owned()].into())).unwrap();
    // No printed buyback has a symbolic price. Change every mirror together
    // so agreement with the face cannot mask a missing fixed-price check.
    for (mana, fixed) in [
        (price("{2}{U}"), true),
        (price("{X}"), false),
        (ManaCost::NoCost, false),
        (ManaCost::SelfManaCost, false),
        (ManaCost::SelfManaValue, false),
        (ManaCost::SelfManaCostReduced { reduction: 1 }, false),
    ] {
        let mut state = r.state().clone();
        let WaitingFor::OptionalCostChoice { cost, .. } = &mut state.waiting_for else {
            panic!()
        };
        *cost = AdditionalCost::Optional {
            cost: AbilityCost::Mana { cost: mana.clone() },
            repeatability: Repeat::Once,
            printed_additional_cost_ordinal: None,
        };
        let spell = state.objects.get_mut(&id).unwrap();
        spell.additional_cost = Some(cost.clone());
        spell.keywords = vec![Keyword::Buyback(BuybackCost::Mana(mana.clone()))];
        spell.base_keywords.clone_from(&spell.keywords);
        data["capsize"]["keywords"] = json!(spell.keywords);
        data["capsize"]["additional_cost"] = json!(cost);
        engine::game::install_card_db(
            &mut state,
            std::sync::Arc::new(CardDatabase::from_json_str(&data.to_string()).unwrap()),
        );
        if fixed {
            presented(&GameRunner::from_state(state), id, "{2}{U}");
        } else {
            withheld(&state);
        }
    }
}

#[test]
fn object_and_definition() {
    use engine::database::card_db::CardDatabase;
    let (r, id, _) = targeted(BOUNCE, "CCCCUU");
    presented(&r, id, "{3}");
    for change in 0..16 {
        let mut bad = r.state().clone();
        let o = bad.objects.get_mut(&id).unwrap();
        match change {
            0 => {
                bad.objects.remove(&id);
            }
            1 => o.id = ObjectId(0),
            2 => o.card_id.0 ^= 1,
            3 => o.zone = Zone::Library,
            4 => o.name.clear(),
            5 => o.printed_ref = None,
            6 => o.base_printed_ref = None,
            7 => o.face_down = true,
            8 => o.is_copy = true,
            9 => o.is_token = true,
            10 => {
                o.layer1_copy_effect = Some(engine::types::ability::CopyEffectInstanceRef {
                    continuous_effect_id: 1,
                    modification_index: 0,
                })
            }
            11 => bad.card_db = None,
            12 => o.base_card_types.core_types.clear(),
            13 => o.card_types.core_types.clear(),
            14 => o.additional_cost = None,
            _ => o.additional_cost = Some(optional("{4}")),
        }
        withheld(&bad);
    }
    let mut variants = vec![
        vec![],
        vec![keyword("{4}")],
        vec![keyword("{3}"), keyword("{3}")],
        vec![keyword("{3}"), keyword("{4}")],
    ];
    let db = r.state().card_db.as_ref().unwrap();
    let json: Value =
        serde_json::from_str(&db.export_subset_json(&[BOUNCE.to_owned()].into())).unwrap();
    for change in 0..8 {
        let mut bad = r.state().clone();
        let mut data = json.clone();
        let face = &mut data["capsize"];
        assert_eq!(face["name"], BOUNCE);
        match change {
            0 => data = json!({}),
            1 => face["card_type"]["core_types"] = json!(["Creature"]),
            2 => face["additional_cost"] = Value::Null,
            3 => face["additional_cost"] = json!(optional("{4}")),
            _ => {
                let ks = variants.pop().unwrap();
                face["keywords"] = json!(ks);
                for base in [true, false] {
                    let mut bad = r.state().clone();
                    let o = bad.objects.get_mut(&id).unwrap();
                    if base {
                        o.base_keywords = ks.clone();
                    } else {
                        o.keywords = ks.clone();
                    }
                    withheld(&bad);
                }
            }
        }
        engine::game::install_card_db(
            &mut bad,
            std::sync::Arc::new(CardDatabase::from_json_str(&data.to_string()).unwrap()),
        );
        withheld(&bad);
    }
}

#[test]
fn buyback_serde() {
    let recorded: Value = serde_json::from_str(include_str!(
        "../../../../../client/src/adapter/__tests__/buyback-choices.json"
    ))
    .unwrap();
    assert_eq!(recorded, live_frames());
    for (name, frame) in recorded.as_object().unwrap() {
        let actor = frame["chooser"].as_u64().unwrap() as usize;
        assert!(frame["viewers"][1 - actor]
            .get("choice_presentation")
            .is_none());
        if let Some(view) = frame["viewers"][actor].get("choice_presentation") {
            let decoded: engine::game::derived_views::ChoicePresentation =
                serde_json::from_value(view.clone()).unwrap();
            let cost = &frame["wait"]["data"]["cost"]["data"]["cost"]["cost"];
            let family = if name == "Repeat" {
                json!({"type":"Repeatable","keyword":"Squad","cost":cost,"declared":0,"next_total":1})
            } else {
                json!({"type":"Once","cost":{"type":"Buyback","cost":cost}})
            };
            assert_eq!(
                view["question"],
                json!({"type":"PayKeywordCost","family":family})
            );
            assert_eq!(serde_json::to_value(decoded).unwrap(), *view);
        }
    }
}

#[test]
fn counter_and_illegal_target() {
    for (response, budget) in [("Counterspell", "UU"), ("Shock", "R")] {
        let (mut s, id) = board(BOUNCE, "CCCCUU");
        let bears = card(&mut s, P0, BEARS, Zone::Battlefield);
        let reply = card(&mut s, P1, response, Zone::Hand);
        pool(&mut s, P1, budget);
        let mut r = start(s, id);
        target_if_needed(&mut r, bears);
        presented(&r, id, "{3}");
        finish(&mut r, id, 0, 6);
        r.act(GameAction::PassPriority).unwrap();
        cast(&mut r, reply);
        let target = if response == "Shock" { bears } else { id };
        target_if_needed(&mut r, target);
        assert_eq!(
            finished(&r, reply, &[], budget.len() as u32)
                .unwrap()
                .targets,
            [TargetRef::Object(target)]
        );
        r.resolve_top();
        if target == bears {
            assert_eq!(zone(&r, bears), Zone::Graveyard);
            assert_eq!(zone(&r, id), Zone::Stack);
            r.resolve_top();
        } else {
            assert_eq!(zone(&r, bears), Zone::Battlefield);
        }
        assert_eq!(zone(&r, id), Zone::Graveyard);
        resolved(&r);
    }
}

#[test]
fn competing_destinations() {
    for i in [0, 1] {
        let (mut s, id) = board(BOUNCE, "CCCCUU");
        let bears = card(&mut s, P0, BEARS, Zone::Battlefield);
        let rip = card(&mut s, P0, "Rest in Peace", Zone::Battlefield);
        let mut r = start(s, id);
        select(&mut r, vec![TargetRef::Object(bears)]);
        presented(&r, id, "{3}");
        finish(&mut r, id, i, if i == 0 { 6 } else { 3 });
        r.resolve_top();
        assert_eq!(zone(&r, bears), Zone::Hand);
        assert_eq!(zone(&r, rip), Zone::Battlefield);
        if i == 1 {
            assert_eq!(zone(&r, id), Zone::Exile);
        } else {
            eprintln!("paid with Rest in Peace: {:?}", zone(&r, id));
        }

        let (mut s, id) = board(DRAW, "CCCCCU");
        card(&mut s, P0, "Cast Through Time", Zone::Battlefield);
        let mut r = start(s, id);
        let top = *r.state().library_of(P0).front().unwrap();
        presented(&r, id, "{5}");
        finish(&mut r, id, i, if i == 0 { 6 } else { 1 });
        assert!(r.state().objects[&id].has_keyword(&Keyword::Rebound));
        r.resolve_top();
        assert_eq!(zone(&r, top), Zone::Hand);
        if i == 1 {
            assert_eq!(zone(&r, id), Zone::Exile);
            assert_eq!(r.state().delayed_triggers.len(), 1);
        } else {
            eprintln!(
                "paid with rebound: {:?}, {} delayed",
                zone(&r, id),
                r.state().delayed_triggers.len()
            );
        }
    }
}
// resolve_top passes until the stack shrinks. A targetless spell copy
// replaces the resolving entry at the same depth, so stop after one round.
fn resolve_copy_source(r: &mut GameRunner, original: ObjectId) {
    assert_eq!(r.state().stack.len(), 2);
    for _ in 0..2 {
        r.act(GameAction::PassPriority).unwrap();
    }
    keep_targets(r);
    assert_eq!(r.state().stack.len(), 2);
    let copy = &r.state().stack[1];
    assert_ne!(copy.id, original);
    assert!(
        matches!(&copy.kind, StackEntryKind::Spell {ability:Some(a),..} if a.cast_occurrence.is_none())
    );
    legacy(r);
}

#[test]
fn copied_declaration() {
    for i in [0, 1] {
        let (mut s, id) = board(DRAW, "CCCCCUUU");
        card(&mut s, P0, "Forest", Zone::Library);
        let twin = card(&mut s, P0, "Twincast", Zone::Hand);
        let mut r = start(s, id);
        presented(&r, id, "{5}");
        finish(&mut r, id, i, if i == 0 { 6 } else { 1 });
        cast(&mut r, twin);
        target_if_needed(&mut r, id);
        resolve_copy_source(&mut r, id);
        let copy = r.state().stack.last().unwrap();
        assert_ne!(copy.id, id);
        let StackEntryKind::Spell {
            ability: Some(a), ..
        } = &copy.kind
        else {
            panic!()
        };
        assert!(a.cast_occurrence.is_none());
        assert_eq!(a.context.additional_cost_paid, i == 0);
        legacy(&r);
        r.resolve_top();
        assert_eq!(r.state().library_of(P0).len(), 1);
        r.resolve_top();
        resolved(&r);
        assert!(r.state().library_of(P0).is_empty());
        assert_eq!(
            zone(&r, id),
            if i == 0 { Zone::Hand } else { Zone::Graveyard }
        );
    }
}

#[test]
fn changed_controller() {
    let (mut s, id) = board(DRAW, "CCCCCU");
    let steal = card(&mut s, P1, "Commandeer", Zone::Hand);
    pool(&mut s, P1, "CCCCCUU");
    let mut r = start(s, id);
    let top = *r.state().library_of(P1).front().unwrap();
    presented(&r, id, "{5}");
    finish(&mut r, id, 0, 6);
    r.act(GameAction::PassPriority).unwrap();
    cast(&mut r, steal);
    target_if_needed(&mut r, id);
    r.resolve_top();
    if matches!(
        r.state().waiting_for,
        WaitingFor::OptionalEffectChoice { .. }
    ) {
        r.act(GameAction::DecideOptionalEffect { accept: false })
            .unwrap();
    }
    assert_eq!(zone(&r, steal), Zone::Graveyard);
    assert_eq!(
        engine::game::stack::stack_object_controller(r.state(), r.state().stack.last().unwrap()),
        P1
    );
    assert_eq!(r.state().objects[&id].owner, P0);
    r.resolve_top();
    assert!(r.state().players[1].hand.contains(&top));
    assert!(r.state().players[0].hand.contains(&id));
}
