//! Casting declarations and their subsequent payment and resolution boundaries.
use super::*;
use engine::types::ability::{
    AdditionalCost, AdditionalCostRepeatability as Repeat,
    KickerVariant::{self, First, Second},
    ResolvedAbility,
};
use engine::types::game_state::{PendingCast, StackEntryKind};
use engine::types::mana::parse_mtgjson_mana_cost as price;

const KAVU: &str = "Pouncing Kavu";
const ANGEL: &str = "Archangel of Wrath";
const CHALICE: &str = "Everflowing Chalice";
pub(super) const BEARS: &str = "Grizzly Bears";
pub(super) const LION: &str = "Silvercoat Lion";
const BLOOD: &str = "Blood Beckoning";

pub(super) fn board(name: &str, budget: &str) -> (GameScenario, ObjectId) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    for p in [P0, P1] {
        card(&mut s, p, "Forest", Zone::Library);
    }
    let id = card(&mut s, P0, name, Zone::Hand);
    pool(&mut s, P0, budget);
    (s, id)
}
pub(super) fn pool(s: &mut GameScenario, p: PlayerId, budget: &str) {
    use ManaType::*;
    s.with_mana_pool(
        p,
        budget
            .chars()
            .map(|c| {
                ManaUnit::new(
                    match c {
                        'C' => Colorless,
                        'W' => White,
                        'U' => Blue,
                        'B' => Black,
                        'R' => Red,
                        'G' => Green,
                        _ => panic!("bad pool"),
                    },
                    ObjectId(0),
                    false,
                    vec![],
                )
            })
            .collect(),
    );
}
pub(super) fn cast(r: &mut GameRunner, id: ObjectId) {
    r.act(GameAction::CastSpell {
        object_id: id,
        card_id: r.state().objects[&id].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
}
pub(super) fn start(s: GameScenario, id: ObjectId) -> GameRunner {
    let mut r = build(s);
    bind_interaction_authority(r.state_mut(), InteractionSessionId("kicker".into())).unwrap();
    cast(&mut r, id);
    r
}
pub(super) fn offer(r: &GameRunner, id: ObjectId) -> (&AdditionalCost, &PendingCast) {
    let WaitingFor::OptionalCostChoice {
        player,
        cost,
        pending_cast: p,
        ..
    } = &r.state().waiting_for
    else {
        panic!(
            "{}: expected optional cost, got {:?}",
            r.state().objects[&id].name,
            r.waiting_for_kind()
        )
    };
    assert_eq!(
        (*player, p.object_id, p.card_id),
        (P0, id, r.state().objects[&id].card_id)
    );
    (cost, p)
}
pub(super) fn answer(r: &mut GameRunner, index: usize) {
    r.act(GameAction::DecideOptionalCost { index }).unwrap();
}
pub(super) fn select(r: &mut GameRunner, targets: Vec<TargetRef>) {
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ));
    r.act(GameAction::SelectTargets { targets }).unwrap();
}
pub(super) fn legacy(r: &GameRunner) {
    assert!(wire(r.state(), Some(P0))["derived"]
        .get("choice_presentation")
        .is_none());
}
pub(super) fn finished<'a>(
    r: &'a GameRunner,
    id: ObjectId,
    paid: &[KickerVariant],
    spent: u32,
) -> Option<&'a ResolvedAbility> {
    let state = r.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "{}: {:?}",
        state.objects[&id].name,
        r.waiting_for_kind()
    );
    assert!(state.pending_cast.is_none());
    let obj = &state.objects[&id];
    assert_eq!(obj.zone, Zone::Stack);
    assert_eq!(obj.kickers_paid, paid);
    let entry = state
        .stack
        .iter()
        .find(|e| e.source_id == id && matches!(e.kind, StackEntryKind::Spell { .. }))
        .unwrap();
    let StackEntryKind::Spell {
        ability,
        actual_mana_spent,
        ..
    } = &entry.kind
    else {
        unreachable!()
    };
    assert_eq!(*actual_mana_spent, spent, "{}", obj.name);
    if let Some(a) = ability {
        assert_eq!(a.context.kickers_paid, paid);
        assert_eq!(
            a.context.additional_cost_payments, obj.additional_cost_payments,
            "{}",
            obj.name
        );
    }
    ability.as_deref()
}
pub(super) fn single() -> Value {
    json!({"type":"Single"})
}
fn independent(position: KickerVariant, retained: Option<&str>) -> Value {
    json!({"type":"Independent","position":position,"retained":retained.map(price)})
}
fn multi(n: u32) -> Value {
    json!({"type":"Repeatable","declared":n,"next_total":n+1})
}
pub(super) fn typed(r: &GameRunner, id: ObjectId, c: &str, family: Value) -> Value {
    expected_offer(r, id, c, family, None)
}
pub(super) fn expected_offer(
    r: &GameRunner,
    id: ObjectId,
    c: &str,
    family: Value,
    damage: Option<[u32; 2]>,
) -> Value {
    let (cost, p) = offer(r, id);
    let WaitingFor::OptionalCostChoice {
        times_kicked,
        origin,
        ..
    } = &r.state().waiting_for
    else {
        unreachable!()
    };
    assert_eq!(*origin, engine::types::ability::AdditionalCostOrigin::Other);
    assert!(p.additional_cost_prompt.is_none() && p.additional_cost_queue.is_empty());
    let repeatability = if family["type"] == "Repeatable" {
        Repeat::Repeatable
    } else {
        Repeat::Once
    };
    let expected = AbilityCost::Mana { cost: price(c) };
    assert_eq!(
        cost,
        &AdditionalCost::Kicker {
            costs: vec![expected.clone()],
            repeatability
        }
    );
    let Some(AdditionalCost::Kicker {
        costs,
        repeatability: flow,
    }) = &p.additional_cost_flow
    else {
        panic!("missing flow")
    };
    assert_eq!(*flow, repeatability);
    let second = family["position"] == "Second";
    assert_eq!(
        costs.len(),
        if family["type"] == "Independent" {
            2
        } else {
            1
        }
    );
    assert_eq!(costs[usize::from(second)], expected);
    let retained = !family["retained"].is_null();
    let count = family["declared"].as_u64().unwrap_or(u64::from(retained)) as usize;
    assert_eq!(*times_kicked as usize, count);
    assert_eq!(p.ability.context.kickers_paid, vec![First; count]);
    assert_eq!(
        p.declined_kickers,
        vec![First; usize::from(second && !retained)]
    );
    let before = checkpoint(r.state());
    let view = choice(r, P0);
    let filtered = filter_state_for_viewer(r.state(), P0);
    let frame = serde_json::to_value(ClientGameStateRef::wrap_filtered(
        r.state(),
        &filtered,
        Some(P0),
    ))
    .unwrap();
    assert_eq!(view, frame["derived"]["choice_presentation"]);
    assert_eq!(before, checkpoint(r.state()));
    assert_eq!(
        view["question"],
        json!({"type":"PayKicker","cost":price(c),"family":family})
    );
    let mut outcomes = json!([
    {"answer":{"type":"Accept"},"label":{"type":"Kick","family":family},"tone":"neutral","remembered_label":null},
    {"answer":{"type":"Decline"},"label":{"type":"DeclineKicker","family":family},"tone":"neutral","remembered_label":null}
    ]);
    if let Some(amounts) = damage {
        for (i, amount) in amounts.into_iter().enumerate() {
            outcomes[i]["label"]["damage_instruction"] = json!({"amount":amount});
        }
    }
    assert_eq!(
        view["outcomes"],
        outcomes,
        "{}",
        r.state().objects[&id].name
    );
    let spell = &r.state().objects[&id];
    if spell.face_down {
        assert!(view["source"].is_null());
    } else {
        assert_eq!(view["source"], json!({"name":spell.name,"object_id":id}));
    }
    assert!(view["default_answer"].is_null());
    assert_eq!(view["trigger_events"], json!([]));
    steps(&view, None, None);
    view["interaction_id"].clone()
}

#[test]
fn single_branches() {
    for index in [0, 1] {
        let (s, id) = board(KAVU, "CCCRR");
        let mut r = start(s, id);
        typed(&r, id, "{2}{R}", single());
        answer(&mut r, index);
        finished(
            &r,
            id,
            if index == 0 { &[First] } else { &[] },
            if index == 0 { 5 } else { 2 },
        );
    }
}
fn independent_branches(pool: &str, a: Option<usize>, b: Option<usize>, paid: &[KickerVariant]) {
    let (s, id) = board(ANGEL, pool);
    let mut r = start(s, id);
    let mut last = Value::Null;
    if let Some(i) = a {
        last = typed(&r, id, "{B}", independent(First, None));
        answer(&mut r, i);
    }
    if let Some(i) = b {
        let next = typed(
            &r,
            id,
            "{R}",
            independent(Second, (a == Some(0)).then_some("{B}")),
        );
        assert_ne!(last, next);
        answer(&mut r, i);
    }
    finished(&r, id, paid, 4 + paid.len() as u32);
    if pool == "CCWWBR" {
        for (color, variant) in [(ManaType::Black, First), (ManaType::Red, Second)] {
            assert_eq!(
                r.state().players[0]
                    .mana_pool
                    .units()
                    .filter(|unit| unit.color == color)
                    .count(),
                usize::from(!paid.contains(&variant))
            );
        }
    }
}

#[test]
fn independent_both() {
    independent_branches("CCWWBR", Some(0), Some(0), &[First, Second]);
}

#[test]
fn independent_keep() {
    independent_branches("CCWWBR", Some(0), Some(1), &[First]);
}

#[test]
fn independent_second() {
    independent_branches("CCWWBR", Some(1), Some(0), &[Second]);
}

#[test]
fn independent_none() {
    independent_branches("CCWWBR", Some(1), Some(1), &[]);
}

#[test]
fn first_unavailable() {
    independent_branches("CCWWR", None, Some(0), &[Second]);
}

#[test]
fn second_unavailable() {
    independent_branches("CCWWB", Some(0), None, &[First]);
}

pub(super) fn resolved(r: &GameRunner) {
    assert!(r.state().stack.is_empty());
    assert_eq!(r.state().waiting_for, WaitingFor::Priority { player: P0 });
}

fn multikick_counts(pool: &str, n: u32) {
    use engine::game::object_reads::Reader;
    use engine::types::counter::CounterType;
    let (s, id) = board(CHALICE, pool);
    let mut r = start(s, id);
    for i in 0..n {
        typed(&r, id, "{2}", multi(i));
        answer(&mut r, 0);
    }
    if pool.len() > 2 {
        typed(&r, id, "{2}", multi(n));
        answer(&mut r, 1);
    }
    finished(&r, id, &vec![First; n as usize], 2 * n);
    r.resolve_top();
    resolved(&r);
    assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
    assert_eq!(
        r.state().objects[&id]
            .counters(Reader::Outside)
            .get(&CounterType::Generic("charge".into()))
            .copied()
            .unwrap_or_default(),
        n
    );
}

#[test]
fn multikick_zero() {
    multikick_counts("CCCCCCCC", 0);
}

#[test]
fn multikick_once() {
    multikick_counts("CCCCCCCC", 1);
}

#[test]
fn multikick_three() {
    multikick_counts("CCCCCCCC", 3);
}

#[test]
fn last_affordable() {
    multikick_counts("CC", 1);
}

fn cancel_and_recast(name: &str, budget: &str, n: usize) {
    let (s, id) = board(name, budget);
    let mut r = start(s, id);
    let initial = choice(&r, P0);
    let mut occurrence = initial["interaction_id"].clone();
    for prior in 0..n {
        answer(&mut r, 0);
        let next = match name {
            ANGEL => typed(&r, id, "{R}", independent(Second, Some("{B}"))),
            CHALICE => typed(&r, id, "{2}", multi(prior as u32 + 1)),
            _ => unreachable!(),
        };
        assert_ne!(occurrence, next);
        occurrence = next;
    }
    let current = choice(&r, P0);
    assert_eq!(offer(&r, id).1.ability.context.kickers_paid, vec![First; n]);
    assert!(current["interaction_id"].is_string());
    assert_eq!(current, choice(&r, P0));
    r.act(GameAction::CancelCast).unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0, .. }
    ));
    assert!(r.state().stack.is_empty() && r.state().pending_cast.is_none());
    assert!(r.state().players[0].hand.contains(&id));
    assert_eq!(r.state().players[0].mana_pool.total(), budget.len());
    assert!(r.state().objects[&id].kickers_paid.is_empty());
    legacy(&r);
    cast(&mut r, id);
    let again = choice(&r, P0);
    assert_eq!(initial["question"], again["question"]);
    assert_ne!(initial["interaction_id"], again["interaction_id"]);
    assert_ne!(current["interaction_id"], again["interaction_id"]);
}

#[test]
fn single_abort() {
    cancel_and_recast(KAVU, "CCCRR", 0);
}

#[test]
fn independent_abort() {
    cancel_and_recast(ANGEL, "CCWWBR", 1);
}

#[test]
fn repeat_abort() {
    cancel_and_recast(CHALICE, "CCCCCCCC", 2);
}

pub(super) fn manual(r: &mut GameRunner, id: ObjectId) {
    r.act(GameAction::CastSpell {
        object_id: id,
        card_id: r.state().objects[&id].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Manual,
    })
    .unwrap();
}
fn activate(r: &mut GameRunner, id: ObjectId) {
    r.act(GameAction::ActivateAbility {
        source_id: id,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
}
#[test]
fn manual_abort() {
    let (mut s, id) = board(KAVU, "CCC");
    let lands = [0, 1].map(|_| card(&mut s, P0, "Mountain", Zone::Battlefield));
    let mut r = build(s);
    activate(&mut r, lands[0]);
    manual(&mut r, id);
    typed(&r, id, "{2}{R}", single());
    answer(&mut r, 0);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    activate(&mut r, lands[1]);
    assert!(r.state().objects[&lands[1]].tapped);
    r.act(GameAction::CancelCast).unwrap();
    // CR 734.1: legal mana activations may stand. Cancellation removes the
    // declaration and leaves both Mountains' unspent mana available.
    assert!(lands.iter().all(|land| r.state().objects[land].tapped));
    assert_eq!(r.state().players[0].mana_pool.total(), 5);
    assert!(r.state().players[0].hand.contains(&id));
    assert!(r.state().objects[&id].kickers_paid.is_empty());
}
#[test]
fn base_x_fixed() {
    // See restricted_mana_spell_properties.rs:2023–2098. Bears is bound before kicker.
    let (mut s, id) = board("Illuminate", "CCCCCCRRU");
    let bears = card(&mut s, P1, BEARS, Zone::Battlefield);
    let mut r = start(s, id);
    let mut offers = 0;
    let mut x = false;
    for _ in 0..6 {
        match r.state().waiting_for {
            WaitingFor::ChooseXValue { .. } => {
                assert!(!x);
                x = true;
                r.act(GameAction::ChooseX { value: 1 }).unwrap();
            }
            WaitingFor::TargetSelection { .. } => select(&mut r, vec![TargetRef::Object(bears)]),
            WaitingFor::OptionalCostChoice { .. } => {
                assert_eq!(
                    offer(&r, id).1.ability.targets,
                    vec![TargetRef::Object(bears)]
                );
                match offers {
                    0 => typed(&r, id, "{2}{R}", independent(First, None)),
                    1 => typed(&r, id, "{3}{U}", independent(Second, Some("{2}{R}"))),
                    _ => panic!("third kicker"),
                };
                offers += 1;
                answer(&mut r, 0);
            }
            WaitingFor::Priority { .. } => break,
            _ => panic!("{}", r.waiting_for_kind()),
        }
    }
    assert_eq!((offers, x), (2, true));
    assert_eq!(
        finished(&r, id, &[First, Second], 9).unwrap().chosen_x,
        Some(1)
    );
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
}
fn grave_targets(two: bool, alt: Option<usize>) {
    let (mut s, id) = board(BLOOD, "CCCB");
    let bears = card(&mut s, P0, BEARS, Zone::Graveyard);
    let lion = two.then(|| card(&mut s, P0, LION, Zone::Graveyard));
    if alt.is_some() {
        let grant = card(&mut s, P0, "As Foretold", Zone::Battlefield);
        s.with_counter(grant, engine::types::counter::CounterType::Time, 1);
    }
    let mut r = start(s, id);
    if let Some(index) = alt {
        let (cost, p) = offer(&r, id);
        assert_eq!(
            cost,
            &AdditionalCost::Choice(vec![
                AbilityCost::Mana { cost: price("{0}") },
                AbilityCost::Mana { cost: price("{B}") }
            ])
        );
        assert!(matches!(
            p.additional_cost_flow,
            Some(AdditionalCost::Kicker { .. })
        ));
        assert!(p.deferred_target_selection);
        super::casting_cost::zero(&r, id);
        answer(&mut r, index);
    }
    if let Some(other) = lion {
        let p = offer(&r, id).1;
        assert!(p.deferred_target_selection && p.ability.targets.is_empty());
        typed(&r, id, "{3}", single());
        answer(&mut r, 0);
        select(
            &mut r,
            vec![TargetRef::Object(bears), TargetRef::Object(other)],
        );
    } else {
        legacy(&r);
    }
    let a = finished(
        &r,
        id,
        if two { &[First] } else { &[] },
        if alt == Some(0) {
            3
        } else if two {
            4
        } else {
            1
        },
    )
    .unwrap();
    assert!(a.targets.contains(&TargetRef::Object(bears)));
    assert_eq!(
        !r.state().alt_cost_grant_permissions_used.is_empty(),
        alt == Some(0)
    );
    r.resolve_top();
    resolved(&r);
    for target in [Some(bears), lion].into_iter().flatten() {
        assert_eq!(r.state().objects[&target].zone, Zone::Hand);
    }
}
#[test]
fn two_graves() {
    grave_targets(true, None);
}
#[test]
fn one_grave() {
    grave_targets(false, None);
}
#[test]
fn price_before_kicker() {
    grave_targets(true, Some(0));
    grave_targets(true, Some(1));
}
#[test]
fn modal_kick() {
    for (kick, empty) in [(true, false), (false, false), (true, true)] {
        let (mut s, id) = board("Inscription of Abundance", "GGGGG");
        let bears = (!empty).then(|| {
            card(&mut s, P1, LION, Zone::Battlefield);
            card(&mut s, P0, BEARS, Zone::Battlefield)
        });
        let mut r = start(s, id);
        assert!(offer(&r, id).1.deferred_modal_choice.is_some());
        typed(&r, id, "{2}{G}", single());
        answer(&mut r, usize::from(!kick));
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ModeChoice { .. }
        ));
        assert!(r
            .act(GameAction::SelectModes {
                indices: if kick { vec![1, 1] } else { vec![0, 1] }
            })
            .is_err());
        let both = kick && !empty;
        r.act(GameAction::SelectModes {
            indices: if both { vec![0, 1] } else { vec![1] },
        })
        .unwrap();
        let mut targets = vec![TargetRef::Player(P0)];
        if both {
            targets.insert(0, TargetRef::Object(bears.unwrap()));
        }
        select(&mut r, targets);
        finished(
            &r,
            id,
            if kick { &[First] } else { &[] },
            if kick { 5 } else { 2 },
        );
    }
}
#[test]
fn printed_vs_reduced() {
    for gecko in [true, false] {
        let (mut s, id) = board(KAVU, "CCRR");
        if gecko {
            card(&mut s, P0, "Vine Gecko", Zone::Battlefield);
        }
        let mut r = start(s, id);
        if gecko {
            typed(&r, id, "{2}{R}", single());
            answer(&mut r, 0);
            assert_eq!(r.state().stack.len(), 2);
        }
        finished(
            &r,
            id,
            if gecko { &[First] } else { &[] },
            if gecko { 4 } else { 2 },
        );
    }
}
#[test]
fn ordered_kick() {
    for i in [0, 1] {
        let (mut s, id) = board("Sprouting Goblin", "CRG");
        card(&mut s, P0, "Defiler of Instinct", Zone::Battlefield);
        let array = card(&mut s, P0, "Goblin Influx Array", Zone::Battlefield);
        let mut r = build(s);
        manual(&mut r, id);
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::DefilerPayment { .. }
        ));
        legacy(&r);
        answer(&mut r, 0);
        typed(&r, id, "{G}", single());
        answer(&mut r, 0);
        let WaitingFor::OrderCostReductions {
            outcomes,
            reductions,
            ..
        } = &r.state().waiting_for
        else {
            panic!("{}", r.waiting_for_kind())
        };
        assert_eq!(outcomes.len(), 2);
        use engine::types::casting_costs::ReductionProvenance;
        assert_eq!(reductions.len(), 2);
        assert_eq!(
            reductions[outcomes[0].order[0]].provenance,
            ReductionProvenance::Defiler
        );
        assert!(
            matches!(reductions[outcomes[1].order[0]].provenance,ReductionProvenance::Static{source,..} if source==array)
        );
        let locked = price(["{G}", "{1}{G}"][i]);
        assert_eq!(outcomes[i].locked_cost, locked);
        r.act(GameAction::OrderCostReductions {
            order: outcomes[i].order.clone(),
            hybrid_announcement: vec![],
        })
        .unwrap();
        assert_eq!(r.state().pending_cast.as_ref().unwrap().cost, locked);
        r.act(GameAction::PassPriority).unwrap();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player: P0, .. }
        ));
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .unwrap();
        finished(&r, id, &[First], 1 + i as u32);
        assert_eq!(r.state().players[0].life, 18);
    }
}
#[test]
fn localized_kickers() {
    let (mut s, id) = board("Depth Defiler", "CCCCUU");
    card(&mut s, P1, BEARS, Zone::Battlefield);
    let mut r = start(s, id);
    typed(&r, id, "{C}", single());
    answer(&mut r, 0);
    assert_eq!(r.state().objects[&id].kickers_paid, [First]);
    let (s, id) = board("Zethi, Arcane Blademaster", "CWUWUW");
    let mut r = start(s, id);
    for n in 0..=2 {
        typed(&r, id, "{W/U}", multi(n));
        answer(&mut r, 0);
    }
    finished(&r, id, &[First; 3], 6);
}

use engine::types::ability::{
    AdditionalCostInstanceKey, AdditionalCostInstancePayment as Payment,
    AdditionalCostOrigin as Origin,
};
pub(super) fn queued(
    r: &GameRunner,
    id: ObjectId,
    want: Origin,
    n: u32,
) -> AdditionalCostInstanceKey {
    legacy(r);
    queue_key(r, id, want, n)
}

pub(super) fn queue_key(
    r: &GameRunner,
    id: ObjectId,
    want: Origin,
    n: u32,
) -> AdditionalCostInstanceKey {
    let (cost, p) = offer(r, id);
    let key = p.additional_cost_prompt.expect("active queue key");
    assert_eq!(key.origin, want);
    assert_eq!(p.additional_cost_queue[0].key(), key);
    assert_eq!(&p.additional_cost_queue[0].cost, cost);
    assert!(
        matches!(r.state().waiting_for,WaitingFor::OptionalCostChoice{origin,times_kicked,..} if origin==want && times_kicked==n)
    );
    assert!(p.ability.context.kickers_paid.is_empty());
    key
}
pub(super) fn pay_cards(r: &mut GameRunner, ids: &[ObjectId]) {
    let WaitingFor::PayCost { choices, .. } = &r.state().waiting_for else {
        panic!("{}", r.waiting_for_kind())
    };
    assert!(ids.iter().all(|id| choices.contains(id)));
    r.act(GameAction::SelectCards {
        cards: ids.to_vec(),
    })
    .unwrap();
}
pub(super) fn payment(r: &mut GameRunner, ids: &[ObjectId]) {
    if matches!(r.state().waiting_for, WaitingFor::PayCost { .. }) {
        pay_cards(r, ids);
    }
}
pub(super) fn zone(r: &GameRunner, id: ObjectId) -> Zone {
    r.state().objects[&id].zone
}
pub(super) fn response(name: &str, budget: &str) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let (mut r, id, shock, bears) = response_board(name, budget, None);
    cast(&mut r, id);
    (r, id, shock, bears)
}
pub(super) fn response_board(
    name: &str,
    budget: &str,
    session: Option<InteractionSessionId>,
) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let (mut s, id) = board(name, budget);
    let shock = card(&mut s, P1, "Shock", Zone::Hand);
    let bears = card(&mut s, P0, BEARS, Zone::Battlefield);
    if name == "Forbid" {
        for _ in 0..2 {
            card(&mut s, P0, "Forest", Zone::Hand);
        }
    } else {
        card(&mut s, P0, "Opt", Zone::Hand);
    }
    pool(&mut s, P1, "RCCC");
    let mut r = build(s);
    if let Some(session) = session {
        bind_interaction_authority(r.state_mut(), session).unwrap();
    }
    r.act(GameAction::PassPriority).unwrap();
    cast(&mut r, shock);
    select(&mut r, vec![TargetRef::Player(P0)]);
    if matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P1, .. }
    ) {
        r.act(GameAction::PassPriority).unwrap();
    }
    (r, id, shock, bears)
}
pub(super) fn target_if_needed(r: &mut GameRunner, id: ObjectId) {
    if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
        select(r, vec![TargetRef::Object(id)]);
    }
}
fn response_costs(name: &str, budget: &str, origin: Origin) {
    for i in [0, 1] {
        let (mut r, id, shock, bears) = response(name, budget);
        if origin == Origin::Other {
            target_if_needed(&mut r, shock);
            assert_eq!(offer(&r, id).1.ability.targets, [TargetRef::Object(shock)]);
            super::casting_cost::force(&r, id);
            assert!(matches!(offer(&r,id).0,AdditionalCost::Choice(v) if v.len()==2));
        } else {
            assert!(offer(&r, id).1.ability.targets.is_empty());
            if origin == Origin::Casualty {
                super::casualty::admitted(&r, id, 1);
                assert!(choice(&r, P0).get("interaction_id").is_none());
            } else {
                queued(&r, id, origin, 0);
            }
        }
        answer(&mut r, i);
        if matches!(
            r.state().waiting_for,
            WaitingFor::ChooseGiftRecipient { .. }
        ) {
            r.act(GameAction::ChooseGiftRecipient { opponent: P1 })
                .unwrap();
        }
        let opt = r
            .state()
            .objects
            .values()
            .find(|o| o.name == "Opt")
            .unwrap()
            .id;
        payment(&mut r, &[if origin == Origin::Other { opt } else { bears }]);
        target_if_needed(&mut r, shock);
        let a = finished(
            &r,
            id,
            &[],
            if origin == Origin::Other {
                5 * i as u32
            } else {
                2
            },
        )
        .unwrap();
        assert!(
            engine::game::ability_utils::flatten_targets_in_chain(a)
                .contains(&TargetRef::Object(shock)),
            "{name}: {:?}",
            a.targets
        );
        match origin {
            Origin::Gift => assert_eq!(a.context.gift_recipient, (i == 0).then_some(P1)),
            Origin::Casualty => {
                assert_eq!(zone(&r, bears) == Zone::Graveyard, i == 0);
                let mut casualty = Payment::new(Origin::Casualty, 1);
                casualty.objects_paid = 1;
                assert_eq!(a.context.additional_cost_payments, &[casualty][..1 - i]);
            }
            Origin::Other => {
                assert_eq!(zone(&r, opt) == Zone::Exile, i == 0);
                assert_eq!(r.state().players[0].life, 19 + i as i32);
            }
            Origin::Kicker
            | Origin::Offspring
            | Origin::Squad
            | Origin::Replicate
            | Origin::Conspire
            | Origin::Bargain
            | Origin::Teamwork
            | Origin::Buyback
            | Origin::Printed => panic!("unexpected response origin {origin:?}"),
        }
    }
}

#[test]
fn gift_queue() {
    response_costs("Bilbo's Gambit", "CW", Origin::Gift);
}

#[test]
fn casualty_queue() {
    response_costs("Make Disappear", "CU", Origin::Casualty);
}

#[test]
fn elective_price() {
    response_costs("Force of Will", "CCCUU", Origin::Other);
}

#[test]
fn unless_payment() {
    for pay in [true, false] {
        let (mut r, id, shock, _) = response("Mana Leak", "CU");
        target_if_needed(&mut r, shock);
        finished(&r, id, &[], 2);
        r.resolve_top();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::UnlessPayment { player: P1, .. }
        ));
        legacy(&r);
        let payer = wire(r.state(), Some(P1));
        let prompt = &payer["state"]["waiting_for"];
        assert_eq!(prompt["type"], "UnlessPayment");
        assert_eq!(prompt["data"]["player"], json!(P1));
        assert!(payer["derived"].get("choice_presentation").is_none());
        r.act(GameAction::PayUnlessCost { pay }).unwrap();
        assert_eq!(
            zone(&r, shock),
            if pay { Zone::Stack } else { Zone::Graveyard }
        );
        assert_eq!(
            r.state().players[1].mana_pool.total(),
            if pay { 0 } else { 3 }
        );
    }
}
pub(super) fn queued_and_printed(
    name: &str,
    budget: &str,
    origin: Origin,
    base: i32,
    extra: i32,
    offspring_price: Option<&str>,
) {
    for i in [0, 1] {
        let (mut s, id) = board(name, budget);
        let fodder = card(
            &mut s,
            if origin == Origin::Replicate { P1 } else { P0 },
            match origin {
                Origin::Bargain | Origin::Replicate => "Memnite",
                Origin::Other => "Raging Goblin",
                _ => BEARS,
            },
            Zone::Battlefield,
        );
        let mut r = start(s, id);
        let key = if origin == Origin::Other {
            legacy(&r);
            let (cost, p) = offer(&r, id);
            assert!(matches!(cost, AdditionalCost::Optional { .. }));
            assert!(
                p.additional_cost_prompt.is_none()
                    && p.ability.targets.is_empty()
                    && !p.deferred_target_selection
            );
            None
        } else if origin == Origin::Bargain {
            Some(super::bargain::admitted(&r, id))
        } else if let Some(price) = offspring_price {
            super::offspring::presented(&r, id, price);
            Some(queue_key(&r, id, origin, 0))
        } else if matches!(origin, Origin::Squad | Origin::Replicate) {
            Some(super::repeatable::admitted(&r, id, origin, 0))
        } else {
            Some(queued(&r, id, origin, 0))
        };
        answer(&mut r, i);
        if i == 0 && matches!(origin, Origin::Squad | Origin::Replicate) {
            assert_eq!(Some(super::repeatable::admitted(&r, id, origin, 1)), key);
            answer(&mut r, 1);
        }
        payment(&mut r, &[fodder]);
        if origin == Origin::Replicate {
            target_if_needed(&mut r, fodder);
        }
        let spent = (base + if i == 0 { extra } else { 0 }) as u32;
        let ability = finished(&r, id, &[], spent);
        assert_eq!(
            r.state().players[0].mana_pool.total(),
            budget.len() - spent as usize,
            "{name}"
        );
        if origin == Origin::Replicate {
            assert_eq!(ability.unwrap().targets, [TargetRef::Object(fodder)]);
        }
        if let Some(key) = key {
            assert_eq!(key.origin_ordinal, 0);
        }
        let mut expected = Payment::new(origin, 1);
        if matches!(origin, Origin::Printed | Origin::Bargain) {
            expected.objects_paid = 1;
        }
        assert_eq!(
            r.state().objects[&id].additional_cost_payments,
            &[expected][..1 - i],
            "{name}"
        );
        if matches!(origin, Origin::Printed | Origin::Bargain) || extra < 0 {
            assert_eq!(zone(&r, fodder) == Zone::Graveyard, i == 0);
        }
    }
}

#[test]
fn offspring_queue() {
    queued_and_printed(
        "Agate Instigator",
        "CCRR",
        Origin::Offspring,
        2,
        2,
        Some("{1}{R}"),
    );
}

#[test]
fn squad_queue() {
    queued_and_printed("Arco-Flagellant", "CCCCCCB", Origin::Squad, 3, 2, None);
}

#[test]
fn replicate_queue() {
    queued_and_printed("Shattering Spree", "RRR", Origin::Replicate, 1, 1, None);
}

#[test]
fn bargain_queue() {
    queued_and_printed("Beseech the Mirror", "CBBB", Origin::Bargain, 4, 0, None);
}

#[test]
fn linked_queue() {
    queued_and_printed("Plumb the Forbidden", "CB", Origin::Printed, 2, 0, None);
}

#[test]
fn printed_optional() {
    queued_and_printed("Undergrowth", "CCRG", Origin::Other, 1, 3, None);
}

#[test]
fn offering_optional() {
    queued_and_printed("Patron of the Akki", "CCCCRR", Origin::Other, 6, -1, None);
}

enum BurstTargets {
    Selected,
    AtOffer(Vec<TargetRef>),
}

fn burst_kicker_offer(r: &mut GameRunner, id: ObjectId) -> BurstTargets {
    let route = match r.state().waiting_for {
        WaitingFor::TargetSelection { .. } => {
            select(r, vec![TargetRef::Player(P1)]);
            BurstTargets::Selected
        }
        WaitingFor::OptionalCostChoice { .. } => {
            BurstTargets::AtOffer(offer(r, id).1.ability.targets.clone())
        }
        _ => panic!("expected target or kicker, got {}", r.waiting_for_kind()),
    };
    typed(r, id, "{4}", single());
    route
}

fn finished_burst(
    r: &GameRunner,
    id: ObjectId,
    kick: usize,
    route: BurstTargets,
) -> &ResolvedAbility {
    let a = finished(
        r,
        id,
        if kick == 0 { &[First] } else { &[] },
        if kick == 0 { 5 } else { 1 },
    )
    .unwrap();
    match route {
        BurstTargets::Selected => assert_eq!(a.targets, [TargetRef::Player(P1)]),
        BurstTargets::AtOffer(announced) => assert_eq!(a.targets, announced),
    }
    a
}

#[test]
fn casualty_kicker() {
    for (casualty, kick) in [(1, 0), (1, 1), (0, 1), (0, 0)] {
        let (mut s, id) = board("Burst Lightning", "RRRRR");
        let anhelo = card(&mut s, P0, "Anhelo, the Painter", Zone::Battlefield);
        let bears = card(&mut s, P0, BEARS, Zone::Battlefield);
        let mut r = start(s, id);
        let key = queued(&r, id, Origin::Casualty, 0);
        assert_eq!(key.origin_ordinal, 0);
        assert_eq!(key.grant_source, Some(anhelo));
        let check = |count, records: &[engine::types::ability::AdditionalCostInstancePayment]| {
            assert_eq!(count, u32::from(casualty == 0));
            assert_eq!(records.len(), count as usize);
            for record in records {
                assert_eq!(
                    (
                        record.origin,
                        record.origin_ordinal,
                        record.grant_source,
                        record.count
                    ),
                    (Origin::Casualty, 0, Some(anhelo), 1)
                );
            }
        };
        answer(&mut r, casualty);
        if casualty == 0 {
            pay_cards(&mut r, &[bears]);
        }
        let route = burst_kicker_offer(&mut r, id);
        if casualty == 1 {
            assert!(matches!(route, BurstTargets::Selected));
        }
        let p = offer(&r, id).1;
        check(
            p.ability.context.additional_cost_payment_count,
            &p.ability.context.additional_cost_payments,
        );

        assert_eq!(p.ability.context.additional_cost_paid, casualty == 0);
        answer(&mut r, kick);
        let a = finished_burst(&r, id, kick, route);
        assert_eq!(a.context.additional_cost_paid, casualty == 0 || kick == 0);
        assert_eq!(
            a.context.additional_cost_payments.len(),
            usize::from(casualty == 0)
        );
        assert!(r.state().objects[&id]
            .cast_spell_keywords
            .contains(&engine::types::keywords::Keyword::Casualty(2)));
        assert_eq!(zone(&r, bears) == Zone::Graveyard, casualty == 0);
        if casualty == 0 {
            assert_eq!(a.context.additional_cost_payments[0].objects_paid, 1);
            // Inspect the original before the separate copy trigger resolves.
            check(
                a.context.additional_cost_payment_count,
                &a.context.additional_cost_payments,
            );
            let obj = &r.state().objects[&id];
            check(
                obj.additional_cost_payment_count,
                &obj.additional_cost_payments,
            );
            assert_eq!(r.state().stack.len(), 2);
            assert_eq!(r.state().stack[0].source_id, id);
            assert!(matches!(
                r.state().stack[1].kind,
                StackEntryKind::TriggeredAbility { .. }
            ));
            continue;
        }
        r.resolve_top();
        assert!(r.state().stack.is_empty());
        assert_eq!(r.state().players[1].life, if kick == 0 { 16 } else { 18 });
    }
}
pub(super) fn keep_targets(r: &mut GameRunner) {
    if matches!(r.state().waiting_for, WaitingFor::CopyRetarget { .. }) {
        legacy(r);
        r.act(GameAction::KeepAllCopyTargets).unwrap();
    }
}
#[test]
fn copy_kicked() {
    for i in [0, 1] {
        let (mut s, id) = board("Burst Lightning", "CCCCRUU");
        let twin = card(&mut s, P0, "Twincast", Zone::Hand);
        let mut r = start(s, id);
        select(&mut r, vec![TargetRef::Player(P1)]);
        expected_offer(&r, id, "{4}", single(), Some([4, 2]));
        answer(&mut r, i);
        let paid: &[_] = if i == 0 { &[First] } else { &[] };
        finished(&r, id, paid, if i == 0 { 5 } else { 1 });
        cast(&mut r, twin);
        target_if_needed(&mut r, id);
        r.resolve_top();
        keep_targets(&mut r);
        let copy = r.state().stack.last().unwrap();
        assert_ne!(copy.id, id);
        let StackEntryKind::Spell {
            ability: Some(a), ..
        } = &copy.kind
        else {
            panic!("missing copy")
        };
        assert_eq!(a.context.kickers_paid, paid);
        assert_eq!(a.targets, [TargetRef::Player(P1)]);
        assert!(a.cast_occurrence.is_none());
        assert_eq!(r.state().objects[&copy.source_id].kickers_paid, paid);
        legacy(&r);
        for n in [1, 2] {
            r.resolve_top();
            assert_eq!(
                r.state().players[1].life,
                20 - n * if i == 0 { 4 } else { 2 }
            );
        }
    }
}
pub(super) fn teamwork_offer() -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let (mut s, id) = board("Too Evil to Stay Dead", "CCB");
    let tapper = card(&mut s, P0, "Serra Angel", Zone::Battlefield);
    let high = card(&mut s, P0, "Serra Angel", Zone::Graveyard);
    let low = card(&mut s, P0, BEARS, Zone::Graveyard);
    // Keep two legal choices on decline so the engine cannot auto-select.
    card(&mut s, P0, LION, Zone::Graveyard);
    let r = start(s, id);
    assert!(offer(&r, id).1.ability.targets.is_empty());
    super::teamwork::admitted(&r, id, Some(4));
    (r, id, tapper, high, low)
}
#[test]
fn teamwork_targets() {
    for i in [0, 1] {
        let (mut r, id, tapper, high, low) = teamwork_offer();
        answer(&mut r, i);
        assert_eq!(
            matches!(r.state().waiting_for, WaitingFor::PayCost { .. }),
            i == 0
        );
        if i == 0 {
            pay_cards(&mut r, &[tapper]);
        }
        if i == 1 {
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::TargetSelection { .. }
            ));
            r.act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(high)],
            })
            .unwrap_err();
        }
        let target = if i == 0 { high } else { low };
        select(&mut r, vec![TargetRef::Object(target)]);
        assert_eq!(
            finished(&r, id, &[], 3).unwrap().targets,
            [TargetRef::Object(target)]
        );
        assert_eq!(r.state().objects[&tapper].tapped, i == 0);
        r.resolve_top();
        assert_eq!(zone(&r, target), Zone::Battlefield);
    }
}
#[test]
fn teamwork_modes() {
    let mut r = super::teamwork::historical_atlantis();
    let WaitingFor::OptionalCostChoice { pending_cast, .. } = &r.state().waiting_for else {
        panic!("expected historical post-mode offer")
    };
    let id = pending_cast.object_id;
    assert_eq!(pending_cast.ability.context.chosen_modes, [0]);
    assert_eq!(pending_cast.ability.targets, [TargetRef::Player(P0)]);
    queued(&r, id, Origin::Teamwork, 0);
    answer(&mut r, 1);
    finished(&r, id, &[], 7);
}
pub(super) fn conspire_offer() -> (GameRunner, ObjectId, [ObjectId; 2]) {
    let (mut s, id) = board("Aethertow", "");
    for n in ["Wastes", "Wastes", "Wastes", "Plains"] {
        card(&mut s, P0, n, Zone::Battlefield);
    }
    let bears = card(&mut s, P1, BEARS, Zone::Battlefield);
    let lions = [0, 1].map(|_| card(&mut s, P0, LION, Zone::Battlefield));
    let mut r = build(s);
    bind_interaction_authority(r.state_mut(), InteractionSessionId("combat".into())).unwrap();
    r.state_mut().active_player = P1;
    r.state_mut().priority_player = P1;
    r.state_mut()
        .set_waiting_for(WaitingFor::Priority { player: P1 });
    r.advance_to_phase(Phase::DeclareAttackers);
    r.declare_attackers(&[(bears, AttackTarget::Player(P0))])
        .unwrap();
    r.act(GameAction::PassPriority).unwrap();
    cast(&mut r, id);
    assert_eq!(offer(&r, id).1.ability.targets, [TargetRef::Object(bears)]);
    super::teamwork::admitted(&r, id, None);
    (r, id, lions)
}
#[test]
fn conspire_queue() {
    for i in [0, 1] {
        let (mut r, id, lions) = conspire_offer();
        let attacker = offer(&r, id).1.ability.targets.clone();
        answer(&mut r, i);
        assert_eq!(
            matches!(r.state().waiting_for, WaitingFor::PayCost { .. }),
            i == 0
        );
        if i == 0 {
            pay_cards(&mut r, &lions);
        }
        assert_eq!(finished(&r, id, &[], 4).unwrap().targets, attacker);
        for lion in lions {
            assert_eq!(r.state().objects[&lion].tapped, i == 0);
        }
    }
}

fn variable_offers(name: &str, budget: &str, cost: &str, i: usize) {
    let (mut s, id) = board(name, budget);
    card(&mut s, P1, "Memnite", Zone::Battlefield);
    let mut r = start(s, id);
    assert_eq!(
        offer(&r, id).0,
        &AdditionalCost::Kicker {
            costs: vec![AbilityCost::Mana { cost: price(cost) }],
            repeatability: Repeat::Once
        }
    );
    legacy(&r);
    answer(&mut r, i);
    if i == 0 {
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ChooseXValue { .. }
        ));
        r.act(GameAction::ChooseX { value: 1 }).unwrap();
    }
    finished(
        &r,
        id,
        if i == 0 { &[First] } else { &[] },
        match name {
            "Kangee, Aerie Keeper" => 4,
            "Verdeloth the Ancient" => 6,
            _ if i == 0 => 3,
            _ => 2,
        },
    );
}

#[test]
fn variable_kicker() {
    variable_offers("Thieving Skydiver", "CCU", "{X}", 0);
    variable_offers("Thieving Skydiver", "CCU", "{X}", 1);
}

#[test]
fn other_x_offers() {
    variable_offers("Kangee, Aerie Keeper", "CCCCCWU", "{X}{2}", 1);
    variable_offers("Verdeloth the Ancient", "CCCCCGG", "{X}", 1);
    variable_offers("Emblazoned Golem", "CCR", "{X}", 1);
}

#[test]
fn nonmana_offers() {
    for (name, budget, kind, piece, from, to) in [
        (
            "Phyrexian Scuta",
            "CCCB",
            "PayLife",
            BEARS,
            Zone::Battlefield,
            Zone::Battlefield,
        ),
        (
            "Primal Growth",
            "CCG",
            "Sacrifice",
            BEARS,
            Zone::Battlefield,
            Zone::Graveyard,
        ),
        (
            "Arctic Merfolk",
            "CU",
            "ReturnToHand",
            LION,
            Zone::Battlefield,
            Zone::Hand,
        ),
        (
            "Blood Tribute",
            "CCCCBB",
            "TapCreatures",
            "Bloodghast",
            Zone::Battlefield,
            Zone::Battlefield,
        ),
        (
            "Dralnu's Pet",
            "CCCUUB",
            "Composite",
            BEARS,
            Zone::Hand,
            Zone::Graveyard,
        ),
    ] {
        for i in [0, 1] {
            let (mut s, id) = board(name, budget);
            let item = card(&mut s, P0, piece, from);
            let picks = [item];
            let mut r = start(s, id);
            if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
                select(&mut r, vec![TargetRef::Player(P1)]);
            }
            let AdditionalCost::Kicker { costs, .. } = offer(&r, id).0 else {
                panic!("{name}")
            };
            assert_eq!(
                serde_json::to_value(costs).unwrap()[0]["type"],
                kind,
                "{name}"
            );
            legacy(&r);
            answer(&mut r, i);
            payment(&mut r, &picks);
            finished(
                &r,
                id,
                if i == 0 { &[First] } else { &[] },
                if kind == "Composite" && i == 1 {
                    3
                } else {
                    budget.len() as u32
                },
            );
            for pick in picks {
                assert_eq!(zone(&r, pick), if i == 0 { to } else { from });
            }
            assert_eq!(
                r.state().players[0].life,
                if kind == "PayLife" && i == 0 { 17 } else { 20 }
            );
            assert_eq!(
                r.state().objects[&item].tapped,
                kind == "TapCreatures" && i == 0
            );
        }
    }
}
pub(super) fn mandatory_offer() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let (mut s, id) = board("Bone Shards", "B");
    let bears = card(&mut s, P0, BEARS, Zone::Battlefield);
    let shock = card(&mut s, P0, "Shock", Zone::Hand);
    let lion = card(&mut s, P1, LION, Zone::Battlefield);
    let mut r = start(s, id);
    select(&mut r, vec![TargetRef::Object(lion)]);
    let AdditionalCost::Choice(costs) = offer(&r, id).0 else {
        panic!()
    };
    assert_eq!(costs.len(), 2);
    assert_eq!(offer(&r, id).1.ability.targets, [TargetRef::Object(lion)]);
    legacy(&r);
    (r, id, bears, shock)
}
#[test]
fn mandatory_branches() {
    for i in [0, 1] {
        let (mut r, id, bears, shock) = mandatory_offer();
        answer(&mut r, i);
        payment(&mut r, &[[bears, shock][i]]);
        finished(&r, id, &[], 1);
        assert_eq!(zone(&r, bears) == Zone::Graveyard, i == 0);
        assert_eq!(zone(&r, shock) == Zone::Graveyard, i == 1);
    }
}
fn parked_costs(name: &str, budget: &str, from: Zone, spent: [u32; 2]) {
    for i in [0, 1] {
        let (mut s, id) = board(name, budget);
        let bears = card(&mut s, P0, BEARS, from);
        card(&mut s, P0, "Defiler of Flesh", Zone::Battlefield);
        let mut r = start(s, id);
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::DefilerPayment { .. }
        ));
        legacy(&r);
        answer(&mut r, 0);
        let (cost, _) = offer(&r, id);
        assert_eq!(
            matches!(cost, AdditionalCost::Choice(_)),
            from == Zone::Battlefield
        );
        legacy(&r);
        answer(&mut r, i);
        payment(&mut r, &[bears]);
        if matches!(
            r.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ) {
            r.act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(
                    r.state()
                        .objects
                        .values()
                        .find(|o| o.name == "Defiler of Flesh")
                        .unwrap()
                        .id,
                )),
            })
            .unwrap();
        }
        finished(&r, id, &[], spent[i]);
        assert_eq!(r.state().players[0].life, 18);
        assert_eq!(
            zone(&r, bears),
            if i == 1 {
                from
            } else if from == Zone::Battlefield {
                Zone::Graveyard
            } else {
                Zone::Exile
            }
        );
    }
}

#[test]
fn parked_choice() {
    parked_costs("Morkrut Behemoth", "CCCCCBB", Zone::Battlefield, [4, 6]);
}

#[test]
fn parked_optional() {
    parked_costs("Gorex, the Tombshell", "CCCCCCBB", Zone::Graveyard, [5, 7]);
}

pub(super) fn required_price_offer() -> (GameRunner, ObjectId, ObjectId) {
    let (mut s, id) = board("Asmoranomardicadaistinaculdacar", "RRCCU");
    let grant = card(&mut s, P0, "As Foretold", Zone::Hand);
    let loot = card(&mut s, P0, "Faithless Looting", Zone::Hand);
    let discard = ["Island", "Mountain"].map(|n| card(&mut s, P0, n, Zone::Hand));
    for _ in 0..2 {
        card(&mut s, P0, "Forest", Zone::Library);
    }
    let mut r = start(s, loot);
    r.resolve_top();
    r.act(GameAction::SelectCards {
        cards: discard.to_vec(),
    })
    .unwrap();
    cast(&mut r, grant);
    r.resolve_top();
    cast(&mut r, id);
    (r, id, grant)
}

#[test]
fn required_prices() {
    for i in [0, 1] {
        let (mut r, id, grant) = required_price_offer();
        assert_eq!(
            offer(&r, id).0,
            &AdditionalCost::Choice(vec![
                AbilityCost::Mana {
                    cost: price("{B/R}")
                },
                AbilityCost::Mana {
                    cost: ManaCost::zero()
                }
            ])
        );
        legacy(&r);
        answer(&mut r, i);
        finished(&r, id, &[], 1 - i as u32);
        assert_eq!(
            r.state().alt_cost_grant_permissions_used.contains(&grant),
            i == 1
        );
    }
}
fn citadel_and_buyback(name: &str, top: bool) {
    for i in [0, 1] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let id = card(
            &mut s,
            P0,
            name,
            if top { Zone::Library } else { Zone::Hand },
        );
        let bears = card(&mut s, P0, BEARS, Zone::Battlefield);
        if top {
            card(&mut s, P0, "Bolas's Citadel", Zone::Battlefield);
        }
        pool(&mut s, P0, if top { "CCR" } else { "CCCCUU" });
        let mut r = start(s, id);
        target_if_needed(&mut r, bears);
        if name == KAVU {
            typed(&r, id, "{2}{R}", single());
        } else {
            buyback::presented(&r, id, "{3}");
            assert!(matches!(offer(&r, id).0, AdditionalCost::Optional { .. }));
        }
        answer(&mut r, i);
        finished(
            &r,
            id,
            if name == KAVU && i == 0 {
                &[First]
            } else {
                &[]
            },
            if top { 0 } else { 3 } + if i == 0 { 3 } else { 0 },
        );
        assert_eq!(
            r.state().players[0].life,
            if !top {
                20
            } else if name == KAVU {
                18
            } else {
                17
            }
        );
        if name == "Capsize" {
            r.resolve_top();
            assert_eq!(zone(&r, bears), Zone::Hand);
            assert_eq!(
                zone(&r, id),
                if i == 0 { Zone::Hand } else { Zone::Graveyard }
            );
        }
    }
}

#[test]
fn citadel_kick() {
    citadel_and_buyback(KAVU, true);
}

#[test]
fn buyback_paths() {
    citadel_and_buyback("Capsize", true);
    citadel_and_buyback("Capsize", false);
}

#[test]
fn entwine_modes() {
    for (indices, spent) in [(vec![0], 7), (vec![0, 1], 9)] {
        let (mut s, id) = board("Tooth and Nail", "CCCCCCCGG");
        card(&mut s, P0, BEARS, Zone::Library);
        card(&mut s, P0, LION, Zone::Hand);
        let mut r = start(s, id);
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ModeChoice { .. }
        ));
        legacy(&r);
        r.act(GameAction::SelectModes { indices }).unwrap();
        finished(&r, id, &[], spent);
    }
}
#[test]
fn resolution_branches() {
    use engine::types::actions::ResolutionOptionalPaymentChoice::{Decline, Pay};
    for (choice, hand) in [
        (Pay { index: 0 }, true),
        (Pay { index: 1 }, true),
        (Decline, true),
        (Pay { index: 0 }, false),
    ] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        pool(&mut s, P0, "CCCB");
        let id = card(&mut s, P0, "Crypt Lurker", Zone::Hand);
        let bears = card(&mut s, P0, BEARS, Zone::Battlefield);
        let lion = hand.then(|| card(&mut s, P0, LION, Zone::Hand));
        let shock = card(&mut s, P0, "Shock", Zone::Library);
        let mut r = start(s, id);
        r.resolve_top();
        r.resolve_top();
        let WaitingFor::ResolutionOptionalPaymentChoice { costs, .. } = &r.state().waiting_for
        else {
            panic!("{}", r.waiting_for_kind())
        };
        assert_eq!(
            costs.iter().map(|c| c.index).collect::<Vec<_>>(),
            if hand { vec![0, 1] } else { vec![0] }
        );
        legacy(&r);
        r.act(GameAction::ChooseResolutionOptionalPaymentBranch { choice })
            .unwrap();
        payment(
            &mut r,
            &[if choice == (Pay { index: 0 }) {
                bears
            } else {
                lion.unwrap_or(bears)
            }],
        );
        assert_eq!(
            zone(&r, bears) == Zone::Graveyard,
            choice == (Pay { index: 0 })
        );
        if let Some(lion) = lion {
            assert_eq!(
                zone(&r, lion) == Zone::Graveyard,
                choice == (Pay { index: 1 })
            );
        }
        resolved(&r);
        assert_eq!(zone(&r, shock) == Zone::Hand, choice != Decline);
    }
}

fn cascade_offer() -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let result = cascade_hit(KAVU, "CCCCRRG");
    typed(&result.0, result.3, "{2}{R}", single());
    result
}
pub(super) fn cascade_hit(
    name: &str,
    budget: &str,
) -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    pool(&mut s, P0, budget);
    let elf = card(&mut s, P0, "Bloodbraid Elf", Zone::Hand);
    let miss = card(&mut s, P0, "Mountain", Zone::Library);
    let hit = card(&mut s, P0, name, Zone::Library);
    let bottom = card(&mut s, P0, "Forest", Zone::Library);
    let (r, parent) = cast_cascade_hit(s, elf, miss, hit);
    let grant = offer(&r, hit).1.casting_permission_index.unwrap();
    assert!(r.state().objects[&hit]
        .casting_permissions
        .get(grant.0)
        .is_some());
    assert_eq!(r.state().resolving_stack_entry.as_ref().unwrap().id, parent);
    (r, elf, miss, hit, bottom)
}

fn cast_cascade_hit(
    s: GameScenario,
    elf: ObjectId,
    miss: ObjectId,
    hit: ObjectId,
) -> (GameRunner, ObjectId) {
    use engine::types::{actions::CastChoice, game_state::CastOfferKind};
    let mut r = start(s, elf);
    assert_eq!(r.state().library_of(P0).front(), Some(&miss));
    let parent = r.state().stack.last().unwrap().id;
    r.resolve_top();
    assert!(
        matches!(r.state().waiting_for,WaitingFor::CastOffer{kind:CastOfferKind::Cascade{hit_card,..},..} if hit_card==hit)
    );
    r.act(GameAction::CascadeChoice {
        choice: CastChoice::Cast,
    })
    .unwrap();

    (r, parent)
}

#[test]
fn cascade_skips_unpayable_replicate() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    pool(&mut s, P0, "CCRG");
    card(&mut s, P0, "Djinn Illuminatus", Zone::Battlefield);
    let elf = card(&mut s, P0, "Bloodbraid Elf", Zone::Hand);
    let miss = card(&mut s, P0, "Mountain", Zone::Library);
    let hit = card(&mut s, P0, "Crashing Footfalls", Zone::Library);
    let (r, _) = cast_cascade_hit(s, elf, miss, hit);
    finished(&r, hit, &[], 0);
    assert!(r.state().resolving_stack_entry.is_none());
    assert!(r.state().objects[&hit].casting_permissions.is_empty());
    assert_eq!(
        r.state().stack.iter().map(|e| e.id).collect::<Vec<_>>(),
        [elf, hit]
    );
}

#[test]
fn cascade_decline_abort() {
    for cancel in [false, true] {
        let (mut r, elf, miss, hit, bottom) = cascade_offer();
        if cancel {
            r.act(GameAction::CancelCast).unwrap();
        } else {
            answer(&mut r, 1);
            finished(&r, hit, &[], 0);
        }
        assert_eq!(zone(&r, elf), Zone::Stack);
        assert_eq!(zone(&r, miss), Zone::Library);
        let library = r.state().library_of(P0);
        assert_eq!(library.front(), Some(&bottom));
        assert_eq!(library.len(), if cancel { 3 } else { 2 });
        assert!(library.contains(&miss));
        assert_eq!(library.contains(&hit), cancel);
        assert_eq!(
            zone(&r, hit),
            if cancel { Zone::Library } else { Zone::Stack }
        );
        assert!(r.state().objects[&hit].casting_permissions.is_empty());
        assert!(r.state().resolving_stack_entry.is_none());
        assert_eq!(r.state().stack.len(), if cancel { 1 } else { 2 });
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        legacy(&r);
    }
}
#[test]
fn permission_identity() {
    for name in [KAVU, "Burst Lightning"] {
        let (mut r, id) = hidden_offer(name);
        let grants = r.state().objects[&id].casting_permissions.clone();
        typed(
            &r,
            id,
            if name == KAVU { "{2}{R}" } else { "{4}" },
            single(),
        );
        redactions(&r, id);
        r.act(GameAction::CancelCast).unwrap();
        assert_eq!(zone(&r, id), Zone::Exile);
        assert!(r.state().objects[&id].face_down);
        assert_eq!(r.state().objects[&id].casting_permissions, grants);
    }
}
pub(super) fn hidden_offer(name: &str) -> (GameRunner, ObjectId) {
    let (mut s, gonti) = board(
        "Gonti, Lord of Luxury",
        if name == "Crossover Collaboration" {
            "CCBBCCR"
        } else if name == "Ghastly Discovery" {
            "CCBBCCU"
        } else if name == "Join the Maestros" {
            "CCBBCCCCB"
        } else if name == "Beseech the Mirror" {
            "CCBBCBBB"
        } else if name == "Agate Instigator" {
            "CCBBCCRR"
        } else if name == buyback::DRAW {
            "CCBBCCCCCU"
        } else {
            "CCBBCCCRR"
        },
    );
    let id = card(&mut s, P1, name, Zone::Library);
    for _ in 0..2 {
        card(&mut s, P1, "Forest", Zone::Library);
    }
    if name == "Fireblast" {
        for _ in 0..2 {
            card(&mut s, P0, "Mountain", Zone::Battlefield);
        }
    }
    if name == "Ghastly Discovery" {
        card(
            &mut s,
            P0,
            "Merfolk of the Pearl Trident",
            Zone::Battlefield,
        );
        card(&mut s, P0, "Storm Crow", Zone::Battlefield);
    } else if matches!(name, "Join the Maestros" | "Crossover Collaboration") {
        card(&mut s, P0, BEARS, Zone::Battlefield);
    } else if name == "Beseech the Mirror" {
        card(&mut s, P0, "Memnite", Zone::Battlefield);
    }
    let mut r = start(s, gonti);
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
    let grants = r.state().objects[&id].casting_permissions.clone();
    cast(&mut r, id);
    if !matches!(name, "Crossover Collaboration" | "Ghastly Discovery")
        && name != KAVU
        && name != buyback::DRAW
        && name != "Agate Instigator"
        && name != "Beseech the Mirror"
        && name != "Join the Maestros"
    {
        select(&mut r, vec![TargetRef::Player(P1)]);
    }
    let p = offer(&r, id).1;
    let index = p.casting_permission_index.unwrap();
    assert!(grants.get(index.0).is_some());
    (r, id)
}
fn redactions(r: &GameRunner, id: ObjectId) {
    use engine::types::ability::CopyEffectInstanceRef;
    let mut expected = choice(r, P0);
    expected["source"] = Value::Null;
    for label in expected["outcomes"].as_array_mut().unwrap() {
        label["label"]
            .as_object_mut()
            .unwrap()
            .remove("damage_instruction");
    }
    for change in 0..15 {
        let mut filtered = filter_state_for_viewer(r.state(), P0);
        let o = filtered.objects.get_mut(&id).unwrap();
        match change {
            0 => o.incarnation += 1,
            1 => o.face_down = true,
            2 => o.display_visible_to_viewer = false,
            3 => o.name = "Hidden".into(),
            4 => o.printed_ref = None,
            5 => o.is_copy = true,
            6 => o.base_printed_ref = None,
            7 => {
                filtered.objects.remove(&id);
            }
            8 => o.card_id.0 ^= 1,
            9 => {
                o.layer1_copy_effect = Some(CopyEffectInstanceRef {
                    continuous_effect_id: 1,
                    modification_index: 0,
                })
            }
            10 => o.id = ObjectId(0),
            11 => o.zone = Zone::Library,
            12 => o.is_token = true,
            _ => {
                let WaitingFor::OptionalCostChoice { pending_cast, .. } = &mut filtered.waiting_for
                else {
                    unreachable!()
                };
                if change == 13 {
                    pending_cast.object_id = ObjectId(0);
                } else {
                    pending_cast.card_id.0 ^= 1;
                }
            }
        }
        let frame = serde_json::to_value(ClientGameStateRef::wrap_filtered(
            r.state(),
            &filtered,
            Some(P0),
        ))
        .unwrap();
        let v = &frame["derived"]["choice_presentation"];
        assert_eq!(v["question"]["type"], "PayKicker");
        assert_eq!(v, &expected, "redaction {change}");
        assert!(!v.to_string().contains(&r.state().objects[&id].name));
        assert!(v["source"].is_null());
    }
}
/// Reach a real three-seat decision with or without turn control.
pub(super) fn kicker_with_controller(
    spell: &str,
    delegated: bool,
) -> (GameRunner, ObjectId, PlayerId) {
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    let id = card(&mut s, P0, spell, Zone::Hand);
    for p in [P0, P1, PlayerId(2)] {
        for _ in 0..3 {
            card(&mut s, p, "Forest", Zone::Library);
        }
    }
    if spell == "Rob the Archives" {
        card(&mut s, P0, "Memnite", Zone::Battlefield);
    }
    let torch_target = (spell == "Torch the Tower").then(|| {
        card(&mut s, P0, "Memnite", Zone::Battlefield);
        card(&mut s, PlayerId(2), BEARS, Zone::Battlefield);
        card(&mut s, PlayerId(2), BEARS, Zone::Battlefield)
    });
    let slaver = card(&mut s, P1, "Mindslaver", Zone::Battlefield);
    let (lands, land) = if spell == "Crossover Collaboration" {
        card(&mut s, P0, BEARS, Zone::Battlefield);
        (3, "Mountain")
    } else if spell == "Ghastly Discovery" {
        card(
            &mut s,
            P0,
            "Merfolk of the Pearl Trident",
            Zone::Battlefield,
        );
        card(&mut s, P0, "Storm Crow", Zone::Battlefield);
        (3, "Island")
    } else if spell == buyback::DRAW {
        (6, "Island")
    } else {
        (5, "Mountain")
    };
    for _ in 0..lands {
        card(&mut s, P0, land, Zone::Battlefield);
    }
    // Give the decision controller an independent mana source to detect a wrong payer.
    card(&mut s, P1, land, Zone::Battlefield);
    pool(&mut s, P1, "CCCC");
    let mut r = build(s);
    bind_interaction_authority(r.state_mut(), InteractionSessionId("wire".into())).unwrap();
    if delegated {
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
    }
    let seat = if delegated { P1 } else { P0 };
    let cid = r.state().objects[&id].card_id;
    apply(
        r.state_mut(),
        seat,
        GameAction::CastSpell {
            object_id: id,
            card_id: cid,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .unwrap();
    if spell == "Burst Lightning" {
        apply(
            r.state_mut(),
            seat,
            GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P1)],
            },
        )
        .unwrap();
    }
    if let Some(target) = torch_target {
        apply(
            r.state_mut(),
            seat,
            GameAction::SelectTargets {
                targets: vec![TargetRef::Object(target)],
            },
        )
        .unwrap();
    }
    (r, id, seat)
}

#[test]
fn delegated_offer() {
    for delegated in [false, true] {
        let (mut r, id, seat) = kicker_with_controller(KAVU, delegated);
        offer(&r, id);
        assert_eq!(authorized_submitters(r.state()), [seat]);
        assert_eq!(choice(&r, seat)["question"]["type"], "PayKicker");
        if !delegated {
            assert_eq!(choice(&r, seat)["source"]["object_id"], id.0);
            redactions(&r, id);
        }
        let action = GameAction::DecideOptionalCost { index: 0 };
        assert!(apply(
            r.state_mut(),
            if delegated { P0 } else { P1 },
            action.clone()
        )
        .is_err());
        apply(r.state_mut(), seat, action).unwrap();
        finished(&r, id, &[First], 5);
    }
}
#[test]
fn binary_domain() {
    for (name, budget) in [(KAVU, "CCCRR"), (ANGEL, "CCWWBR"), (CHALICE, "CCCC")] {
        for i in [0, 1] {
            let (s, id) = board(name, budget);
            let mut r = start(s, id);
            if name != KAVU {
                answer(&mut r, 0);
            }
            let before = choice(&r, P0);
            for actions in [
                engine::ai_support::legal_actions(r.state()),
                engine::ai_support::candidate_actions(r.state())
                    .into_iter()
                    .map(|c| c.action)
                    .collect(),
            ] {
                let indices = actions
                    .into_iter()
                    .filter_map(|a| {
                        if let GameAction::DecideOptionalCost { index } = a {
                            Some(index)
                        } else {
                            None
                        }
                    })
                    .collect::<Vec<_>>();
                assert_eq!(indices, [0, 1]);
            }
            for index in [2, usize::MAX] {
                assert!(matches!(
                    r.act(GameAction::DecideOptionalCost { index }),
                    Err(engine::game::engine::EngineError::InvalidAction(_))
                ));
                assert_eq!(choice(&r, P0), before);
            }
            answer(&mut r, i);
            let mut paid = if name == KAVU { vec![] } else { vec![First] };
            if i == 0 {
                paid.push(if name == ANGEL { Second } else { First });
            }
            let spent = match name {
                KAVU => {
                    if i == 0 {
                        5
                    } else {
                        2
                    }
                }
                ANGEL => 4 + paid.len() as u32,
                _ => 2 * paid.len() as u32,
            };
            finished(&r, id, &paid, spent);
        }
    }
}
#[test]
fn independent_noncurrent_cost() {
    let (s, id) = board(ANGEL, "CCWWBR");
    let original = start(s, id);
    typed(&original, id, "{B}", independent(First, None));
    for invalid in [
        AbilityCost::Mana { cost: price("{X}") },
        AbilityCost::Mana {
            cost: ManaCost::NoCost,
        },
        AbilityCost::Composite {
            costs: vec![AbilityCost::Mana { cost: price("{R}") }],
        },
    ] {
        let mut r = restore(checkpoint(original.state()));
        let WaitingFor::OptionalCostChoice { pending_cast, .. } = &mut r.state_mut().waiting_for
        else {
            unreachable!()
        };
        let Some(AdditionalCost::Kicker { costs, .. }) = &mut pending_cast.additional_cost_flow
        else {
            unreachable!()
        };
        costs[1] = invalid;
        legacy(&r);
    }
}

#[test]
fn kicker_ownership() {
    let (s, id) = board(KAVU, "CCCRR");
    let original = start(s, id);
    typed(&original, id, "{2}{R}", single());
    for change in 0..13 {
        let mut state = original.state().clone();
        let WaitingFor::OptionalCostChoice {
            pending_cast: p,
            origin,
            gift_kind,
            ..
        } = &mut state.waiting_for
        else {
            unreachable!()
        };
        let entry = state.stack.iter_mut().find(|e| e.id == id).unwrap();
        let StackEntryKind::Spell { card_id, .. } = &mut entry.kind else {
            unreachable!()
        };
        let spell = state.objects.get_mut(&id).unwrap();
        match change {
            0 => *origin = Origin::Casualty,
            1 => *gift_kind = Some(engine::types::keywords::GiftKind::Card),
            2 => entry.id = ObjectId(0),
            3 => card_id.0 ^= 1,
            4 => entry.controller = P1,
            5 => entry.source_id = ObjectId(0),
            6 => p.activation_ability_index = Some(0),
            7 => p.origin_zone = Zone::Library,
            8 => {
                spell.id = ObjectId(0);
                entry.source_id = spell.id;
                p.ability.source_id = spell.id;
            }
            9 => spell.card_id.0 ^= 1,
            10 => p.ability.controller = P1,
            11 => p.ability.source_id = ObjectId(0),
            _ => {
                p.paying_additional_cost = Some(AdditionalCostInstanceKey {
                    origin: Origin::Casualty,
                    origin_ordinal: 0,
                    grant_source: None,
                })
            }
        }
        assert!(
            wire(&state, Some(P0))["derived"]
                .get("choice_presentation")
                .is_none(),
            "admitted ownership mutation {change}"
        );
    }
}

#[test]
fn incomplete_history() {
    use engine::types::game_state::SpellAlternativeCostElection;
    for (name, budget) in [(KAVU, "CCCRR"), (ANGEL, "CCWWBR"), (CHALICE, "CCCC")] {
        let (s, id) = board(name, budget);
        let mut original = start(s, id);
        if name != KAVU {
            answer(&mut original, 0);
        }
        let save = checkpoint(original.state());
        let mut restored = restore(save.clone());
        restored.state_mut().pending_cast = None;
        if let WaitingFor::OptionalCostChoice { pending_cast, .. } =
            &mut restored.state_mut().waiting_for
        {
            pending_cast.declared_kickers_to_pay.clear();
        }
        assert_eq!(
            choice(&restored, P0)["question"],
            choice(&original, P0)["question"]
        );
        for change in 0..22 {
            let mut r = restore(save.clone());
            let WaitingFor::OptionalCostChoice {
                cost,
                times_kicked,
                pending_cast: p,
                ..
            } = &mut r.state_mut().waiting_for
            else {
                unreachable!()
            };
            let AdditionalCost::Kicker {
                costs: offered,
                repeatability: mode,
            } = cost
            else {
                unreachable!()
            };
            let Some(AdditionalCost::Kicker {
                costs,
                repeatability,
            }) = &mut p.additional_cost_flow
            else {
                unreachable!()
            };
            match change {
                0 => p.additional_cost_flow = None,
                1 => offered.clear(),
                2 => offered.push(offered[0].clone()),
                3 => costs.resize(3, costs[0].clone()),
                4 => costs[0] = AbilityCost::Mana { cost: price("{X}") },
                5 => {
                    costs[0] = AbilityCost::Mana {
                        cost: ManaCost::NoCost,
                    }
                }
                6 => offered[0] = AbilityCost::Mana { cost: price("{9}") },
                7 => {
                    *mode = if mode.is_repeatable() {
                        Repeat::Once
                    } else {
                        Repeat::Repeatable
                    }
                }
                8 => *times_kicked += 1,
                9 => {
                    p.ability.context.kickers_paid.push(Second);
                    *times_kicked += 1;
                }
                10 => p.declined_kickers.push(First),
                11 => p.alternative_cost_election = SpellAlternativeCostElection::Offered,
                12 => p.alternative_cost_election = SpellAlternativeCostElection::Legacy,
                13 => p.additional_cost_flow = Some(AdditionalCost::Choice(costs.clone())),
                14 => *cost = AdditionalCost::Choice(offered.clone()),
                15 => {
                    *repeatability = if repeatability.is_repeatable() {
                        Repeat::Once
                    } else {
                        Repeat::Repeatable
                    }
                }
                16 => {
                    p.additional_cost_prompt = Some(AdditionalCostInstanceKey {
                        origin: Origin::Casualty,
                        origin_ordinal: 0,
                        grant_source: None,
                    })
                }
                17 => p.declined_kickers = vec![Second, Second],
                18 => {
                    costs[0] = AbilityCost::Composite {
                        costs: vec![costs[0].clone()],
                    }
                }
                19 => {
                    p.ability.context.kickers_paid = vec![First, First];
                    *times_kicked = 2;
                    if name == CHALICE {
                        p.declined_kickers.push(Second);
                    }
                }
                20 => p.additional_cost_queue.push(
                    engine::types::ability::AdditionalCostInstance::new(
                        Origin::Other,
                        cost.clone(),
                    ),
                ),
                _ => {
                    p.ability.context.kickers_paid = vec![Second, Second];
                    *times_kicked = 2;
                }
            }
            assert!(
                wire(r.state(), Some(P0))["derived"]
                    .get("choice_presentation")
                    .is_none(),
                "{name} admitted mutation {change}"
            );
        }
        if name == KAVU {
            for i in [0, 1] {
                let mut r = restore(save.clone());
                let WaitingFor::OptionalCostChoice { pending_cast, .. } =
                    &mut r.state_mut().waiting_for
                else {
                    unreachable!()
                };
                pending_cast.additional_cost_flow = None;
                let mut r = restore(checkpoint(r.state()));
                legacy(&r);
                answer(&mut r, i);
                finished(
                    &r,
                    id,
                    if i == 0 { &[First] } else { &[] },
                    if i == 0 { 5 } else { 2 },
                );
            }
        }
    }
}

/// CR 702.33a + CR 701.61a: Traverse Valley's Forage kicker is paid through its exile branch; kicking exiles the three graveyard cards and declining keeps them.
#[test]
fn forage_kicker_baseline() {
    for i in [0, 1] {
        let (mut s, id) = board("Traverse Valley", "G");
        let picks = [BEARS, LION, "Shock"].map(|n| card(&mut s, P0, n, Zone::Graveyard));
        let mut r = start(s, id);
        let AdditionalCost::Kicker { costs, .. } = offer(&r, id).0 else {
            panic!("Traverse Valley")
        };
        assert_eq!(serde_json::to_value(costs).unwrap()[0]["type"], "OneOf");
        legacy(&r);
        answer(&mut r, i);
        payment(&mut r, &picks);
        finished(&r, id, if i == 0 { &[First] } else { &[] }, 1);
        for pick in picks {
            assert_eq!(
                zone(&r, pick),
                if i == 0 { Zone::Exile } else { Zone::Graveyard }
            );
        }
    }
}

/// The printed repeatable Optional is owned by Squad even after reload.
/// No unqueued witness exists in the current card export.
#[test]
fn legacy_repeat() {
    let (s, id) = board("Arco-Flagellant", "CCCCCCB");
    let r = start(s, id);
    let key = super::repeatable::admitted(&r, id, Origin::Squad, 0);
    let mut loaded = restore(checkpoint(r.state()));
    assert_eq!(
        super::repeatable::admitted(&loaded, id, Origin::Squad, 0),
        key
    );
    answer(&mut loaded, 0);
    assert_eq!(
        super::repeatable::admitted(&loaded, id, Origin::Squad, 1),
        key
    );
    answer(&mut loaded, 1);
    finished(&loaded, id, &[], 5);
}

/// Patron's attack trigger does not give the spell a target slot.
#[test]
fn offering_target_guard() {
    let (mut s, id) = board("Patron of the Akki", "CCCCRR");
    let goblin = card(&mut s, P0, "Raging Goblin", Zone::Battlefield);
    let mut r = start(s, id);
    legacy(&r);
    let (cost, pending) = offer(&r, id);
    assert!(matches!(cost, AdditionalCost::Optional { .. }));
    assert!(pending.ability.targets.is_empty());
    assert!(!pending.deferred_target_selection);
    answer(&mut r, 0);
    payment(&mut r, &[goblin]);
    finished(&r, id, &[], 5);
    assert_eq!(zone(&r, goblin), Zone::Graveyard);
}

/// Export the visible declaration and the waiting fields consumed by the
/// modal, without serializing the rest of the casting transaction into JS tests.
pub(super) fn capture(r: &GameRunner, seat: PlayerId) -> Value {
    let frame = wire(r.state(), Some(seat));
    let mut wait = frame["state"]["waiting_for"].clone();
    assert_eq!(wait["type"], "OptionalCostChoice");
    let pending = &mut wait["data"]["pending_cast"];
    assert!(pending["object_id"].is_number());
    *pending = json!({"object_id": pending["object_id"]});
    let viewers = [P0, P1].map(|viewer| {
        let frame = wire(r.state(), Some(viewer));
        let mut derived = json!({});
        if let Some(view) = frame["derived"].get("choice_presentation") {
            derived["choice_presentation"] = view.clone();
        }
        derived
    });
    json!({"viewers": viewers, "chooser": seat.0, "wait": wait})
}

fn live_kicker_frames() -> Value {
    let (s, id) = board(KAVU, "CCCRR");
    let kavu = start(s, id);
    let (s, id) = board(ANGEL, "CCWWBR");
    let mut angel = start(s, id);
    answer(&mut angel, 0);
    let (s, id) = board(CHALICE, "CCCCCCCC");
    let mut chalice = start(s, id);
    answer(&mut chalice, 0);
    let once = capture(&chalice, P0);
    answer(&mut chalice, 0);
    let (mut s, id) = board(BLOOD, "CCCB");
    card(&mut s, P0, BEARS, Zone::Graveyard);
    card(&mut s, P0, LION, Zone::Graveyard);
    let (delegated, _, seat) = kicker_with_controller(KAVU, true);
    // P2P sends the guest's view, so capture an authorized repeatable offer for P1.
    let (mut guest_chalice, _, guest) = kicker_with_controller(CHALICE, true);
    apply(
        guest_chalice.state_mut(),
        guest,
        GameAction::DecideOptionalCost { index: 0 },
    )
    .unwrap();
    let (burst, _, _) = kicker_with_controller("Burst Lightning", false);
    let (controlled, _, actor) = kicker_with_controller("Burst Lightning", true);
    let (hidden, _) = hidden_offer("Burst Lightning");
    fn casualty_frame() -> Value {
        let (mut scene, spell) = board("Burst Lightning", "RRRRR");
        card(&mut scene, P0, "Anhelo, the Painter", Zone::Battlefield);
        let bears = card(&mut scene, P0, BEARS, Zone::Battlefield);
        let mut casualty = start(scene, spell);
        answer(&mut casualty, 0);
        pay_cards(&mut casualty, &[bears]);
        let route = burst_kicker_offer(&mut casualty, spell);
        let frame = capture(&casualty, P0);
        answer(&mut casualty, 1);
        finished_burst(&casualty, spell, 1, route);
        frame
    }
    json!({
        "Burst":capture(&burst,P0),
        "BurstDelegated":capture(&controlled,actor),
        "BurstHidden":capture(&hidden,P0),
        "BurstCasualty":casualty_frame(),
        "Kavu": capture(&kavu, P0),
        "Beckoning": capture(&start(s, id), P0),
        "Archangel": capture(&angel, P0),
        "ChaliceOnce": once,
        "ChaliceDelegated": capture(&guest_chalice, guest),
        "ChaliceTwice": capture(&chalice, P0),
        "Cascade": capture(&cascade_offer().0, P0),
        "Delegated": capture(&delegated, seat),
    })
}

#[test]
fn damage_label_serde() {
    let frames = live_kicker_frames();
    let recorded: Value = serde_json::from_str(include_str!(
        "../../../../../client/src/adapter/__tests__/kicker-choices.json"
    ))
    .unwrap();
    assert_eq!(frames, recorded);
    for (name, frame) in frames.as_object().unwrap() {
        let seat = frame["chooser"].as_u64().unwrap() as usize;
        assert!(frame["viewers"][1 - seat]
            .get("choice_presentation")
            .is_none());
        let view = &frame["viewers"][seat]["choice_presentation"];
        if name.starts_with("Burst") {
            assert_eq!(view["question"]["cost"], json!(price("{4}")));
            if name == "BurstHidden" {
                assert!(view["source"].is_null());
            } else {
                assert_eq!(view["source"]["name"], "Burst Lightning");
                assert_eq!(
                    view["source"]["object_id"],
                    frame["wait"]["data"]["pending_cast"]["object_id"]
                );
            }
        }
        for (index, amount) in [4, 2].into_iter().enumerate() {
            let label = &view["outcomes"][index]["label"];
            if matches!(name.as_str(), "Burst" | "BurstDelegated") {
                assert_eq!(label["damage_instruction"], json!({"amount":amount}));
            } else {
                assert!(label.get("damage_instruction").is_none());
            }
            let decoded: engine::game::derived_views::ChoiceOutcomeLabel =
                serde_json::from_value(label.clone()).unwrap();
            assert_eq!(serde_json::to_value(decoded).unwrap(), *label);
        }
    }
}

#[test]
#[ignore = "refresh browser and transport fixtures from live kicker offers"]
fn capture_kicker_frames() {
    let frames = live_kicker_frames();
    std::fs::write(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../client/src/adapter/__tests__/kicker-choices.json"),
        format!("{}\n", serde_json::to_string_pretty(&frames).unwrap()),
    )
    .unwrap();
}

mod damage;
