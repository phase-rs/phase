//! CR 702.153a: a fixed printed declaration precedes payment and the separate copy trigger.
use super::bargain::{capture, grant_next, sacrifice};
use super::buyback::{assert_binary_answers, family_view, pending, project, withheld};
use super::kicker::{answer, board, cast, finished, offer, queue_key, select, start, zone, BEARS};
use super::offspring::face;
use super::*;
use engine::game::ability_utils::{declared_targets_in_chain, flatten_targets_in_chain};
use engine::game::object_reads::Reader;
use engine::types::ability::{
    AdditionalCost, AdditionalCostInstanceKey, AdditionalCostInstancePayment as Payment,
    AdditionalCostOrigin as Origin, AdditionalCostRepeatability as Repeat, ChosenTargetSlots,
    QuantityExpr, ResolvedAbility,
};
use engine::types::game_state::{
    CastingVariant, SpellAlternativeCostElection as Election, StackEntryKind,
};
use engine::types::keywords::{Keyword, ReplicateCost};
use engine::types::mana::parse_mtgjson_mana_cost as price;

const JOIN: &str = "Join the Maestros";
const CHAT: &str = "A Little Chat";
const LIGHT: &str = "Light 'Em Up";
const SWAP: &str = "Audacious Swap";
const GIANT: &str = "Hill Giant";
const ANHELO: &str = "Anhelo, the Painter";
const SILVER: &str = "Silverquill, the Disputant";
const ASHAD: &str = "Ashad, the Lone Cyberman";

pub(super) fn question(power: u32) -> Value {
    json!({"type":"Once","cost":{"type":"Casualty","power":power}})
}
fn operand(power: i32) -> Value {
    json!({
        "type": "Optional",
        "data": {"cost": {
            "type": "Sacrifice", "count": 1,
            "target": {
                "type": "Typed", "type_filters": ["Creature"], "controller": null,
                "properties": [{
                    "type": "PtComparison", "stat": "Power", "scope": "Current",
                    "comparator": "GE", "value": {"type": "Fixed", "value": power}
                }]
            }
        }}
    })
}
pub(super) fn admitted(r: &GameRunner, id: ObjectId, power: u32) -> AdditionalCostInstanceKey {
    let key = queue_key(r, id, Origin::Casualty, 0);
    let (cost, p) = offer(r, id);
    assert_eq!((key.origin_ordinal, key.grant_source), (0, None));
    assert_eq!(p.additional_cost_queue.len(), 1);
    assert_eq!(json!(cost), operand(power.try_into().unwrap()));
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::OptionalCostChoice {
            gift_kind: None,
            ..
        }
    ));
    assert!(
        !p.additional_cost_decided
            && p.additional_cost_flow.is_none()
            && p.paying_additional_cost.is_none()
            && p.declared_mana_additions.is_empty()
    );
    let o = &r.state().objects[&id];
    let c = &p.ability.context;
    assert!(
        !c.additional_cost_paid
            && c.additional_cost_payments.is_empty()
            && c.additional_cost_payment_count == 0
    );
    assert!(
        o.kickers_paid.is_empty()
            && o.additional_cost_payments.is_empty()
            && o.additional_cost_payment_count == 0
    );
    assert_eq!(
        r.state()
            .stack
            .iter()
            .filter(|e| e.id == id && matches!(e.kind, StackEntryKind::Spell { ability: None, .. }))
            .count(),
        1
    );
    assert_binary_answers(r);
    family_view(r, id, question(power));
    key
}
fn legacy(r: &GameRunner, id: ObjectId, power: i32) -> AdditionalCostInstanceKey {
    let key = legacy_offer(r, id);
    assert_eq!(json!(offer(r, id).0), operand(power));
    key
}
fn legacy_offer(r: &GameRunner, id: ObjectId) -> AdditionalCostInstanceKey {
    let key = queue_key(r, id, Origin::Casualty, 0);
    assert_binary_answers(r);
    withheld(r.state());
    key
}
fn row(key: AdditionalCostInstanceKey) -> Payment {
    Payment {
        origin: key.origin,
        origin_ordinal: key.origin_ordinal,
        grant_source: key.grant_source,
        count: 1,
        objects_paid: 1,
    }
}
fn payment_ledger(r: &GameRunner, id: ObjectId, paid: bool, spent: u32) {
    let mut payment = Payment::new(Origin::Casualty, 1);
    payment.objects_paid = 1;
    let obj = &r.state().objects[&id];
    assert_eq!(
        obj.additional_cost_payments,
        &[payment][..usize::from(paid)]
    );
    assert_eq!(obj.additional_cost_payment_count, u32::from(paid));
    let a = finished(r, id, &[], spent).unwrap();
    assert_eq!(a.context.additional_cost_payment_count, u32::from(paid));
}
fn ledger(r: &GameRunner, id: ObjectId, paid: bool, spent: u32) {
    payment_ledger(r, id, paid, spent);
    assert_eq!(
        r.state()
            .stack
            .iter()
            .filter(|entry| matches!(entry.kind, StackEntryKind::TriggeredAbility { .. }))
            .count(),
        usize::from(paid)
    );
    let top = r.state().stack.last().unwrap();
    assert_eq!(top.source_id, id);
    assert_eq!(
        matches!(top.kind, StackEntryKind::TriggeredAbility { .. }),
        paid
    );
}
fn setup(name: &str, budget: &str, fodder: &str) -> (GameScenario, ObjectId, ObjectId) {
    let (mut s, id) = board(name, budget);
    let food = card(&mut s, P0, fodder, Zone::Battlefield);
    (s, id, food)
}
fn join() -> (GameRunner, ObjectId, ObjectId) {
    let (s, id, food) = setup(JOIN, "CCCCB", BEARS);
    (start(s, id), id, food)
}
fn response() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    super::kicker::response_board(
        "Make Disappear",
        "CU",
        Some(InteractionSessionId("response".into())),
    )
}
fn check_target(r: &GameRunner, a: &ResolvedAbility, want: &[TargetRef]) {
    assert_eq!(declared_targets_in_chain(a), want);
    assert_eq!(flatten_targets_in_chain(a), want);
    assert_eq!(a.targets, want);
    if let Some(target) = want.first() {
        assert_eq!(a.chosen_target_slots, ChosenTargetSlots::Recorded(vec![0]));
        if let TargetRef::Object(id) = target {
            assert_eq!(a.target_pins[0].as_ref().unwrap().object_id, *id);
            assert!(a.target_occurrence_is_current(0, r.state()));
        } else {
            assert!(a.target_pins.is_empty());
        }
    }
}
fn printed(n: u8, name: &str, budget: &str, power: u32) {
    for i in 0..3 {
        let (mut r, id, food, target) = if n == 11 {
            let (r, id, shock, food) = response();
            (r, id, food, Some(TargetRef::Object(shock)))
        } else {
            let (mut s, id, food) =
                setup(name, budget, ["Memnite", BEARS, GIANT][power as usize - 1]);
            let target = match n {
                2 | 7 | 10 | 13 | 14 => {
                    let a = card(&mut s, P1, BEARS, Zone::Battlefield);
                    card(&mut s, P1, BEARS, Zone::Battlefield);
                    Some(TargetRef::Object(a))
                }
                3 => Some(TargetRef::Player(P1)),
                5 => {
                    card(&mut s, P0, BEARS, Zone::Graveyard);
                    None
                }
                6 => {
                    let a = card(&mut s, P1, "Shock", Zone::Graveyard);
                    card(&mut s, P1, "Opt", Zone::Graveyard);
                    Some(TargetRef::Object(a))
                }
                _ => None,
            };
            let mut r = build(s);
            bind_interaction_authority(r.state_mut(), InteractionSessionId("printed".into()))
                .unwrap();
            (r, id, food, target)
        };
        let prefix = r.state().stack.clone();
        let pool = r.state().players[0].mana_pool.clone();
        let permissions = r.state().objects[&id].casting_permissions.clone();
        cast(&mut r, id);
        let key = admitted(&r, id, power);
        let p = offer(&r, id).1;
        assert_eq!(
            (p.deferred_target_selection, p.keyword_queue_before_targets),
            (target.is_some(), target.is_some())
        );
        for a in std::iter::successors(Some(p.ability.as_ref()), |a| a.sub_ability.as_deref()) {
            assert!(a.targets.is_empty() && a.target_pins.is_empty());
            if let ChosenTargetSlots::Recorded(slots) = &a.chosen_target_slots {
                assert!(slots.is_empty());
            }
        }
        if i == 2 {
            let old = choice(&r, P0);
            r.act(GameAction::CancelCast).unwrap();
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::Priority { player: P0, .. }
            ));
            assert_eq!(r.state().stack, prefix);
            assert_eq!(zone(&r, id), Zone::Hand);
            assert_eq!(zone(&r, food), Zone::Battlefield);
            assert_eq!(r.state().objects[&id].casting_permissions, permissions);
            assert_eq!(r.state().players[0].mana_pool, pool);
            assert!(
                r.state().pending_cast.is_none()
                    && r.state().objects[&id].additional_cost_payments.is_empty()
            );
            cast(&mut r, id);
            admitted(&r, id, power);
            assert_ne!(choice(&r, P0)["interaction_id"], old["interaction_id"]);
            continue;
        }
        answer(&mut r, i);
        if i == 0 {
            sacrifice(&mut r, key, &[food], food);
        }
        if n == 4 {
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::ChooseXValue { .. }
            ));
            r.act(GameAction::ChooseX { value: 2 }).unwrap();
        }
        let expected: Vec<_> = target.into_iter().collect();
        if !expected.is_empty() && n != 11 {
            select(&mut r, expected.clone());
        }
        let spent = budget.len() as u32;
        ledger(&r, id, i == 0, spent);
        let a = finished(&r, id, &[], spent).unwrap();
        check_target(&r, a, &expected);
        if n == 4 {
            assert_eq!(a.chosen_x, Some(2));
        }
        assert_eq!(
            r.state().stack.len(),
            prefix.len() + 1 + usize::from(i == 0)
        );
        assert!(r.state().stack.iter().take(prefix.len()).eq(prefix.iter()));
        assert_eq!(
            zone(&r, food),
            if i == 0 {
                Zone::Graveyard
            } else {
                Zone::Battlefield
            }
        );
        if i == 0 {
            assert!(r.state().players[0].graveyard.contains(&food));
        }
        if n == 9 {
            assert!(!r.state().objects.values().any(|o| o.is_token));
        }
        assert_eq!(r.state().players[0].mana_pool.total(), 0);
    }
}
#[test]
fn printed_01() {
    printed(1, "A Little Chat", "CU", 1);
}
#[test]
fn printed_02() {
    printed(2, "Audacious Swap", "CCCR", 2);
}
#[test]
fn printed_03() {
    printed(3, "Cut Your Losses", "CCCCUU", 2);
}
#[test]
fn printed_04() {
    printed(4, "Cut of the Profits", "CCBB", 3);
}
#[test]
fn printed_05() {
    printed(5, "Dig Up the Body", "CCB", 1);
}
#[test]
fn printed_06() {
    printed(6, "Flawless Forgery", "CCCUU", 3);
}
#[test]
fn printed_07() {
    printed(7, "Grisly Sigil", "B", 1);
}
#[test]
fn printed_08() {
    printed(8, "Illicit Shipment", "CCCBB", 3);
}
#[test]
fn printed_09() {
    printed(9, "Join the Maestros", "CCCCB", 2);
}
#[test]
fn printed_10() {
    printed(10, "Light 'Em Up", "CR", 2);
}
#[test]
fn printed_11() {
    printed(11, "Make Disappear", "CU", 1);
}
#[test]
fn printed_12() {
    printed(12, "Rob the Archives", "CR", 1);
}
#[test]
fn printed_13() {
    printed(13, "Rooftop Nuisance", "CCU", 1);
}
#[test]
fn printed_14() {
    printed(14, "Shattering Finale", "CB", 1);
}
#[test]
fn printed_15() {
    printed(15, "Xander's Pact", "CCCCBB", 2);
}

#[track_caller]
fn reject(r: &GameRunner, edit: impl FnOnce(&mut GameState)) {
    let before = checkpoint(r.state());
    let view = choice(r, P0);
    assert_eq!(view["question"]["family"]["cost"]["type"], "Casualty");
    assert_binary_answers(r);
    let mut bad = r.state().clone();
    edit(&mut bad);
    if checkpoint(&bad) == before {
        let id = match &r.state().waiting_for {
            WaitingFor::OptionalCostChoice { pending_cast, .. } => pending_cast.object_id,
            _ => panic!(),
        };
        assert_ne!(json!(face(&bad, id)), json!(face(r.state(), id)));
    }
    withheld(&bad);
    assert_eq!(checkpoint(r.state()), before);
    assert_eq!(choice(r, P0), view);
    assert_binary_answers(r);
}

#[test]
fn deferred_route() {
    for (name, budget) in [(SWAP, "CCCR"), (JOIN, "CCCCB"), ("Rooftop Nuisance", "CCU")] {
        let (mut s, id, _) = setup(name, budget, BEARS);
        let bear = card(&mut s, P1, BEARS, Zone::Battlefield);
        let r = start(s, id);
        admitted(&r, id, if name == "Rooftop Nuisance" { 1 } else { 2 });
        for mask in 1..4 {
            reject(&r, |s| {
                let p = pending(s);
                p.deferred_target_selection ^= mask & 1 != 0;
                p.keyword_queue_before_targets ^= mask & 2 != 0;
            });
        }
        for child in [false, true] {
            if child && offer(&r, id).1.ability.sub_ability.is_none() {
                continue;
            }
            reject(&r, |s| {
                let root = &mut pending(s).ability;
                let a = if child {
                    root.sub_ability.as_deref_mut().unwrap()
                } else {
                    root.as_mut()
                };
                a.targets.push(TargetRef::Object(bear));
                a.chosen_target_slots = ChosenTargetSlots::Recorded(vec![0]);
                a.announce_target_pins(r.state());
                assert!(a.target_occurrence_is_current(0, r.state()));
            });
        }
    }
}
#[test]
fn reserved_target() {
    let (mut s, id, food) = setup(LIGHT, "CR", BEARS);
    card(&mut s, P1, BEARS, Zone::Battlefield);
    let mut r = build(s);
    super::kicker::manual(&mut r, id);
    let key = admitted(&r, id, 2);
    answer(&mut r, 0);
    sacrifice(&mut r, key, &[food], food);
    select(&mut r, vec![TargetRef::Object(food)]);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    let a = &r.state().pending_cast.as_ref().unwrap().ability;
    check_target(&r, a, &[TargetRef::Object(food)]);
    let pins = a.target_pins.clone();
    assert_eq!(zone(&r, food), Zone::Battlefield);
    r.act(GameAction::PassPriority).unwrap();
    ledger(&r, id, true, 2);
    let a = finished(&r, id, &[], 2).unwrap();
    assert_eq!(a.targets, [TargetRef::Object(food)]);
    assert_eq!(a.target_pins, pins);
    assert_eq!(zone(&r, food), Zone::Graveyard);
    assert!(!a.target_occurrence_is_current(0, r.state()));
}
#[test]
fn original_and_copy() {
    for change in [false, true] {
        let (mut s, id, food) = setup(LIGHT, "CR", BEARS);
        let [a, b] = [0, 1].map(|_| card(&mut s, P1, BEARS, Zone::Battlefield));
        let mut r = start(s, id);
        let key = admitted(&r, id, 2);
        answer(&mut r, 0);
        sacrifice(&mut r, key, &[food], food);
        select(&mut r, vec![TargetRef::Object(a)]);
        ledger(&r, id, true, 2);
        let original = |r: &GameRunner| {
            check_target(r, finished(r, id, &[], 2).unwrap(), &[TargetRef::Object(a)])
        };
        original(&r);
        r.resolve_top();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::CopyRetarget { .. }
        ));
        withheld(r.state());
        r.act(if change {
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(b)),
            }
        } else {
            GameAction::KeepAllCopyTargets
        })
        .unwrap();
        original(&r);
        assert_eq!(r.state().stack.len(), 2);
        let copy = &r.state().stack[1];
        assert_ne!(copy.id, id);
        let StackEntryKind::Spell {
            ability: Some(ability),
            ..
        } = &copy.kind
        else {
            panic!()
        };
        check_target(
            &r,
            ability,
            &[TargetRef::Object(if change { b } else { a })],
        );
    }
}

#[test]
fn funded() {
    for tax in [false, true] {
        let budget = if tax { "CCCCCB" } else { "CCCCB" };
        let (mut s, id, food) = setup(JOIN, budget, BEARS);
        if tax {
            card(&mut s, P1, "Thalia, Guardian of Thraben", Zone::Battlefield);
        }
        let r = start(s, id);
        let key = admitted(&r, id, 2);
        for index in [0, budget.len() - 1] {
            reject(&r, |s| {
                s.players[0].mana_pool.remove_at(index).unwrap();
            });
        }
        for i in [0, 1] {
            let mut branch = GameRunner::from_state(r.state().clone());
            answer(&mut branch, i);
            if i == 0 {
                sacrifice(&mut branch, key, &[food], food);
            }
            ledger(&branch, id, i == 0, budget.len() as u32);
            assert_eq!(branch.state().players[0].mana_pool.total(), 0);
        }
    }
}

#[test]
fn skips_unpayable() {
    for (name, budget) in [(JOIN, "CCCCB"), (LIGHT, "CR"), (CHAT, "CU")] {
        let power = if name == CHAT { 1 } else { 2 };
        let (mut s, id, food) = setup(name, budget, BEARS);
        let a = card(&mut s, P1, BEARS, Zone::Battlefield);
        let mut clean = start(s, id);
        let key = admitted(&clean, id, power);
        reject(&clean, |s| {
            s.objects.get_mut(&food).unwrap().controller = P1
        });
        answer(&mut clean, 0);
        sacrifice(&mut clean, key, &[food], food);
        if name == LIGHT {
            select(&mut clean, vec![TargetRef::Object(a)]);
        }
        ledger(&clean, id, true, budget.len() as u32);
        for mode in 0..3 {
            let (mut s, id) = board(name, budget);
            let target = if mode != 0 || name == LIGHT {
                let a = card(&mut s, P1, BEARS, Zone::Battlefield);
                card(&mut s, P1, BEARS, Zone::Battlefield);
                Some(a)
            } else {
                None
            };
            if mode == 2 {
                card(
                    &mut s,
                    P0,
                    if power == 1 { "Ornithopter" } else { "Memnite" },
                    Zone::Battlefield,
                );
            }
            let mut r = start(s, id);
            if name == LIGHT {
                select(&mut r, vec![TargetRef::Object(target.unwrap())]);
            }
            ledger(&r, id, false, budget.len() as u32);
        }
    }
}

#[test]
fn current_power() {
    for (creature, base, source, player, modified) in [
        ("Memnite", 1, "Glorious Anthem", P0, 2),
        (GIANT, 3, "Elesh Norn, Grand Cenobite", P1, 1),
    ] {
        for active in [false, true] {
            let (mut s, id, food) = setup(JOIN, "CCCCB", creature);
            if active {
                card(&mut s, player, source, Zone::Battlefield);
            }
            let mut r = build(s);
            engine::game::layers::evaluate_layers(r.state_mut());
            let o = &r.state().objects[&food];
            let current = if active { modified } else { base };
            assert_eq!(o.effective_base_power(Reader::Ability), Some(base));
            assert_eq!(o.power(Reader::Ability), Some(current));
            cast(&mut r, id);
            if current >= 2 {
                let key = admitted(&r, id, 2);
                answer(&mut r, 0);
                sacrifice(&mut r, key, &[food], food);
            }
            ledger(&r, id, current >= 2, 5);
        }
    }
    let (mut s, id, food) = setup(JOIN, "CCCCB", "Memnite");
    let giant = card(&mut s, P0, GIANT, Zone::Battlefield);
    card(&mut s, P0, "Glorious Anthem", Zone::Battlefield);
    let mut r = build(s);
    engine::game::layers::evaluate_layers(r.state_mut());
    cast(&mut r, id);
    let key = admitted(&r, id, 2);
    answer(&mut r, 0);
    sacrifice(&mut r, key, &[food, giant], food);
    ledger(&r, id, true, 5);
}

#[test]
fn exactly_one() {
    let (mut s, id, bear) = setup(JOIN, "CCCCB", BEARS);
    let giant = card(&mut s, P0, GIANT, Zone::Battlefield);
    let small = card(&mut s, P0, "Memnite", Zone::Battlefield);
    let other = card(&mut s, P1, GIANT, Zone::Battlefield);
    let land = card(&mut s, P0, "Forest", Zone::Battlefield);
    let mut r = build(s);
    r.state_mut().objects.get_mut(&land).unwrap().tapped = true;
    cast(&mut r, id);
    let key = admitted(&r, id, 2);
    answer(&mut r, 0);
    for cards in [
        vec![],
        vec![bear, bear],
        vec![bear, giant],
        vec![small],
        vec![other],
        vec![land],
    ] {
        let before = checkpoint(r.state());
        assert!(apply(r.state_mut(), P0, GameAction::SelectCards { cards }).is_err());
        assert_eq!(checkpoint(r.state()), before);
        for (chosen, left) in [(bear, giant), (giant, bear)] {
            let mut branch = GameRunner::from_state(r.state().clone());
            sacrifice(&mut branch, key, &[bear, giant], chosen);
            ledger(&branch, id, true, 5);
            assert_eq!(zone(&branch, chosen), Zone::Graveyard);
            assert_eq!(zone(&branch, left), Zone::Battlefield);
        }
    }
}

fn change_cost(s: &mut GameState, id: ObjectId, mask: u8, cost: &AdditionalCost) {
    let WaitingFor::OptionalCostChoice {
        cost: wait,
        pending_cast: p,
        ..
    } = &mut s.waiting_for
    else {
        panic!()
    };
    if mask & 1 != 0 {
        *wait = cost.clone();
    }
    if mask & 2 != 0 {
        p.additional_cost_queue[0].cost = cost.clone();
    }
    if mask & 4 != 0 {
        s.objects.get_mut(&id).unwrap().additional_cost = Some(cost.clone());
    }
    if mask & 8 != 0 {
        let mut f = face(s, id).clone();
        f.additional_cost = Some(cost.clone());
        crate::support::install_synthetic_card_db(s, &[f]);
        assert_eq!(face(s, id).additional_cost.as_ref(), Some(cost));
    }
}
fn operand_faults(masks: &[u8]) {
    use engine::types::ability::{CostObjectCount, FilterProp, QuantityRef, SacrificeRequirement};
    let (mut s, id, _) = setup(JOIN, "CCCCB", BEARS);
    card(&mut s, P0, GIANT, Zone::Battlefield);
    let r = start(s, id);
    admitted(&r, id, 2);
    for index in 0u32..21 {
        let mut v = operand(2);
        let cost = &mut v["data"]["cost"];
        let target = &mut cost["target"];
        let props = &mut target["properties"];
        let prop = &mut props[0];
        match index {
            0 | 1 => cost["count"] = json!(index * 2),
            2 | 3 => {
                cost.as_object_mut().unwrap().remove("count");
                cost["requirement"] = json!(SacrificeRequirement::ObjectCount {
                    bounds: CostObjectCount::AtLeast { count: index - 1 }
                });
            }
            4 => prop["stat"] = json!("Toughness"),
            5 => prop["stat"] = json!("TotalPowerToughness"),
            6 => prop["comparator"] = json!("GT"),
            7 => prop["comparator"] = json!("LE"),
            8 => prop["scope"] = json!("Base"),
            9 | 10 => prop["value"]["value"] = json!(if index == 9 { 1 } else { 3 }),
            11 => {
                prop["value"] = json!(QuantityExpr::Ref {
                    qty: QuantityRef::Variable { name: "X".into() }
                })
            }
            12 => *props = json!([]),
            13 => {
                let dup = prop.clone();
                props.as_array_mut().unwrap().push(dup);
            }
            14 => props.as_array_mut().unwrap().push(json!(FilterProp::Token)),
            15 => target["type_filters"] = json!(["Artifact"]),
            16 => target["controller"] = json!(ControllerRef::You),
            17 => target["controller"] = json!(ControllerRef::Opponent),
            18 => *cost = json!(life(1)),
            19 => v["data"]["printed_additional_cost_ordinal"] = json!(0),
            _ => v["data"]["repeatable"] = json!(true),
        }
        let forged: AdditionalCost = serde_json::from_value(v).unwrap();
        assert_ne!(&forged, offer(&r, id).0);
        for &mask in masks {
            reject(&r, |s| change_cost(s, id, mask, &forged));
        }
    }
}
#[test]
fn isolated_operand() {
    operand_faults(&[1, 2, 4, 8]);
}
fn replace_keywords(s: &mut GameState, id: ObjectId, keywords: &[Keyword], mask: u8) {
    if mask & 1 != 0 {
        let mut f = face(s, id).clone();
        f.keywords = keywords.to_vec();
        crate::support::install_synthetic_card_db(s, &[f]);
        assert_eq!(face(s, id).keywords, keywords);
    }
    let o = s.objects.get_mut(&id).unwrap();
    if mask & 2 != 0 {
        o.base_keywords = keywords.to_vec();
    }
    if mask & 4 != 0 {
        o.keywords = keywords.to_vec();
    }
}
#[test]
fn coherent_forgery() {
    operand_faults(&[15]);
    let (r, id, _) = join();
    admitted(&r, id, 2);
    reject(&r, |s| replace_keywords(s, id, &[Keyword::Casualty(3)], 7));
}
fn domain(power: u32, fixed: i32) {
    let (r, id, food) = join();
    admitted(&r, id, 2);
    reject(&r, |s| {
        replace_keywords(s, id, &[Keyword::Casualty(power)], 7);
        let forged = serde_json::from_value(operand(fixed)).unwrap();
        change_cost(s, id, 15, &forged);
        let AdditionalCost::Optional {
            cost: AbilityCost::Sacrifice(cost),
            ..
        } = forged
        else {
            panic!()
        };
        assert_eq!(power as i32, fixed);
        assert_eq!(
            engine::game::casting::find_eligible_sacrifice_targets(s, P0, id, None, &cost.target),
            [food]
        );
        let filtered = filter_state_for_viewer(s, P0);
        assert_eq!(filtered.objects[&id].keywords, [Keyword::Casualty(power)]);
    });
}
#[test]
fn zero_threshold() {
    domain(0, 0);
}
#[test]
fn overflowing_threshold() {
    domain(i32::MAX as u32 + 1, i32::MIN);
}
fn reject_live_mismatch(edit: impl FnOnce(&mut GameState, &mut GameState, ObjectId, ObjectId)) {
    let (r, id, food) = join();
    admitted(&r, id, 2);
    let filtered = filter_state_for_viewer(r.state(), P0);
    let before = checkpoint(r.state());
    let view = project(r.state(), &filtered, P0);
    assert_eq!(view, choice(&r, P0));

    let mut changed = r.state().clone();
    let mut disclosed = filtered.clone();
    edit(&mut changed, &mut disclosed, id, food);
    assert_eq!(changed.waiting_for, r.state().waiting_for);
    for _ in 0..2 {
        assert!(project(&changed, &disclosed, P0).is_null());
    }

    assert_eq!(checkpoint(r.state()), before);
    assert_eq!(project(r.state(), &filtered, P0), view);
    admitted(&r, id, 2);
}

#[test]
fn live_threshold_disagreement() {
    reject_live_mismatch(|state, disclosed, id, _| {
        replace_keywords(state, id, &[Keyword::Casualty(3)], 1 | 2);
        disclosed.objects.get_mut(&id).unwrap().keywords = vec![Keyword::Casualty(3)];
        assert_eq!(state.objects[&id].keywords, [Keyword::Casualty(2)]);
    });
}

#[test]
fn sourceless_grant_without_live_keyword() {
    reject_live_mismatch(|state, disclosed, id, food| {
        state.objects.get_mut(&id).unwrap().keywords.clear();
        // Next-spell modifiers retain their source, but their queue keys do not.
        grant_next(state, food, Keyword::Casualty(2));
        assert_eq!(disclosed.objects[&id].keywords, [Keyword::Casualty(2)]);
    });
}

#[test]
fn printed_tiers() {
    use engine::types::card_type::CoreType;
    let (r, id, _) = join();
    admitted(&r, id, 2);
    for tier in [1, 2, 4] {
        reject(&r, |s| {
            let mut f = face(s, id).clone();
            let o = s.objects.get_mut(&id).unwrap();
            let ty = if tier == 1 {
                &mut f.card_type
            } else if tier == 2 {
                &mut o.base_card_types
            } else {
                &mut o.card_types
            };
            ty.core_types = vec![CoreType::Planeswalker];
            if tier == 1 {
                crate::support::install_synthetic_card_db(s, &[f]);
            }
        });
        for ks in [
            vec![],
            vec![Keyword::Casualty(2); 2],
            vec![Keyword::Casualty(2), Keyword::Casualty(3)],
            vec![Keyword::Casualty(3)],
        ] {
            reject(&r, |s| replace_keywords(s, id, &ks, tier));
            if tier == 4 {
                let mut filtered = filter_state_for_viewer(r.state(), P0);
                filtered.objects.get_mut(&id).unwrap().keywords = ks;
                for _ in 0..2 {
                    assert!(project(r.state(), &filtered, P0).is_null());
                }
                admitted(&r, id, 2);
            }
        }
    }
}
#[test]
fn announcement_and_provisional_spell() {
    let (mut s, id, _) = setup(JOIN, "CCCCB", BEARS);
    let twin = card(&mut s, P0, JOIN, Zone::Hand);
    let r = start(s, id);
    admitted(&r, id, 2);
    super::bargain::announcement_faults(&r, id, twin, &question(2));
    admitted(&r, id, 2);
}
#[test]
fn history_and_obligations() {
    let (mut s, id, food) = setup(JOIN, "CCCCBC", BEARS);
    card(&mut s, P0, BEARS, Zone::Battlefield);
    let r = start(s, id);
    admitted(&r, id, 2);
    super::bargain::debt_faults(&r, id, food, &question(2));
    for rows in [
        vec![Payment::new(Origin::Casualty, 0)],
        vec![Payment::new(Origin::Casualty, 1); 2],
        vec![Payment::new(Origin::Bargain, 1)],
    ] {
        reject(&r, |s| {
            pending(s)
                .ability
                .context
                .additional_cost_payments
                .clone_from(&rows)
        });
        reject(&r, |s| {
            s.objects
                .get_mut(&id)
                .unwrap()
                .additional_cost_payments
                .clone_from(&rows)
        });
    }
    for base in [None, Some(ManaCost::SelfManaCost), Some(price("{3}{B}"))] {
        reject(&r, |s| pending(s).base_cost = base);
    }
    reject(&r, |s| {
        pending(s).declared_mana_additions.push(ManaCost::Cost {
            generic: u32::MAX,
            shards: vec![],
        })
    });
    for (a, b) in [
        (Some(food), None),
        (None, Some(food)),
        (Some(food), Some(food)),
    ] {
        reject(&r, |s| {
            let p = pending(s);
            p.alt_cost_grant_source = a;
            p.ability.context.alt_cost_grant_source = b;
        });
    }
}
fn life(value: i32) -> AbilityCost {
    AbilityCost::PayLife {
        amount: QuantityExpr::Fixed { value },
    }
}

#[test]
fn as_foretold() {
    use engine::types::counter::CounterType;
    for accept in [true, false] {
        let (mut s, id, fodder) = setup(CHAT, "CU", "Memnite");
        let source = card(&mut s, P0, "As Foretold", Zone::Battlefield);
        s.with_counter(source, CounterType::Time, 2);
        let mut r = start(s, id);
        assert_eq!(offer(&r, id).1.alt_cost_grant_source, Some(source));
        answer(&mut r, usize::from(!accept));
        admitted(&r, id, 1);
        let p = offer(&r, id).1;
        assert_eq!(
            p.alternative_cost_election,
            if accept {
                Election::Accepted
            } else {
                Election::Declined
            }
        );
        assert_eq!(p.alt_cost_grant_source, Some(source));
        assert_eq!(
            p.ability.context.alt_cost_grant_source,
            accept.then_some(source)
        );
        for (a, b) in [
            (None, None),
            (None, Some(source)),
            (Some(fodder), Some(fodder)),
            (Some(fodder), p.ability.context.alt_cost_grant_source),
            (Some(source), Some(fodder)),
            (Some(source), (!accept).then_some(source)),
        ] {
            reject(&r, |s| {
                let p = pending(s);
                p.alt_cost_grant_source = a;
                p.ability.context.alt_cost_grant_source = b;
            });
        }
        reject(&r, |s| {
            pending(s).alternative_cost_election = Election::Undecided
        });
        reject(&r, |s| {
            pending(s).ability.context.alternative_mana_cost_paid ^= true
        });
        reject(&r, |s| {
            pending(s).deferred_required_additional_cost = Some(life(1))
        });
        assert!(!r.state().alt_cost_grant_permissions_used.contains(&source));
        let key = admitted(&r, id, 1);
        let mut paid = GameRunner::from_state(r.state().clone());
        answer(&mut paid, 0);
        sacrifice(&mut paid, key, &[fodder], fodder);
        ledger(&paid, id, true, if accept { 0 } else { 2 });
        assert_eq!(
            paid.state()
                .alt_cost_grant_permissions_used
                .contains(&source),
            accept
        );
        answer(&mut r, 1);
        ledger(&r, id, false, if accept { 0 } else { 2 });
        assert_eq!(
            r.state().alt_cost_grant_permissions_used.contains(&source),
            accept
        );
    }
}

#[test]
fn paid_and_free() {
    use engine::types::statics::CastFrequency;
    let (mut s, id, fodder) = setup(CHAT, "CCCUU", "Memnite");
    let source = card(&mut s, P0, "Omniscience", Zone::Battlefield);
    let menu = start(s, id);
    let WaitingFor::CastingVariantChoice { options, .. } = &menu.state().waiting_for else {
        panic!()
    };
    for (variant, base, swap, spent) in [
        (CastingVariant::Normal, price("{1}{U}"), ManaCost::NoCost, 2),
        (
            CastingVariant::HandPermission {
                source,
                frequency: CastFrequency::Unlimited,
            },
            ManaCost::NoCost,
            price("{1}{U}"),
            0,
        ),
    ] {
        let index = options.iter().position(|o| o.variant == variant).unwrap();
        for i in [0, 1] {
            let mut r = GameRunner::from_state(menu.state().clone());
            r.act(GameAction::ChooseCastingVariant { index }).unwrap();
            let key = admitted(&r, id, 1);
            assert_eq!(offer(&r, id).1.base_cost.as_ref(), Some(&base));
            for forged in [
                Some(swap.clone()),
                None,
                Some(price("{2}{U}")),
                Some(price("{1}{R}")),
            ] {
                reject(&r, |s| pending(s).base_cost = forged);
            }
            reject(&r, |s| {
                pending(s).casting_variant = CastingVariant::Adventure
            });
            reject(&r, |s| {
                pending(s).casting_permission_index =
                    Some(engine::types::game_state::CastingPermissionIndex(0))
            });
            answer(&mut r, i);
            if i == 0 {
                sacrifice(&mut r, key, &[fodder], fodder);
            }
            ledger(&r, id, i == 0, spent);
        }
    }
}

#[test]
fn library_latch() {
    for i in [0, 1] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let id = card(&mut s, P0, CHAT, Zone::Library);
        let source = card(&mut s, P0, "Bolas's Citadel", Zone::Battlefield);
        let fodder = card(&mut s, P0, "Memnite", Zone::Battlefield);
        let mut r = start(s, id);
        let key = admitted(&r, id, 1);
        let p = offer(&r, id).1;
        let latch = p
            .ability
            .context
            .top_of_library_cast_latch
            .as_ref()
            .unwrap();
        assert_eq!((latch.source, latch.spell_id), (source, id));
        assert_eq!(p.base_cost, Some(ManaCost::NoCost));
        assert_eq!(p.alternative_cost_election, Election::Accepted);
        assert_eq!(p.deferred_required_additional_cost, Some(life(2)));
        for j in 0..10 {
            reject(&r, |s| {
                let p = pending(s);
                let c = &mut p.ability.context;
                match j {
                    0 => c.top_of_library_cast_latch = None,
                    1 => c.top_of_library_cast_latch.as_mut().unwrap().source = fodder,
                    2 => c.top_of_library_cast_latch.as_mut().unwrap().spell_id = fodder,
                    3 => p.origin_zone = Zone::Hand,
                    4 => p.alternative_cost_election = Election::Declined,
                    5 => c.alternative_mana_cost_paid = false,
                    6 => p.deferred_required_additional_cost = Some(life(3)),
                    7 => p.deferred_required_additional_cost = None,
                    8 => p.base_cost = Some(price("{1}{U}")),
                    _ => {
                        p.alt_cost_grant_source = Some(source);
                        c.alt_cost_grant_source = Some(source);
                    }
                }
            });
        }
        answer(&mut r, i);
        if i == 0 {
            sacrifice(&mut r, key, &[fodder], fodder);
        }
        ledger(&r, id, i == 0, 0);
        assert_eq!(r.state().players[0].life, 18);
        assert_eq!(zone(&r, source), Zone::Battlefield);
    }
}

#[test]
fn resolution_cast() {
    use engine::types::actions::CastChoice;
    use engine::types::game_state::CastOfferKind;

    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let ogre = card(&mut s, P0, "Ogre Battlecaster", Zone::Battlefield);
    let fodder = card(&mut s, P0, "Memnite", Zone::Battlefield);
    let id = card(&mut s, P0, CHAT, Zone::Graveyard);
    let lands = ["Mountain", "Mountain", "Island", "Island"]
        .map(|name| card(&mut s, P0, name, Zone::Battlefield));
    let mut r = build(s);
    bind_interaction_authority(r.state_mut(), InteractionSessionId("resolution".into())).unwrap();
    r.advance_to_combat();
    r.declare_attackers(&[(ogre, AttackTarget::Player(P1))])
        .unwrap();
    for _ in 0..12 {
        match &r.state().waiting_for {
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                r.choose_first_legal_target().unwrap();
            }
            WaitingFor::Priority { .. } => {
                r.act(GameAction::PassPriority).unwrap();
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                r.act(GameAction::DecideOptionalEffect { accept: true })
                    .unwrap();
            }
            _ => break,
        }
    }
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::CastOffer {
        kind: CastOfferKind::GraveyardPaidCast { hit_card, .. }, ..
    } if *hit_card == id),
        "{:?}",
        r.waiting_for_kind()
    );
    r.act(GameAction::GraveyardPaidCastChoice {
        choice: CastChoice::Cast,
    })
    .unwrap();
    let p = offer(&r, id).1;
    assert!(p.casting_permission_index.is_some());
    assert_eq!(p.base_cost, Some(price("{1}{U}{R}{R}")));
    let key = queue_key(&r, id, Origin::Casualty, 0);
    withheld(r.state());
    assert_binary_answers(&r);
    let mut bad = r.state().clone();
    pending(&mut bad).base_cost = Some(price("{1}{U}"));
    withheld(&bad);
    for i in [0, 1] {
        let mut branch = GameRunner::from_state(r.state().clone());
        answer(&mut branch, i);
        if i == 0 {
            sacrifice(&mut branch, key, &[ogre, fodder], fodder);
        }
        assert!(matches!(
            branch.state().waiting_for,
            WaitingFor::ManaPayment { player: P0, .. }
        ));
        for land in lands {
            let tap =
                engine::game::mana_sources::activatable_mana_actions_for_player(branch.state(), P0)
                    .into_iter()
                    .find(|action| {
                        matches!(action, GameAction::TapLandForMana { selection, .. }
                            if selection.source.object_id == land)
                    })
                    .expect("available basic land");
            branch.act(tap).unwrap();
        }
        branch.act(GameAction::PassPriority).unwrap();
        // Ogre Battlecaster also triggers when the offered spell is cast.
        if i == 0 {
            let WaitingFor::OrderTriggers {
                player: P0,
                triggers,
            } = &branch.state().waiting_for
            else {
                panic!("expected Casualty and Ogre Battlecaster");
            };
            assert_eq!(triggers.len(), 2);
            assert!(triggers.iter().any(|t| t.source_id == ogre));
            assert!(triggers
                .iter()
                .any(|t| t.source_id == id && t.description.starts_with("Casualty")));
            branch
                .act(GameAction::OrderTriggers { order: vec![1, 0] })
                .unwrap();
        }
        payment_ledger(&branch, id, i == 0, 4);
        let mut sources: Vec<_> = branch
            .state()
            .stack
            .iter()
            .filter_map(|entry| {
                matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
                    .then_some(entry.source_id)
            })
            .collect();
        sources.sort();
        let mut expected = vec![ogre];
        if i == 0 {
            expected.push(id);
        }
        expected.sort();
        assert_eq!(sources, expected);
        assert!(branch.state().players[0].mana_pool.is_empty());
        assert_eq!(zone(&branch, fodder) == Zone::Graveyard, i == 0);
    }
    let (s, id, _) = setup(CHAT, "CU", "Memnite");
    admitted(&start(s, id), id, 1);
}
#[test]
fn suffix_and_disclosed_wait() {
    let (r, id, fodder) = join();
    admitted(&r, id, 2);
    super::buyback::check_filtered(&r, id, Keyword::Casualty(3));
    let (donor, other, ..) = replicate_board();
    let tail = offer(&donor, other).1.additional_cost_queue[1].clone();
    for j in 0..16 {
        let edit = |s: &mut GameState| {
            let p = pending(s);
            let q = &mut p.additional_cost_queue;
            let key = p.additional_cost_prompt.as_mut().unwrap();
            match j {
                0 => p.additional_cost_prompt = None,
                1 => key.origin = Origin::Bargain,
                2 => key.origin_ordinal = 1,
                3 => key.grant_source = Some(fodder),
                4 => q.clear(),
                5 => q[0].origin = Origin::Bargain,
                6 => q[0].origin_ordinal = 1,
                7 => q[0].grant_source = Some(fodder),
                8 => q.insert(0, tail.clone()),
                9 => q.push(q[0].clone()),
                10 => q.push(tail.clone()),
                11 => {
                    key.origin_ordinal = 1;
                    q[0].origin_ordinal = 1;
                }
                12 => {
                    key.grant_source = Some(fodder);
                    q[0].grant_source = Some(fodder);
                }
                13 => {
                    key.origin = Origin::Bargain;
                    q[0].origin = Origin::Bargain;
                }
                14 => {
                    q.push(tail.clone());
                    q.swap(0, 1);
                    p.additional_cost_prompt = Some(q[0].key());
                }
                _ => q[0].cost = super::buyback::optional("{1}"),
            }
        };
        reject(&r, edit);
        let mut filtered = filter_state_for_viewer(r.state(), P0);
        assert_eq!(project(r.state(), &filtered, P0), choice(&r, P0));
        let clean = checkpoint(&filtered);
        edit(&mut filtered);
        let changed = checkpoint(&filtered);
        assert_ne!(changed, clean);
        for _ in 0..2 {
            assert!(project(r.state(), &filtered, P0).is_null());
        }
        assert_eq!(checkpoint(&filtered), changed);
        assert_eq!(checkpoint(&filter_state_for_viewer(r.state(), P0)), clean);
        admitted(&r, id, 2);
    }
}

#[test]
fn occurrence_and_local_source() {
    use engine::types::interaction::InteractionSlotKind;
    let (r, id, _) = join();
    admitted(&r, id, 2);
    let (s, k, _) = setup(JOIN, "CCCCB", BEARS);
    let mut local = build(s);
    cast(&mut local, k);
    admitted(&local, k, 2);
    assert!(choice(&local, P0).get("interaction_id").is_none());
    local
        .state_mut()
        .active_interaction_slots
        .clone_from(&r.state().active_interaction_slots);
    withheld(local.state());
    for change in 0..11 {
        let mut bad = r.state().clone();
        let slots = &mut bad.active_interaction_slots;
        match change {
            0 => slots.clear(),
            1 => slots.push(slots[0].clone()),
            2 => slots[0].slot_kind = InteractionSlotKind::Mulligan,
            3 => bad.interaction_session_id = Some(InteractionSessionId(String::new())),
            4 => bad.interaction_session_id = Some(InteractionSessionId("s".repeat(129))),
            5 => bad.next_interaction_serial = "0".into(),
            6 => bad.next_interaction_serial = "x".into(),
            7 => bad.next_interaction_serial = "1".repeat(33),
            8 => slots[0].interaction_id.0.clear(),
            9 => slots[0].interaction_id.0 = " ".into(),
            _ => slots[0].interaction_id.0 = "é".repeat(129),
        }
        withheld(&bad);
    }
    reject(&r, |s| s.active_interaction_slots[0].semantic_owner = P1.0);
}

#[test]
fn successive_alternatives() {
    use engine::types::counter::CounterType;
    let (mut s, id, _) = setup(CHAT, "CU", "Memnite");
    let sources = [0, 1].map(|_| {
        let source = card(&mut s, P0, "As Foretold", Zone::Battlefield);
        s.with_counter(source, CounterType::Time, 2);
        source
    });
    let other = card(&mut s, P0, CHAT, Zone::Hand);
    let mut r = start(s, id);
    let first = offer(&r, id).1.alt_cost_grant_source.unwrap();
    let second = sources.into_iter().find(|&source| source != first).unwrap();
    assert!(sources.contains(&first));

    // Only the first permanent grant is offered for a single cast. Declining
    // retains that offer's identity. Spending it opens the other on a new cast.
    let mut decline = GameRunner::from_state(r.state().clone());
    answer(&mut decline, 1);
    admitted(&decline, id, 1);
    let p = offer(&decline, id).1;
    assert_eq!(p.alt_cost_grant_source, Some(first));
    assert_eq!(p.ability.context.alt_cost_grant_source, None);
    answer(&mut decline, 1);
    ledger(&decline, id, false, 2);
    assert!(decline.state().alt_cost_grant_permissions_used.is_empty());

    answer(&mut r, 0);
    admitted(&r, id, 1);
    for context in [false, true] {
        reject(&r, |s| {
            let p = pending(s);
            if context {
                p.ability.context.alt_cost_grant_source = Some(second);
            } else {
                p.alt_cost_grant_source = Some(second);
            }
        });
    }
    answer(&mut r, 1);
    ledger(&r, id, false, 0);
    assert!(r.state().alt_cost_grant_permissions_used.contains(&first));
    if matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P1, .. }
    ) {
        r.act(GameAction::PassPriority).unwrap();
    }
    cast(&mut r, other);
    assert_eq!(offer(&r, other).1.alt_cost_grant_source, Some(second));
    answer(&mut r, 1);
    admitted(&r, other, 1);
    let p = offer(&r, other).1;
    assert_eq!(p.alt_cost_grant_source, Some(second));
    assert_eq!(p.ability.context.alt_cost_grant_source, None);
    answer(&mut r, 1);
    ledger(&r, other, false, 2);
    assert!(!r.state().alt_cost_grant_permissions_used.contains(&second));
}

fn order_pair(r: &mut GameRunner, id: ObjectId, second: ObjectId, label: &str) {
    let WaitingFor::OrderTriggers {
        player: P0,
        triggers,
    } = &r.state().waiting_for
    else {
        panic!("expected trigger order, got {}", r.waiting_for_kind())
    };
    assert_eq!(triggers.len(), 2);
    let first = triggers
        .iter()
        .position(|t| t.source_id == id && t.description == "Casualty")
        .unwrap_or_else(|| panic!("{triggers:?}"));
    let other = &triggers[1 - first];
    assert_eq!(other.source_id, second);
    assert!(other.description.starts_with(label), "{triggers:?}");
    r.act(GameAction::OrderTriggers { order: vec![1, 0] })
        .unwrap();
    assert_eq!(r.state().stack.len(), 3);
}
#[test]
fn variable_and_granted() {
    for (name, budget, fodder, grant, n) in [
        ("Ob Nixilis, the Adversary", "CBR", "Memnite", None, None),
        ("Opt", "U", BEARS, Some(ANHELO), Some(2)),
        ("Memnite", "", BEARS, Some(ASHAD), Some(2)),
        ("Opt", "U", "Memnite", Some(SILVER), Some(1)),
    ] {
        for i in [0, 1] {
            let (mut s, id, food) = setup(name, budget, fodder);
            let source = grant.map(|g| card(&mut s, P0, g, Zone::Battlefield));
            let mut r = start(s, id);
            let key = match n {
                Some(power) => legacy(&r, id, power),
                None => legacy_offer(&r, id),
            };
            assert_eq!((key.origin_ordinal, key.grant_source), (0, source));
            answer(&mut r, i);
            if i == 0 {
                let mut eligible = vec![food];
                if grant == Some(ASHAD) || grant == Some(SILVER) {
                    eligible.push(source.unwrap());
                }
                sacrifice(&mut r, key, &eligible, food);
                if grant == Some(ASHAD) {
                    order_pair(
                        &mut r,
                        id,
                        source.unwrap(),
                        "Whenever you sacrifice another creature",
                    );
                }
            }
            finished(&r, id, &[], budget.len() as u32);
            assert_eq!(
                r.state().objects[&id].additional_cost_payments,
                &[row(key)][..1 - i]
            );
            assert_eq!(
                zone(&r, food),
                if i == 0 {
                    Zone::Graveyard
                } else {
                    Zone::Battlefield
                }
            );
            if let Some(source) = source {
                assert_eq!(zone(&r, source), Zone::Battlefield);
            }
        }
    }
    for (name, budget, grant, owner, n) in
        [(JOIN, "CCCCB", ASHAD, P0, 2), (CHAT, "CU", SILVER, P1, 1)]
    {
        let (mut s, id, _) = setup(name, budget, BEARS);
        card(&mut s, owner, grant, Zone::Battlefield);
        admitted(&start(s, id), id, n);
    }
}
#[test]
fn separate_instances() {
    for (name, budget, grant, n) in [
        (CHAT, "CU", SILVER, 1),
        (JOIN, "CCCCB", ANHELO, 2),
        (CHAT, "CU", ANHELO, 1),
        ("Opt", "U", ANHELO, 0),
    ] {
        for mask in 0..4 {
            let (mut s, id, first) = setup(name, budget, BEARS);
            let second = card(&mut s, P0, BEARS, Zone::Battlefield);
            let source = card(&mut s, P0, grant, Zone::Battlefield);
            let extra = (n == 0).then(|| card(&mut s, P0, SILVER, Zone::Battlefield));
            let mut r = start(s, id);
            let queue = &offer(&r, id).1.additional_cost_queue;
            assert_eq!(queue.len(), 2);
            let keys = [queue[0].key(), queue[1].key()];
            if n == 0 {
                assert_ne!(keys[0].grant_source, keys[1].grant_source);
                assert!(keys
                    .iter()
                    .all(|k| [Some(source), extra].contains(&k.grant_source)));
            } else {
                assert_eq!(
                    [keys[0].grant_source, keys[1].grant_source],
                    [None, Some(source)]
                );
            }
            let mut rows = vec![];
            for (index, key) in keys.into_iter().enumerate() {
                let power = if key.grant_source.is_none() {
                    n
                } else if key.grant_source == Some(source) && grant == ANHELO {
                    2
                } else {
                    1
                };
                assert_eq!(key.origin_ordinal, index as u32);
                assert_eq!(legacy(&r, id, power), key);
                assert_eq!(offer(&r, id).1.additional_cost_queue.len(), 2 - index);
                let pay = mask & (1 << index) != 0;
                answer(&mut r, usize::from(!pay));
                if pay {
                    let mut eligible = vec![second];
                    if rows.is_empty() {
                        eligible.push(first);
                    }
                    if grant == SILVER || power == 1 {
                        eligible.push(source);
                    }
                    eligible.extend(extra);
                    sacrifice(&mut r, key, &eligible, [first, second][index]);
                    rows.push(row(key));
                }
            }
            if mask == 3 && n != 0 {
                order_pair(&mut r, id, id, "Casualty —");
            }
            if mask == 3 && n == 0 {
                // Both grants create the same Casualty copy trigger on Opt.
                assert!(!matches!(
                    r.state().waiting_for,
                    WaitingFor::OrderTriggers { .. }
                ));
                assert_eq!(r.state().stack.len(), 3);
                for entry in r.state().stack.iter().skip(1) {
                    assert_eq!(entry.source_id, id);
                    assert!(matches!(&entry.kind, StackEntryKind::TriggeredAbility {
                        description: Some(label), ..
                    } if label == "Casualty"));
                }
            }
            let a = finished(&r, id, &[], budget.len() as u32).unwrap();
            assert_eq!(a.context.additional_cost_payments, rows);
            assert_eq!(r.state().stack.len(), 1 + rows.len());
            for (i, food) in [first, second].into_iter().enumerate() {
                assert_eq!(zone(&r, food) == Zone::Graveyard, mask & (1 << i) != 0);
            }
        }
    }
}
#[test]
fn grant_channels() {
    // No printed Casualty grant has either injected shape. The nearest printed
    // grant is Silverquill, the Disputant, exercised in `variable_and_granted`.
    use engine::types::ability::{ContinuousModification, Duration};
    for next in [true, false] {
        for printed in [true, false] {
            let (mut s, id, _) = setup(if printed { CHAT } else { "Opt" }, "CU", BEARS);
            let source = card(&mut s, P1, SILVER, Zone::Battlefield);
            let mut r = build(s);
            bind_interaction_authority(r.state_mut(), InteractionSessionId("channel".into()))
                .unwrap();
            let grant = |s: &mut GameState| {
                if next {
                    grant_next(s, source, Keyword::Casualty(1));
                } else {
                    let mut def = s.objects[&source]
                        .static_definitions
                        .iter_all()
                        .find(|d| matches!(d.mode, StaticMode::CastWithKeyword { .. }))
                        .unwrap()
                        .clone();
                    // The player-scoped collector strips the controller only
                    // from a typed filter. Use the donor's instant branch for
                    // these two instants so the opposing donor cannot own it.
                    let Some(TargetFilter::Or { filters }) = def.affected.take() else {
                        panic!()
                    };
                    def.affected = filters.into_iter().find(|filter| matches!(filter,
                        TargetFilter::Typed(t) if t.type_filters.contains(&engine::types::ability::TypeFilter::Instant)));
                    assert!(def.affected.is_some());
                    s.add_transient_continuous_effect(
                        source,
                        P0,
                        Duration::UntilEndOfTurn,
                        TargetFilter::SpecificPlayer { id: P0 },
                        vec![ContinuousModification::GrantStaticAbility {
                            definition: Box::new(def),
                        }],
                        None,
                    )
                    .unwrap();
                }
            };
            if printed {
                let mut clean = GameRunner::from_state(r.state().clone());
                cast(&mut clean, id);
                admitted(&clean, id, 1);
                let mut changed = clean.state().clone();
                grant(&mut changed);
                assert!(
                    project(&changed, &filter_state_for_viewer(&changed, P0), P0).is_null(),
                    "next-spell channel = {next}"
                );
                reject(&clean, grant);
            }
            grant(r.state_mut());
            cast(&mut r, id);
            let count = 1 + usize::from(printed);
            assert_eq!(offer(&r, id).1.additional_cost_queue.len(), count);
            for ordinal in 0..count {
                assert_eq!(legacy(&r, id, 1).origin_ordinal, ordinal as u32);
                answer(&mut r, 1);
            }
            finished(&r, id, &[], count as u32);
            assert_eq!(
                r.state().objects[&id]
                    .cast_spell_keywords
                    .iter()
                    .filter(|k| matches!(k, Keyword::Casualty(1)))
                    .count(),
                count
            );
        }
    }
}
fn replicate_board() -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let (mut s, id, food) = setup(SWAP, "CCCCCCCCCRRR", BEARS);
    let bear = card(&mut s, P1, BEARS, Zone::Battlefield);
    card(&mut s, P1, BEARS, Zone::Battlefield);
    let djinn = card(&mut s, P0, "Djinn Illuminatus", Zone::Battlefield);
    (start(s, id), id, food, bear, djinn)
}
#[test]
fn replicate_tail() {
    for pay in [true, false] {
        for repeat in [true, false] {
            let (mut r, id, food, bear, djinn) = replicate_board();
            let key = legacy(&r, id, 2);
            let q = &offer(&r, id).1.additional_cost_queue;
            assert_eq!(
                q.iter().map(|h| h.origin).collect::<Vec<_>>(),
                [Origin::Casualty, Origin::Replicate]
            );
            let tail = q[1].clone();
            if pay && repeat {
                let (mut s, cid, _) = setup(SWAP, "CCCCCCCCCRRR", BEARS);
                for _ in 0..2 {
                    card(&mut s, P1, BEARS, Zone::Battlefield);
                }
                let clean = start(s, cid);
                admitted(&clean, cid, 2);
                for matched in [false, true] {
                    reject(&clean, |s| {
                        s.objects.insert(djinn, r.state().objects[&djinn].clone());
                        s.battlefield.push_back(djinn);
                        if matched {
                            pending(s).additional_cost_queue.push(tail.clone());
                        }
                    });
                }
            }
            answer(&mut r, usize::from(!pay));
            let mut rows = vec![];
            if pay {
                sacrifice(&mut r, key, &[food, djinn], food);
                rows.push(row(key));
            }
            for count in 0..=u32::from(repeat) {
                let next = queue_key(&r, id, Origin::Replicate, count);
                assert_eq!(next, tail.key());
                assert_eq!(
                    offer(&r, id).0,
                    &AdditionalCost::Optional {
                        cost: AbilityCost::Mana {
                            cost: price("{3}{R}")
                        },
                        repeatability: Repeat::Repeatable,
                        printed_additional_cost_ordinal: None
                    }
                );
                withheld(r.state());
                assert_binary_answers(&r);
                answer(&mut r, usize::from(!repeat || count == 1));
            }
            if repeat {
                rows.push(Payment::new(Origin::Replicate, 1));
            }
            select(&mut r, vec![TargetRef::Object(bear)]);
            if pay && repeat {
                let WaitingFor::OrderTriggers {
                    player: P0,
                    triggers,
                } = &r.state().waiting_for
                else {
                    panic!("{}", r.waiting_for_kind())
                };
                assert_eq!(triggers.len(), 2);
                assert!(triggers.iter().all(|t| t.source_id == id));
                assert!(triggers.iter().any(|t| t.description == "Replicate"));
                assert!(triggers
                    .iter()
                    .any(|t| t.description.starts_with("Casualty —")));
                r.act(GameAction::OrderTriggers { order: vec![1, 0] })
                    .unwrap();
            }
            let spent = if repeat { 8 } else { 4 };
            let a = finished(&r, id, &[], spent).unwrap();
            check_target(&r, a, &[TargetRef::Object(bear)]);
            assert_eq!(a.context.additional_cost_payments, rows);
            assert_eq!(r.state().stack.len(), 1 + rows.len());
            assert_eq!(r.state().players[0].mana_pool.total(), 12 - spent as usize);
            assert_eq!(zone(&r, food) == Zone::Graveyard, pay);
            assert!(r.state().objects[&id]
                .cast_spell_keywords
                .contains(&Keyword::Replicate(ReplicateCost::Mana(
                    ManaCost::SelfManaCost
                ))));
        }
    }
}
fn controller_board(delegated: bool) -> (GameRunner, ObjectId, PlayerId) {
    super::kicker::kicker_with_controller("Rob the Archives", delegated)
}

#[test]
fn controlled() {
    for delegated in [false, true] {
        for i in 0..3 {
            let (mut r, id, seat) = controller_board(delegated);
            admitted(&r, id, 1);
            assert_eq!(authorized_submitters(r.state()), [seat]);
            let fodder = r
                .state()
                .battlefield
                .iter()
                .copied()
                .find(|k| r.state().objects[k].name == "Memnite")
                .unwrap();
            let action = if i == 2 {
                GameAction::CancelCast
            } else {
                GameAction::DecideOptionalCost { index: i }
            };
            let before = checkpoint(r.state());
            assert!(apply(
                r.state_mut(),
                if delegated { P0 } else { P1 },
                action.clone()
            )
            .is_err());
            assert_eq!(checkpoint(r.state()), before);
            apply(r.state_mut(), seat, action).unwrap();
            if i == 0 {
                apply(
                    r.state_mut(),
                    seat,
                    GameAction::SelectCards {
                        cards: vec![fodder],
                    },
                )
                .unwrap();
            }
            if i == 2 {
                assert_eq!(zone(&r, id), Zone::Hand);
            } else {
                ledger(&r, id, i == 0, 2);
            }
            for p in [P0, P1] {
                let taps = r
                    .state()
                    .battlefield
                    .iter()
                    .filter(|k| {
                        let o = &r.state().objects[k];
                        o.controller == p && o.name == "Mountain" && o.tapped
                    })
                    .count();
                assert_eq!(taps, 2 * usize::from(p == P0 && i != 2));
            }
        }
    }
}
#[test]
fn hidden() {
    // CR 406.3a: Gonti's card should turn face up just before it is announced.
    // This checks the fallback during the engine's existing reveal delay.
    for i in 0..3 {
        let (mut r, id) = super::kicker::hidden_offer(JOIN);
        let key = legacy(&r, id, 2);
        withheld(r.state());
        assert_binary_answers(&r);
        let grants = r.state().objects[&id].casting_permissions.clone();
        let fodder = r
            .state()
            .battlefield
            .iter()
            .copied()
            .find(|k| r.state().objects[k].name == BEARS)
            .unwrap();
        if i == 2 {
            r.act(GameAction::CancelCast).unwrap();
            assert_eq!(zone(&r, id), Zone::Exile);
            assert_eq!(r.state().objects[&id].casting_permissions, grants);
            continue;
        }
        answer(&mut r, i);
        if i == 0 {
            let gonti = *r
                .state()
                .battlefield
                .iter()
                .find(|k| r.state().objects[k].name == "Gonti, Lord of Luxury")
                .unwrap();
            sacrifice(&mut r, key, &[fodder, gonti], fodder);
        }
        ledger(&r, id, i == 0, 5);
    }
}

#[test]
fn old_saves_and_restored_key() {
    for response_spell in [false, true] {
        let (mut r, id, fodder, raw, power) = if response_spell {
            let (r, id, _, food) = response();
            (r, id, food, include_str!("casualty-response.json"), 1)
        } else {
            let (s, id, food) = setup(JOIN, "CCCCB", BEARS);
            let mut r = build(s);
            bind_interaction_authority(r.state_mut(), InteractionSessionId("kicker".into()))
                .unwrap();
            (
                r,
                id,
                food,
                include_str!("../../../../../client/e2e/casualty.state.json"),
                2,
            )
        };
        let original = r.state().clone();
        cast(&mut r, id);
        let raw: Value = serde_json::from_str(raw).unwrap();
        admitted(&r, id, power);
        assert_eq!(
            raw["waiting_for"],
            checkpoint(r.state())["state"]["waiting_for"]
        );
        assert!(!raw.to_string().contains("choice_presentation"));
        let rebind = |saved| {
            let mut twin = restore(saved);
            bind_interaction_authority(twin.state_mut(), InteractionSessionId("reloaded".into()))
                .unwrap();
            twin
        };
        for keyless in [false, true] {
            let mut saved = raw.clone();
            if keyless {
                assert!(saved["waiting_for"]["data"]["pending_cast"]
                    .as_object_mut()
                    .unwrap()
                    .remove("additional_cost_prompt")
                    .is_some());
            }
            for i in 0..3 {
                let mut twin = rebind(saved.clone());
                let key = admitted(&twin, id, power);
                assert_ne!(
                    choice(&r, P0)["interaction_id"],
                    choice(&twin, P0)["interaction_id"]
                );
                assert_eq!(
                    offer(&twin, id).1.additional_cost_prompt,
                    offer(&r, id).1.additional_cost_prompt
                );
                if i == 2 {
                    let old = choice(&twin, P0);
                    twin.act(GameAction::CancelCast).unwrap();
                    let state = twin.state();
                    assert!(matches!(
                        state.waiting_for,
                        WaitingFor::Priority { player: P0, .. }
                    ));
                    assert!(state.pending_cast.is_none());
                    assert_eq!(state.stack, original.stack);
                    assert_eq!(state.battlefield, original.battlefield);
                    assert_eq!(zone(&twin, fodder), Zone::Battlefield);
                    assert_eq!(zone(&twin, id), Zone::Hand);
                    assert_eq!(state.players[0].hand, original.players[0].hand);
                    for (player, prior) in state.players.iter().zip(&original.players) {
                        assert_eq!(player.mana_pool, prior.mana_pool);
                    }
                    assert_eq!(
                        state.objects[&id].casting_permissions,
                        original.objects[&id].casting_permissions
                    );
                    assert!(state.objects[&id].additional_cost_payments.is_empty());
                    assert_eq!(state.objects[&id].additional_cost_payment_count, 0);
                    cast(&mut twin, id);
                    admitted(&twin, id, power);
                    assert_ne!(choice(&twin, P0)["interaction_id"], old["interaction_id"]);
                    continue;
                }
                answer(&mut twin, i);
                if i == 0 {
                    sacrifice(&mut twin, key, &[fodder], fodder);
                }
                ledger(&twin, id, i == 0, if response_spell { 2 } else { 5 });
                if response_spell {
                    let shock = twin.state().stack[0].source_id;
                    check_target(
                        &twin,
                        finished(&twin, id, &[], 2).unwrap(),
                        &[TargetRef::Object(shock)],
                    );
                }
            }
            for j in 0..if keyless { 5 } else { 2 } {
                let mut bad = saved.clone();
                let wait = &mut bad["waiting_for"]["data"];
                let p = &mut wait["pending_cast"];
                if keyless {
                    match j {
                        0 => wait["origin"] = json!(Origin::Offspring),
                        1 => p["additional_cost_queue"][0]["origin"] = json!(Origin::Offspring),
                        2 => p["additional_cost_queue"] = json!([]),
                        3 => {
                            p["additional_cost_queue"][0]["cost"] =
                                json!(super::buyback::optional("{1}"))
                        }
                        _ => wait["cost"] = json!(super::buyback::optional("{1}")),
                    }
                } else if j == 0 {
                    p["additional_cost_prompt"]["origin_ordinal"] = json!(1);
                } else {
                    p["additional_cost_prompt"]["grant_source"] = json!(fodder);
                }
                let expected = if keyless {
                    (j >= 3).then(|| offer(&r, id).1.additional_cost_prompt.unwrap())
                } else {
                    Some(
                        serde_json::from_value(
                            wait["pending_cast"]["additional_cost_prompt"].clone(),
                        )
                        .unwrap(),
                    )
                };
                let twin = rebind(bad);
                assert_eq!(offer(&twin, id).1.additional_cost_prompt, expected);
                withheld(twin.state());
                admitted(&rebind(saved.clone()), id, power);
            }
        }
    }
}
pub(super) fn record_frames(frames: &mut Value) {
    for (label, name, budget, food, grant, power) in [
        (
            "VariableOffer",
            "Ob Nixilis, the Adversary",
            "CBR",
            "Memnite",
            None,
            None,
        ),
        (
            "GrantedOffer",
            "Burst Lightning",
            "RRRRR",
            BEARS,
            Some(ANHELO),
            Some(2),
        ),
        ("MultipleOffer", CHAT, "CU", BEARS, Some(SILVER), Some(1)),
    ] {
        let (mut s, id, _) = setup(name, budget, food);
        if let Some(source) = grant {
            card(&mut s, P0, source, Zone::Battlefield);
        }
        let r = start(s, id);
        match power {
            Some(n) => legacy(&r, id, n),
            None => legacy_offer(&r, id),
        };
        frames[label] = capture(&r, P0);
    }
    let (r, id, ..) = replicate_board();
    legacy(&r, id, 2);
    frames["CompetingOffer"] = capture(&r, P0);
    let (mut r, id, _, _) = response();
    cast(&mut r, id);
    admitted(&r, id, 1);
    frames["Casualty"] = capture(&r, P0);
    let (mut r, id, _) = join();
    admitted(&r, id, 2);
    frames["CasualtyJoin"] = capture(&r, P0);
    r.act(GameAction::CancelCast).unwrap();
    cast(&mut r, id);
    admitted(&r, id, 2);
    frames["CasualtyRecast"] = capture(&r, P0);
    for (label, name, budget, food, power) in [
        ("CasualtyChat", CHAT, "CU", "Memnite", 1),
        ("CasualtySwap", SWAP, "CCCR", BEARS, 2),
        ("CasualtyLight", LIGHT, "CR", BEARS, 2),
        ("CasualtyProfits", "Cut of the Profits", "CCBB", GIANT, 3),
        ("CasualtyShipment", "Illicit Shipment", "CCCBB", GIANT, 3),
    ] {
        let (mut s, id, _) = setup(name, budget, food);
        if power == 2 {
            for _ in 0..2 {
                card(&mut s, P1, BEARS, Zone::Battlefield);
            }
        }
        let r = start(s, id);
        admitted(&r, id, power);
        frames[label] = capture(&r, P0);
    }
    for delegated in [false, true] {
        let (r, id, seat) = controller_board(delegated);
        admitted(&r, id, 1);
        frames[if delegated {
            "CasualtyDelegated"
        } else {
            "CasualtyOwner"
        }] = capture(&r, seat);
    }
    let (r, id) = super::kicker::hidden_offer(JOIN);
    legacy(&r, id, 2);
    frames["CasualtyHidden"] = capture(&r, P0);
}
