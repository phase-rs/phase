//! Printed tap declarations. Both keywords use the same casting and payment paths.
use super::bargain::{capture, grant_next};
use super::buyback::{assert_binary_answers, family_view, pending, project, withheld};
use super::kicker::{
    answer, board, cast, finished, offer, queue_key, select, start, zone, BEARS, LION,
};
use super::offspring::face;
use super::*;
use engine::game::ability_utils::declared_targets_in_chain;
use engine::game::object_reads::Reader;
use engine::types::ability::{
    AdditionalCost, AdditionalCostInstanceKey as Key, AdditionalCostInstancePayment as Payment,
    AdditionalCostOrigin as Origin, ChosenTargetSlots, QuantityExpr, ResolvedAbility,
    TapCreaturesSelectionMode, TapStateChange,
};
use engine::types::game_state::{
    CastingVariant, CostResume, PayCostKind, SpellAlternativeCostElection as Election,
    SpellCostSource, StackEntryKind,
};
use engine::types::keywords::Keyword;
use engine::types::mana::parse_mtgjson_mana_cost as price;
pub(super) const CROSS: &str = "Crossover Collaboration";
pub(super) const DISC: &str = "Ghastly Discovery";
pub(super) const FISH: &str = "Merfolk of the Pearl Trident";
pub(super) const CROW: &str = "Storm Crow";
pub(super) const PIKER: &str = "Goblin Piker";
pub(super) const GIANT: &str = "Hill Giant";
pub(super) const ANGEL: &str = "Serra Angel";
pub(super) const DJINN: &str = "Djinn Illuminatus";
pub(super) const SCHEMES: &str = "Raiding Schemes";
const PLANE: &str = "Ultimate Team-Up";
const EVIL: &str = "Too Evil to Stay Dead";
const CRUEL: &str = "Cruel Alliance";

pub(super) fn question(n: Option<u32>) -> Value {
    let cost = match n {
        Some(power) => json!({"type":"Teamwork","power":power}),
        None => json!({"type":"Conspire"}),
    };
    json!({"type":"Once","cost":cost})
}
pub(super) fn origin(n: Option<u32>) -> Origin {
    if n.is_some() {
        Origin::Teamwork
    } else {
        Origin::Conspire
    }
}
fn operand(n: Option<u32>) -> Value {
    let (req, props) = match n {
        Some(power) => (
            json!({"requirement":"aggregate","stat":"TotalPower","comparator":"GE","value":power as i32,"collective":false}),
            json!([]),
        ),
        None => (
            json!({"requirement":"count","count":2}),
            json!([{"type":"SharesQuality","quality":"Color","reference":{"type":"SelfRef"}}]),
        ),
    };
    json!({"type":"Optional","data":{"cost":{"type":"TapCreatures","requirement":req,"filter":{"type":"Typed","type_filters":["Creature"],"controller":"You","properties":props}}}})
}
pub(super) fn election(r: &GameRunner, id: ObjectId, n: Option<u32>) {
    queue_key(r, id, origin(n), 0);
    assert_eq!(json!(offer(r, id).0), operand(n));
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::OptionalCostChoice {
            gift_kind: None,
            ..
        }
    ));
    assert_binary_answers(r);
}
pub(super) fn admitted(r: &GameRunner, id: ObjectId, n: Option<u32>) {
    election(r, id, n);
    let p = offer(r, id).1;
    let key = p.additional_cost_prompt.unwrap();
    assert_eq!((key.origin_ordinal, key.grant_source), (0, None));
    assert_eq!(p.additional_cost_queue.len(), 1);
    assert!(
        !p.additional_cost_decided
            && p.additional_cost_flow.is_none()
            && p.paying_additional_cost.is_none()
            && p.declared_mana_additions.is_empty()
    );
    assert_eq!((p.ability.source_id, p.ability.controller), (id, P0));
    let c = &p.ability.context;
    let o = &r.state().objects[&id];
    assert!(
        !c.additional_cost_paid
            && c.additional_cost_payments.is_empty()
            && c.additional_cost_payment_count == 0
    );
    assert!(
        o.additional_cost_payments.is_empty()
            && o.kickers_paid.is_empty()
            && o.additional_cost_payment_count == 0
    );
    assert_eq!(
        r.state()
            .stack
            .iter()
            .filter(|e| e.id == id
                && e.source_id == id
                && e.controller == P0
                && matches!(
                    e.kind,
                    StackEntryKind::Spell {
                        ability: None,
                        actual_mana_spent: 0,
                        ..
                    }
                ))
            .count(),
        1
    );
    family_view(r, id, question(n));
}
fn printed_key(n: Option<u32>) -> Key {
    Key {
        origin: origin(n),
        origin_ordinal: 0,
        grant_source: None,
    }
}
fn payment_row(key: Key) -> Payment {
    Payment {
        grant_source: key.grant_source,
        ..Payment::new_with_ordinal(key.origin, key.origin_ordinal, 1)
    }
}
pub(super) fn picker(r: &GameRunner, n: Option<u32>, eligible: &[ObjectId], early: bool) {
    picker_for(r, n, eligible, early, printed_key(n));
}
fn picker_for(r: &GameRunner, n: Option<u32>, eligible: &[ObjectId], early: bool, key: Key) {
    let WaitingFor::PayCost {
        player: P0,
        kind:
            PayCostKind::TapCreatures {
                mode,
                direction: TapStateChange::Tap,
            },
        choices,
        count,
        min_count,
        resume,
    } = &r.state().waiting_for
    else {
        panic!("expected tap picker, got {}", r.waiting_for_kind())
    };
    assert_eq!(choices.len(), eligible.len());
    for id in eligible {
        assert!(choices.contains(id) && !r.state().objects[id].tapped);
    }
    match (mode, n) {
        (TapCreaturesSelectionMode::Fixed, None) => assert_eq!((*min_count, *count), (2, 2)),
        (TapCreaturesSelectionMode::Aggregate(a), Some(power)) => {
            assert_eq!((*min_count, *count), (0, eligible.len()));
            assert_eq!(
                json!(a),
                json!({"stat":"TotalPower","comparator":"GE","value":power})
            );
        }
        _ => panic!("wrong selection mode"),
    }
    let p = match resume {
        CostResume::Spell { spell } if !early => spell,
        CostResume::SpellCost {
            spell,
            cost,
            source,
        } if early => {
            assert_eq!(*source, SpellCostSource::Additional(origin(n)));
            assert_eq!(json!(cost), operand(n)["data"]["cost"]);
            spell
        }
        _ => panic!("wrong payment continuation"),
    };
    let expected = payment_row(key);
    assert_eq!(
        p.ability
            .context
            .additional_cost_payments
            .iter()
            .filter(|row| **row == expected)
            .count(),
        1
    );
    assert!(p.additional_cost_queue.iter().all(|e| e.key() != key));
}
pub(super) fn pay(r: &mut GameRunner, ids: &[ObjectId]) {
    r.act(GameAction::SelectCards {
        cards: ids.to_vec(),
    })
    .unwrap();
}
pub(super) fn invalid(r: &mut GameRunner, action: GameAction) {
    let before = checkpoint(r.state());
    assert!(apply(r.state_mut(), P0, action).is_err());
    assert_eq!(checkpoint(r.state()), before);
}
pub(super) fn ledger(
    r: &GameRunner,
    id: ObjectId,
    n: Option<u32>,
    ids: &[ObjectId],
    paid: bool,
    spent: u32,
) {
    keyed_ledger(r, id, ids, paid.then(|| printed_key(n)), spent);
    copy_trigger(r, id, paid && n.is_none());
}
fn keyed_ledger(r: &GameRunner, id: ObjectId, ids: &[ObjectId], elected: Option<Key>, spent: u32) {
    let paid = elected.is_some();
    let a = finished(r, id, &[], spent);
    let o = &r.state().objects[&id];
    let row = elected.map(payment_row);
    assert_eq!(o.additional_cost_payments, row.as_slice());
    assert_eq!(o.additional_cost_payment_count, u32::from(paid));
    if let Some(a) = a {
        assert_eq!(a.context.additional_cost_payment_count, u32::from(paid));
    }
    for t in ids {
        assert_eq!(zone(r, *t), Zone::Battlefield);
        assert_eq!(r.state().objects[t].tapped, paid);
    }
}
pub(super) fn copy_trigger(r: &GameRunner, id: ObjectId, expected: bool) {
    let above = r
        .state()
        .stack
        .iter()
        .filter(|e| e.source_id == id && matches!(e.kind, StackEntryKind::TriggeredAbility { .. }))
        .count();
    assert_eq!(above, usize::from(expected));
    if expected {
        let spell = r.state().stack.iter().position(|e| e.id == id).unwrap();
        assert!(r.state().stack.iter().skip(spell + 1).any(|entry| {
            entry.source_id == id
                && matches!(
                    &entry.kind,
                    StackEntryKind::TriggeredAbility { ability, .. }
                        if matches!(ability.effect, Effect::CopySpell { .. })
                )
        }));
    }
}
pub(super) fn targets(r: &GameRunner, a: &ResolvedAbility, want: &[TargetRef]) {
    assert_eq!(declared_targets_in_chain(a), want);
    fn check_pins(r: &GameRunner, a: &ResolvedAbility) {
        if let ChosenTargetSlots::Recorded(slots) = &a.chosen_target_slots {
            for &i in slots {
                if let TargetRef::Object(id) = a.targets[i] {
                    assert_eq!(a.target_pins[i].as_ref().unwrap().object_id, id);
                    assert!(a.target_occurrence_is_current(i, r.state()));
                }
            }
        }
        for (_, child) in a.child_links() {
            check_pins(r, child);
        }
    }
    check_pins(r, a);
}
pub(super) fn helpers(s: &mut GameScenario, n: Option<u32>) -> Vec<ObjectId> {
    match n {
        Some(n) => vec![card(
            s,
            P0,
            ["Memnite", BEARS, GIANT, ANGEL, "Shivan Dragon"][n as usize - 1],
            Zone::Battlefield,
        )],
        None => [FISH, CROW]
            .map(|x| card(s, P0, x, Zone::Battlefield))
            .to_vec(),
    }
}
pub(super) fn simple(n: Option<u32>) -> (GameScenario, ObjectId, Vec<ObjectId>) {
    let (mut s, id) = if n.is_some() {
        board(CROSS, "CCR")
    } else {
        board(DISC, "CCU")
    };
    let ids = helpers(&mut s, n);
    (s, id, ids)
}
pub(super) fn bind(s: GameScenario) -> GameRunner {
    let mut r = build(s);
    bind_interaction_authority(r.state_mut(), InteractionSessionId("tap".into())).unwrap();
    r
}
pub(super) fn combat(s: GameScenario, bear: ObjectId) -> GameRunner {
    let mut r = bind(s);
    r.state_mut().active_player = P1;
    r.state_mut().priority_player = P1;
    r.state_mut()
        .set_waiting_for(WaitingFor::Priority { player: P1 });
    r.advance_to_phase(Phase::DeclareAttackers);
    r.declare_attackers(&[(bear, AttackTarget::Player(P0))])
        .unwrap();
    r.act(GameAction::PassPriority).unwrap();
    r
}
pub(super) struct Board {
    pub r: GameRunner,
    pub id: ObjectId,
    pub ids: Vec<ObjectId>,
    pub want: Vec<TargetRef>,
    pub high: Option<ObjectId>,
}
fn set_up(case: u8, name: &str, budget: &str, n: Option<u32>, alt: bool) -> Board {
    if case >= 18 {
        return super::conspire::board_for(case, name, budget, alt);
    }
    if case == 16 {
        let (r, id, shock, bear) = super::kicker::response_board(
            name,
            budget,
            Some(InteractionSessionId("response".into())),
        );
        return Board {
            r,
            id,
            ids: vec![bear],
            want: vec![TargetRef::Object(shock)],
            high: None,
        };
    }
    let (mut s, id) = board(name, if case == 8 { "" } else { budget });
    let ids = helpers(&mut s, n);
    let mut want = vec![];
    let mut high = None;
    match case {
        1 => {
            card(&mut s, P1, BEARS, Zone::Battlefield);
            want.push(TargetRef::Player(P0));
        }
        3 | 5 | 14 => {}
        4 | 15 => {
            let (p, z) = if case == 4 {
                (P1, Zone::Battlefield)
            } else {
                (P0, Zone::Graveyard)
            };
            high = Some(card(&mut s, p, ANGEL, z));
            want.push(TargetRef::Object(card(&mut s, p, BEARS, z)));
            card(&mut s, p, LION, z);
        }
        8 => {
            card(&mut s, P0, "Plains", Zone::Battlefield);
            let attacker = card(&mut s, P1, BEARS, Zone::Battlefield);
            return Board {
                r: combat(s, attacker),
                id,
                ids,
                want: vec![TargetRef::Object(attacker)],
                high,
            };
        }
        11 if !alt => want.push(TargetRef::Object(ids[0])),
        _ => {
            let target = match case {
                7 => "Darksteel Relic",
                10 => "Shivan Dragon",
                _ => BEARS,
            };
            want.push(TargetRef::Object(card(
                &mut s,
                P1,
                target,
                Zone::Battlefield,
            )));
            let other = card(
                &mut s,
                P1,
                if case == 10 { "Omniscience" } else { BEARS },
                Zone::Battlefield,
            );
            if case == 9 && alt {
                want.push(TargetRef::Object(other));
            }
        }
    }
    Board {
        r: bind(s),
        id,
        ids,
        want,
        high,
    }
}
fn modal(case: u8) -> bool {
    matches!(case, 1 | 6 | 7 | 10 | 17)
}
fn announce(b: &mut Board, case: u8) {
    announce_branch(b, case, false);
}
fn announce_branch(b: &mut Board, case: u8, accept: bool) {
    if accept && modal(case) {
        super::kicker::manual(&mut b.r, b.id);
    } else {
        cast(&mut b.r, b.id);
    }

    if modal(case) {
        serve_modal(b, case, accept, false, false);
        return;
    }
    if matches!(b.r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
        if case == 28 {
            let state = b.r.state();
            let twin = *state
                .battlefield
                .iter()
                .find(|id| state.objects[id].controller == P1 && state.objects[id].tapped)
                .unwrap();
            invalid(
                &mut b.r,
                GameAction::SelectTargets {
                    targets: vec![TargetRef::Object(twin)],
                },
            );
        }
        if case == 9 {
            invalid(
                &mut b.r,
                GameAction::SelectTargets {
                    targets: vec![b.want[0].clone(); 2],
                },
            );
        }
        select(&mut b.r, b.want.clone());
    }
}
fn add_second_targets(r: &GameRunner, case: u8, ids: &[ObjectId], want: &mut Vec<TargetRef>) {
    let opponent = |name: &str| {
        *r.state()
            .battlefield
            .iter()
            .find(|k| r.state().objects[k].controller == P1 && r.state().objects[k].name == name)
            .unwrap()
    };
    if matches!(case, 6 | 7) {
        want.push(TargetRef::Object(ids[0]));
    }
    want.push(TargetRef::Object(match case {
        10 => opponent("Omniscience"),
        17 => ids[0],
        _ => opponent(BEARS),
    }));
}
// A second mode can be requested on either side of the tap picker. A renewed
// target request can cover the whole announcement or just its remaining slots.
fn serve_modal(b: &mut Board, case: u8, accept: bool, elected: bool, reserved: bool) {
    for _ in 0..8 {
        let r = &mut b.r;
        match &r.state().waiting_for {
            WaitingFor::ModeChoice {
                player: P0,
                modal,
                pending_cast,
                ..
            } => {
                if reserved {
                    assert!(pending_cast.holds_tap_reservation(b.ids[0]));
                    assert!(!r.state().objects[&b.ids[0]].tapped);
                }
                let indices = if accept && (elected || modal.max_choices >= 2) {
                    if b.want.len() == 1 {
                        add_second_targets(r, case, &b.ids, &mut b.want);
                    }
                    if modal.max_choices >= 2 {
                        vec![0, 1]
                    } else {
                        vec![1]
                    }
                } else {
                    vec![0]
                };
                r.act(GameAction::SelectModes { indices }).unwrap();
            }
            WaitingFor::TargetSelection {
                player: P0,
                target_slots,
                pending_cast,
                ..
            } => {
                if reserved {
                    reservation_at_targets(r, b.ids[0]);
                }
                if accept
                    && b.want.len() == 1
                    && (pending_cast.ability.context.chosen_modes.contains(&1)
                        || target_slots.len() > 1
                        || elected && !declared_targets_in_chain(&pending_cast.ability).is_empty())
                {
                    add_second_targets(r, case, &b.ids, &mut b.want);
                }
                let previous = declared_targets_in_chain(&pending_cast.ability);
                let remaining = b.want.strip_prefix(previous.as_slice()).unwrap_or(&b.want);
                let offset = if !remaining.is_empty() && target_slots.len() < b.want.len() {
                    b.want.len() - remaining.len()
                } else {
                    usize::from(!target_slots[0].legal_targets.contains(&b.want[0]))
                };
                let end = b.want.len().min(offset + target_slots.len());
                select(r, b.want[offset..end].to_vec());
            }
            _ => return,
        }
    }
    panic!("repeated modal announcement");
}

fn finish_modal(b: &mut Board, case: u8, n: Option<u32>, accept: bool, spent: u32) {
    let p = offer(&b.r, b.id).1;
    let election_first = p.ability.context.chosen_modes.is_empty();
    if accept && election_first && b.want.len() == 1 {
        add_second_targets(&b.r, case, &b.ids, &mut b.want);
    }
    answer(&mut b.r, usize::from(!accept));
    serve_modal(b, case, accept, true, false);
    let mut deferred = false;
    if accept {
        deferred = matches!(
            b.r.state().waiting_for,
            WaitingFor::PayCost {
                resume: CostResume::SpellCost { .. },
                ..
            }
        );
        picker(&b.r, n, &b.ids, deferred);
        pay(&mut b.r, &b.ids);
        serve_modal(b, case, true, true, deferred);
    }
    let r = &mut b.r;
    if matches!(
        r.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ) {
        let p = r.state().pending_cast.as_ref().unwrap();
        if deferred || (accept && !r.state().objects[&b.ids[0]].tapped) {
            assert_eq!(p.deferred_tap_ids().collect::<Vec<_>>(), b.ids);
            assert!(!r.state().objects[&b.ids[0]].tapped);
        }
        targets(r, &p.ability, &b.want);
        r.act(GameAction::PassPriority).unwrap();
    }
    ledger(r, b.id, n, &b.ids, accept, spent);
    let a = finished(r, b.id, &[], spent).unwrap();
    // The legacy single-mode menu establishes payment only. If the producer
    // supplies both modes automatically, require both target groups as well.
    if accept && b.want.len() == 1 && a.context.chosen_modes.contains(&1) {
        add_second_targets(r, case, &b.ids, &mut b.want);
    }
    let modes: &[usize] = if b.want.len() > 1 { &[0, 1] } else { &[0] };
    assert_eq!(a.context.chosen_modes, modes);
    targets(r, a, &b.want);
}

pub(super) fn reservation_at_targets(r: &GameRunner, id: ObjectId) {
    let WaitingFor::TargetSelection { pending_cast, .. } = &r.state().waiting_for else {
        panic!()
    };
    assert!(pending_cast.holds_tap_reservation(id));
    assert!(!r.state().objects[&id].tapped);
}
fn cancel_submission(r: &GameRunner) -> engine::types::interaction::InteractionSubmission {
    use engine::types::interaction::{
        InteractionOpportunityResponse, InteractionResponse, InteractionSubmission,
    };
    let state = r.state();
    let interaction = engine::game::interaction::derive_viewer_interaction(
        state,
        &filter_state_for_viewer(state, P0),
        P0,
    );
    let opportunity = &interaction.opportunities[0];
    let InteractionOpportunityResponse::ExactChoices { choices } = &opportunity.response else {
        panic!()
    };
    choices
        .iter()
        .map(|c| InteractionSubmission {
            interaction_id: opportunity.interaction_id.clone(),
            response: InteractionResponse::Choose {
                choice_id: c.id.clone(),
            },
        })
        .find(|input| {
            engine::game::interaction::resolve_interaction_response(state, P0, input).ok()
                == Some(GameAction::CancelCast)
        })
        .unwrap()
}
fn stale(r: &mut GameRunner, input: engine::types::interaction::InteractionSubmission) {
    let before = checkpoint(r.state());
    assert!(engine::game::interaction::submit_interaction(r.state_mut(), P0, input).is_err());
    assert_eq!(before, checkpoint(r.state()));
}
fn rollback(r: &GameRunner, before: &GameState, id: ObjectId) {
    let s = r.state();
    assert!(
        matches!(s.waiting_for, WaitingFor::Priority { player: P0 }) && s.pending_cast.is_none()
    );
    assert_eq!(s.battlefield, before.battlefield);
    assert_eq!(s.stack, before.stack);
    for k in &s.battlefield {
        assert_eq!(s.objects[k].tapped, before.objects[k].tapped);
    }
    for (a, b) in s.players.iter().zip(&before.players) {
        assert_eq!(a.life, b.life);
        assert_eq!(a.mana_pool, b.mana_pool);
        assert_eq!(a.hand, b.hand);
    }
    assert_eq!(s.objects[&id].zone, before.objects[&id].zone);
    assert_eq!(
        s.objects[&id].casting_permissions,
        before.objects[&id].casting_permissions
    );
    let spell = &s.objects[&id];
    let old = &before.objects[&id];
    assert_eq!(spell.additional_cost_payments, old.additional_cost_payments);
    assert_eq!(
        spell.additional_cost_payment_count,
        old.additional_cost_payment_count
    );
    assert_eq!(spell.kickers_paid, old.kickers_paid);
    assert_eq!(spell.gift_recipient, old.gift_recipient);
}
pub(super) fn printed(case: u8, name: &str, budget: &str, n: Option<u32>) {
    for alt in [false, true]
        .into_iter()
        .take(if matches!(case, 9 | 11 | 18 | 20 | 26) {
            2
        } else {
            1
        })
    {
        for i in 0..3 {
            let mut b = set_up(case, name, budget, n, alt);
            let before = b.r.state().clone();
            announce_branch(&mut b, case, i == 0);
            let Board {
                r,
                id,
                ids,
                want,
                high,
            } = &mut b;
            let id = *id;
            let p = offer(r, id).1;
            let early = p.deferred_target_selection;
            if !modal(case) && case != 11 {
                assert_eq!(early, p.keyword_queue_before_targets);
                assert_eq!(early, high.is_some());
            }
            let post_mode = modal(case) && !p.ability.context.chosen_modes.is_empty();
            let aura = case == 11 && !p.ability.targets.is_empty();
            if post_mode || aura || (modal(case) && p.deferred_modal_choice.is_some()) {
                election(r, id, n);
                withheld(r.state());
                if post_mode {
                    assert_eq!(
                        p.ability.context.chosen_modes,
                        if want.len() > 1 { vec![0, 1] } else { vec![0] }
                    );
                }
            } else {
                admitted(r, id, n);
            }
            if early && !post_mode {
                assert!(p.ability.targets.is_empty() && p.ability.target_pins.is_empty());
                assert!(p.ability.chosen_target_slots.slots().is_empty());
            } else if !p.ability.targets.is_empty() {
                targets(r, &p.ability, want);
            }
            if i == 2 {
                let input = cancel_submission(r);
                let old = r.state().active_interaction_slots[0].interaction_id.clone();
                r.act(GameAction::CancelCast).unwrap();
                rollback(r, &before, id);
                announce(&mut b, case);
                election(&b.r, id, n);
                assert_ne!(b.r.state().active_interaction_slots[0].interaction_id, old);
                stale(&mut b.r, input);
                continue;
            }
            let spent = budget.len() as u32;
            if modal(case) {
                finish_modal(&mut b, case, n, i == 0, spent);
            } else {
                answer(r, i);
                if i == 0 {
                    picker(r, n, ids, early);
                    pay(r, ids);
                }
                if let Some(h) = high {
                    assert!(matches!(
                        r.state().waiting_for,
                        WaitingFor::TargetSelection { .. }
                    ));
                    if i == 0 {
                        reservation_at_targets(r, ids[0]);
                        *want = vec![TargetRef::Object(*h)];
                    } else {
                        invalid(
                            r,
                            GameAction::SelectTargets {
                                targets: vec![TargetRef::Object(*h)],
                            },
                        );
                    }
                }
                if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
                    select(r, want.clone());
                }
                ledger(r, id, n, ids, i == 0, spent);
                if !want.is_empty() {
                    targets(r, finished(r, id, &[], spent).unwrap(), want);
                }
            }
            let r = &b.r;
            let want = &b.want;
            assert!(r
                .state()
                .stack
                .iter()
                .take(before.stack.len())
                .eq(before.stack.iter()));
            assert_eq!(
                r.state().stack.len(),
                before.stack.len() + 1 + usize::from(n.is_none() && i == 0)
            );
            assert_eq!(r.state().players[0].mana_pool.total(), 0);
            assert_eq!(r.state().battlefield, before.battlefield);
            if case == 28 {
                let TargetRef::Object(bear) = want[0] else {
                    panic!("expected the untapped target")
                };
                assert!(!r.state().objects[&bear].tapped);
            }
            if want.is_empty() {
                if let Some(a) = finished(r, id, &[], spent) {
                    targets(r, a, &[]);
                }
                assert!(r.state().players[0].hand.is_empty());
            }
            for (p, q) in r.state().players.iter().zip(&before.players) {
                assert_eq!(p.library, q.library);
            }
        }
    }
}
#[test]
fn printed_01() {
    printed(1, "Atlantis Attacks", "CCCCCUU", Some(4));
}
#[test]
fn printed_02() {
    printed(2, "Beast Mode", "CG", Some(1));
}
#[test]
fn printed_03() {
    printed(3, "Crossover Collaboration", "CCR", Some(2));
}
#[test]
fn printed_04() {
    printed(4, "Cruel Alliance", "CCB", Some(2));
}
#[test]
fn printed_05() {
    printed(5, "Earth's Mightiest Heroes", "CCCCGG", Some(5));
}
#[test]
fn printed_06() {
    printed(6, "Go Nuts!", "G", Some(3));
}
#[test]
fn printed_07() {
    printed(7, "HULK SMASH!", "CR", Some(4));
}
#[test]
fn printed_08() {
    printed(8, "Helicarrier Strike", "W", Some(2));
}
#[test]
fn printed_09() {
    printed(9, "Heroic Teamwork", "CCW", Some(3));
}
#[test]
fn printed_10() {
    printed(10, "Murdock's Crusade", "CW", Some(4));
}
#[test]
fn printed_11() {
    printed(11, "Quantum Reduction", "CU", Some(2));
}
#[test]
fn printed_12() {
    printed(12, "Repulsor Blast", "CCCR", Some(2));
}
#[test]
fn printed_13() {
    printed(13, "Team Tactics", "CR", Some(1));
}
#[test]
fn printed_14() {
    printed(14, "Timeline Inquiry", "CCCU", Some(2));
}
#[test]
fn printed_15() {
    printed(15, "Too Evil to Stay Dead", "CCB", Some(4));
}
#[test]
fn printed_16() {
    printed(16, "We Say Thee Nay!", "CU", Some(2));
}
#[test]
fn printed_17() {
    printed(17, "Widow's Bite", "CB", Some(3));
}
#[track_caller]
fn reject(r: &GameRunner, edit: impl FnOnce(&mut GameState)) {
    let before = checkpoint(r.state());
    let view = choice(r, P0);
    assert!(matches!(
        view["question"]["family"]["cost"]["type"].as_str(),
        Some("Teamwork" | "Conspire")
    ));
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
    assert!(project(&bad, &filter_state_for_viewer(&bad, P0), P0).is_null());
    withheld(&bad);
    assert_eq!(checkpoint(r.state()), before);
    assert_eq!(choice(r, P0), view);
    assert_binary_answers(r);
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
fn announcement_and_debts() {
    for n in [Some(2), None] {
        let (mut s, id, ids) = simple(n);
        let twin = card(
            &mut s,
            P0,
            if n.is_some() { CROSS } else { DISC },
            Zone::Hand,
        );
        card(&mut s, P0, FISH, Zone::Battlefield);
        card(&mut s, P0, BEARS, Zone::Battlefield);
        super::kicker::pool(&mut s, P0, "CCCCRU");
        let r = start(s, id);
        admitted(&r, id, n);
        super::bargain::announcement_faults(&r, id, twin, &question(n));
        super::bargain::debt_faults(&r, id, ids[0], &question(n));
        let food = ids[0];
        reject(&r, |s| pending(s).object_id = twin);
        reject(&r, |s| {
            pending(s).alternative_cost_keyword = Some(Keyword::Flashback(
                engine::types::keywords::FlashbackCost::Mana(price("{R}")),
            ));
        });
        reject(&r, |s| {
            pending(s).ability.context.top_of_library_cast_latch =
                Some(Box::new(engine::types::game_state::TopOfLibraryCastLatch {
                    spell_id: twin,
                    source: food,
                    frequency: Default::default(),
                    alt_cost: None,
                    mana_spend_permission: None,
                    enters_modifications: Default::default(),
                }));
        });
        for rows in [
            vec![Payment::new(origin(n), 0)],
            vec![Payment::new(origin(n), 1)],
            vec![Payment::new(origin(n), 1); 2],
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
}
#[test]
fn suffix_and_disclosed_wait() {
    for n in [Some(2), None] {
        let (s, id, ids) = simple(n);
        let r = start(s, id);
        admitted(&r, id, n);
        let fodder = ids[0];
        super::buyback::check_filtered(&r, id, Keyword::Bargain);
        let (s, k, _) = simple(if n.is_some() { None } else { Some(2) });
        let donor = start(s, k);
        let tail = offer(&donor, k).1.additional_cost_queue[0].clone();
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
            admitted(&r, id, n);
        }
    }
}
#[test]
fn occurrence_and_local_source() {
    use engine::types::interaction::InteractionSlotKind;
    for n in [Some(2), None] {
        let (s, id, _) = simple(n);
        let r = start(s, id);
        admitted(&r, id, n);
        let interaction = engine::game::interaction::derive_viewer_interaction(
            r.state(),
            &filter_state_for_viewer(r.state(), P0),
            P0,
        );
        assert_eq!(interaction.opportunities.len(), 1);
        assert_eq!(
            choice(&r, P0)["interaction_id"],
            json!(interaction.opportunities[0].interaction_id)
        );
        let (s, k, _) = simple(n);
        let mut local = build(s);
        cast(&mut local, k);
        admitted(&local, k, n);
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
}
fn life(value: i32) -> AbilityCost {
    AbilityCost::PayLife {
        amount: QuantityExpr::Fixed { value },
    }
}

#[test]
fn as_foretold() {
    for n in [Some(2), None] {
        use engine::types::counter::CounterType;
        for accept in [true, false] {
            let (mut s, id, ids) = simple(n);
            let fodder = ids[0];
            let source = card(&mut s, P0, "As Foretold", Zone::Battlefield);
            s.with_counter(source, CounterType::Time, 3);
            let mut r = start(s, id);
            assert_eq!(offer(&r, id).1.alt_cost_grant_source, Some(source));
            answer(&mut r, usize::from(!accept));
            admitted(&r, id, n);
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
            admitted(&r, id, n);
            let mut cancel = GameRunner::from_state(r.state().clone());
            cancel.act(GameAction::CancelCast).unwrap();
            assert_eq!(zone(&cancel, id), Zone::Hand);
            assert!(!cancel
                .state()
                .alt_cost_grant_permissions_used
                .contains(&source));
            let mut paid = GameRunner::from_state(r.state().clone());
            answer(&mut paid, 0);
            picker(&paid, n, &ids, false);
            pay(&mut paid, &ids);
            ledger(&paid, id, n, &ids, true, if accept { 0 } else { 3 });
            assert_eq!(
                paid.state()
                    .alt_cost_grant_permissions_used
                    .contains(&source),
                accept
            );
            answer(&mut r, 1);
            ledger(&r, id, n, &ids, false, if accept { 0 } else { 3 });
            assert_eq!(
                r.state().alt_cost_grant_permissions_used.contains(&source),
                accept
            );
        }
    }
}
#[test]
fn paid_and_free() {
    for n in [Some(2), None] {
        use engine::types::statics::CastFrequency;
        let (mut s, id, ids) = simple(n);
        super::kicker::pool(&mut s, P0, "CCCCUR");
        let source = card(&mut s, P0, "Omniscience", Zone::Battlefield);
        let menu = start(s, id);
        let WaitingFor::CastingVariantChoice { options, .. } = &menu.state().waiting_for else {
            panic!()
        };
        for (variant, base, swap, spent) in [
            (
                CastingVariant::Normal,
                price(if n.is_some() { "{2}{R}" } else { "{2}{U}" }),
                ManaCost::NoCost,
                3,
            ),
            (
                CastingVariant::HandPermission {
                    source,
                    frequency: CastFrequency::Unlimited,
                },
                ManaCost::NoCost,
                price(if n.is_some() { "{2}{R}" } else { "{2}{U}" }),
                0,
            ),
        ] {
            let index = options.iter().position(|o| o.variant == variant).unwrap();
            for i in 0..3 {
                let mut r = GameRunner::from_state(menu.state().clone());
                r.act(GameAction::ChooseCastingVariant { index }).unwrap();
                admitted(&r, id, n);
                assert_eq!(offer(&r, id).1.base_cost.as_ref(), Some(&base));
                for forged in [
                    Some(swap.clone()),
                    None,
                    Some(price("{3}{U}")),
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
                if i == 2 {
                    r.act(GameAction::CancelCast).unwrap();
                    assert_eq!(zone(&r, id), Zone::Hand);
                    continue;
                }
                answer(&mut r, i);
                if i == 0 {
                    picker(&r, n, &ids, false);
                    pay(&mut r, &ids);
                }
                ledger(&r, id, n, &ids, i == 0, spent);
            }
        }
    }
}
#[test]
fn library_latch() {
    for n in [Some(2), None] {
        for i in 0..3 {
            let mut s = GameScenario::new();
            s.at_phase(Phase::PreCombatMain);
            let id = card(
                &mut s,
                P0,
                if n.is_some() { CROSS } else { DISC },
                Zone::Library,
            );
            let source = card(&mut s, P0, "Bolas's Citadel", Zone::Battlefield);
            let ids = helpers(&mut s, n);
            let fodder = ids[0];
            let mut r = start(s, id);
            admitted(&r, id, n);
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
            assert_eq!(p.deferred_required_additional_cost, Some(life(3)));
            reject(&r, |s| {
                pending(s).deferred_required_additional_cost = Some(AbilityCost::PayEnergy {
                    amount: QuantityExpr::Fixed { value: 3 },
                });
            });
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
                        6 => p.deferred_required_additional_cost = Some(life(4)),
                        7 => p.deferred_required_additional_cost = None,
                        8 => {
                            p.base_cost = Some(price(if n.is_some() { "{2}{R}" } else { "{2}{U}" }))
                        }
                        _ => {
                            p.alt_cost_grant_source = Some(source);
                            c.alt_cost_grant_source = Some(source);
                        }
                    }
                });
            }
            if i == 2 {
                r.act(GameAction::CancelCast).unwrap();
                assert_eq!(zone(&r, id), Zone::Library);
                assert_eq!(r.state().players[0].life, 20);
                assert!(ids.iter().all(|t| !r.state().objects[t].tapped));
                continue;
            }
            answer(&mut r, i);
            if i == 0 {
                picker(&r, n, &ids, false);
                pay(&mut r, &ids);
            }
            ledger(&r, id, n, &ids, i == 0, 0);
            assert_eq!(r.state().players[0].life, 17);
            assert_eq!(zone(&r, source), Zone::Battlefield);
        }
    }
}
#[test]
fn resolution_cast() {
    use engine::types::actions::CastChoice;
    use engine::types::game_state::CastOfferKind;

    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let ogre = card(&mut s, P0, "Ogre Battlecaster", Zone::Battlefield);
    let ids = helpers(&mut s, None);
    let id = card(&mut s, P0, DISC, Zone::Graveyard);
    let lands = ["Mountain", "Mountain", "Island", "Island", "Island"]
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
    assert_eq!(p.base_cost, Some(price("{2}{U}{R}{R}")));
    election(&r, id, None);
    withheld(r.state());
    assert_binary_answers(&r);
    let mut bad = r.state().clone();
    pending(&mut bad).base_cost = Some(price("{2}{U}"));
    withheld(&bad);
    for i in [0, 1] {
        let mut branch = GameRunner::from_state(r.state().clone());
        answer(&mut branch, i);
        if i == 0 {
            picker(&branch, None, &ids, false);
            pay(&mut branch, &ids);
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
                panic!("expected Conspire and Ogre Battlecaster");
            };
            assert_eq!(triggers.len(), 2);
            assert!(triggers.iter().any(|t| t.source_id == ogre));
            assert!(triggers
                .iter()
                .any(|t| t.source_id == id && t.description.contains("Conspire —")));
            branch
                .act(GameAction::OrderTriggers { order: vec![1, 0] })
                .unwrap();
        }
        ledger(&branch, id, None, &ids, i == 0, 5);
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
    }
}
#[test]
fn whole_operand() {
    use engine::types::ability::FilterProp;
    for n in [Some(2), None] {
        let (s, id, _) = simple(n);
        let r = start(s, id);
        admitted(&r, id, n);
        for j in 0..14 {
            let mut v = operand(n);
            let c = &mut v["data"]["cost"];
            match j {
                0 => c["direction"] = json!(TapStateChange::Untap),
                1 => c["filter"]["controller"] = json!(ControllerRef::Opponent),
                2 => c["filter"]["type_filters"] = json!(["Artifact"]),
                3 => c["filter"]["properties"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!(FilterProp::Token)),
                4 => c["filter"] = json!(TargetFilter::Any),
                5 => {
                    c["requirement"] = operand(if n.is_some() { None } else { Some(2) })["data"]
                        ["cost"]["requirement"]
                        .clone()
                }
                6 => v["data"]["printed_additional_cost_ordinal"] = json!(0),
                7 => v["data"]["repeatable"] = json!(true),
                8 => v = operand(if n.is_some() { None } else { Some(2) }),
                9 => v = json!(super::buyback::optional("{1}")),
                10 if n.is_some() => c["requirement"]["comparator"] = json!("GT"),
                11 if n.is_some() => c["requirement"]["value"] = json!(1),
                12 if n.is_some() => c["requirement"]["collective"] = json!(true),
                13 if n.is_some() => c["requirement"]["value"] = json!(3),
                10 => c["filter"]["properties"] = json!([]),
                11 => c["filter"]["properties"][0]["quality"] = json!("CardType"),
                12 => c["filter"]["properties"][0]["reference"] = json!(TargetFilter::Any),
                _ => c["filter"]["properties"][0]["relation"] = json!("DoesNotShare"),
            }
            let forged: AdditionalCost = serde_json::from_value(v).unwrap();
            assert_ne!(&forged, offer(&r, id).0);
            for mask in [1, 2, 4, 8, 15] {
                reject(&r, |s| change_cost(s, id, mask, &forged));
            }
        }
        if n.is_none() {
            for count in [1, 3] {
                let mut v = operand(None);
                v["data"]["cost"]["requirement"]["count"] = json!(count);
                let forged = serde_json::from_value(v).unwrap();
                for mask in [1, 2, 4, 8, 15] {
                    reject(&r, |s| change_cost(s, id, mask, &forged));
                }
            }
        }
    }
}
#[test]
fn numeric_domain() {
    let (s, id, ids) = simple(Some(2));
    let r = start(s, id);
    admitted(&r, id, Some(2));
    for power in [0, 2147483648] {
        reject(&r, |s| {
            replace_keywords(s, id, &[Keyword::Teamwork(power)], 7);
            change_cost(
                s,
                id,
                15,
                &serde_json::from_value(operand(Some(power))).unwrap(),
            );
            assert!(s.objects[&ids[0]].power(Reader::Ability).unwrap() >= power as i32);
            assert_eq!(
                filter_state_for_viewer(s, P0).objects[&id].keywords,
                [Keyword::Teamwork(power)]
            );
        });
    }
    reject(&r, |s| replace_keywords(s, id, &[Keyword::Teamwork(3)], 7));
}
#[test]
fn independent_tiers() {
    for (n, k) in [(Some(2), Keyword::Teamwork(2)), (None, Keyword::Conspire)] {
        let (s, id, _) = simple(n);
        let r = start(s, id);
        admitted(&r, id, n);
        let seen = filter_state_for_viewer(r.state(), P0);
        let good = choice(&r, P0);
        let before = checkpoint(r.state());
        let mut variants = vec![vec![], vec![k.clone(), k.clone()]];
        if n.is_some() {
            variants.extend([vec![Keyword::Teamwork(3)], vec![k, Keyword::Teamwork(3)]]);
        }
        for keys in variants {
            for tier in [1, 2, 4, 8, 11] {
                if tier == 11 && keys != [Keyword::Teamwork(3)] {
                    continue;
                }
                let mut live = r.state().clone();
                let mut disclosed = seen.clone();
                replace_keywords(&mut live, id, &keys, tier);
                if tier & 8 != 0 {
                    disclosed.objects.get_mut(&id).unwrap().keywords = keys.clone();
                }
                assert_eq!(live.waiting_for, r.state().waiting_for);
                assert_eq!(
                    &live.objects[&id].keywords,
                    if tier == 4 {
                        &keys
                    } else {
                        &r.state().objects[&id].keywords
                    }
                );
                for _ in 0..2 {
                    assert!(
                        project(&live, &disclosed, P0).is_null(),
                        "tier {tier} {keys:?}"
                    );
                }
                assert_eq!(project(r.state(), &seen, P0), good);
                assert_eq!(checkpoint(r.state()), before);
            }
        }
    }
}
#[test]
fn current_price_and_stale_offer() {
    for n in [Some(2), None] {
        for tax in [false, true] {
            let (mut s, id, ids) = simple(n);
            if tax {
                card(&mut s, P1, "Thalia, Guardian of Thraben", Zone::Battlefield);
                super::kicker::pool(&mut s, P0, "C");
            }
            let r = start(s, id);
            admitted(&r, id, n);
            assert_eq!(r.state().players[0].mana_pool.total(), 3 + usize::from(tax));
            reject(&r, |s| {
                s.players[0]
                    .mana_pool
                    .spend(if n.is_some() {
                        ManaType::Red
                    } else {
                        ManaType::Blue
                    })
                    .unwrap();
            });
            if tax {
                reject(&r, |s| {
                    s.players[0].mana_pool.spend(ManaType::Colorless).unwrap();
                });
            }
            let t = *ids.last().unwrap();
            for j in 0..5 {
                reject(&r, |s| {
                    let o = s.objects.get_mut(&t).unwrap();
                    match j {
                        0 => o.tapped = true,
                        1 => {
                            o.zone = Zone::Graveyard;
                            s.battlefield.retain(|x| *x != t);
                        }
                        2 => o.controller = P1,
                        3 => o.card_types.core_types.clear(),
                        _ if n.is_some() => o.set_power(Some(1)),
                        _ => {
                            o.color.clear();
                            o.base_color.clear();
                        }
                    }
                });
            }
            for i in [0, 1] {
                let mut b = GameRunner::from_state(r.state().clone());
                answer(&mut b, i);
                if i == 0 {
                    picker(&b, n, &ids, false);
                    pay(&mut b, &ids);
                }
                ledger(&b, id, n, &ids, i == 0, 3 + u32::from(tax));
                assert!(b.state().players[0].mana_pool.is_empty());
            }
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
            let (mut s, id) = board(CROSS, "CCR");
            let t = card(&mut s, P0, creature, Zone::Battlefield);
            if active {
                card(&mut s, player, source, Zone::Battlefield);
            }
            let mut r = bind(s);
            engine::game::layers::evaluate_layers(r.state_mut());
            let current = if active { modified } else { base };
            assert_eq!(
                r.state().objects[&t].effective_base_power(Reader::Ability),
                Some(base)
            );
            assert_eq!(r.state().objects[&t].power(Reader::Ability), Some(current));
            cast(&mut r, id);
            if current >= 2 {
                admitted(&r, id, Some(2));
                answer(&mut r, 0);
                picker(&r, Some(2), &[t], false);
                pay(&mut r, &[t]);
            }
            ledger(&r, id, Some(2), &[t], current >= 2, 3);
        }
    }
    let (mut s, id) = board(CROSS, "CGCCR");
    let t = card(&mut s, P0, BEARS, Zone::Hand);
    let mut r = start(s, t);
    r.resolve_top();
    let o = &r.state().objects[&t];
    assert_eq!(o.entered_battlefield_turn, Some(r.state().turn_number));
    assert!(o.summoning_sick);
    cast(&mut r, id);
    admitted(&r, id, Some(2));
    answer(&mut r, 0);
    pay(&mut r, &[t]);
    ledger(&r, id, Some(2), &[t], true, 3);
}
#[test]
fn signed_subset() {
    for extra in [false, true] {
        let (mut s, id, mut ids) = simple(Some(2));
        let bird = card(&mut s, P0, "Ornithopter", Zone::Battlefield);
        s.with_counter(bird, engine::types::counter::CounterType::Minus1Minus1, 1);
        ids.push(bird);
        if extra {
            ids.push(card(&mut s, P0, "Memnite", Zone::Battlefield));
        }
        let mut r = bind(s);
        engine::game::layers::evaluate_layers(r.state_mut());
        assert_eq!(r.state().objects[&ids[0]].power(Reader::Ability), Some(2));
        assert_eq!(
            r.state().objects[&ids[0]].toughness(Reader::Ability),
            Some(2)
        );
        assert_eq!(r.state().objects[&bird].power(Reader::Ability), Some(-1));
        assert_eq!(r.state().objects[&bird].toughness(Reader::Ability), Some(1));
        cast(&mut r, id);
        admitted(&r, id, Some(2));
        answer(&mut r, 0);
        picker(&r, Some(2), &ids, false);
        invalid(
            &mut r,
            GameAction::SelectCards {
                cards: ids[..2].to_vec(),
            },
        );
        if extra {
            invalid(
                &mut r,
                GameAction::SelectCards {
                    cards: vec![ids[2]; 2],
                },
            );
        }
        let selected = if extra { &ids[..] } else { &ids[..1] };
        pay(&mut r, selected);
        ledger(&r, id, Some(2), selected, true, 3);
        assert_eq!(r.state().objects[&bird].tapped, extra);
    }
    let (mut s, id) = board(CROSS, "CCR");
    let ids = [0, 1].map(|_| card(&mut s, P0, "Memnite", Zone::Battlefield));
    let mut r = start(s, id);
    admitted(&r, id, Some(2));
    answer(&mut r, 0);
    picker(&r, Some(2), &ids, false);
    for t in ids {
        invalid(&mut r, GameAction::SelectCards { cards: vec![t] });
    }
    pay(&mut r, &ids);
    ledger(&r, id, Some(2), &ids, true, 3);
}
#[test]
fn skips() {
    for (name, budget, n) in [
        (CROSS, "CCR", Some(2)),
        (DISC, "CCU", None),
        (CRUEL, "CCB", Some(2)),
        (EVIL, "CCB", Some(4)),
        ("Beast Mode", "CG", Some(1)),
    ] {
        let (mut s, id) = board(name, budget);
        let tapped = card(&mut s, P0, ANGEL, Zone::Battlefield);
        card(&mut s, P0, "Darksteel Relic", Zone::Battlefield);
        if n.is_none() {
            card(&mut s, P0, FISH, Zone::Battlefield);
        }
        let (p, z) = if name == EVIL {
            (P0, Zone::Graveyard)
        } else {
            (P1, Zone::Battlefield)
        };
        let low = card(&mut s, p, BEARS, z);
        card(&mut s, p, LION, z);
        let mut r = bind(s);
        r.state_mut().objects.get_mut(&tapped).unwrap().tapped = true;
        cast(&mut r, id);
        if !matches!(name, CROSS | DISC) {
            select(&mut r, vec![TargetRef::Object(low)]);
            targets(
                &r,
                finished(&r, id, &[], budget.len() as u32).unwrap(),
                &[TargetRef::Object(low)],
            );
        }
        ledger(&r, id, n, &[], false, budget.len() as u32);
    }
}
#[test]
fn reservation() {
    for cancel in [true, false] {
        let (mut s, id) = board(CRUEL, "CCB");
        let t = card(&mut s, P0, BEARS, Zone::Battlefield);
        card(&mut s, P1, LION, Zone::Battlefield);
        let mut r = bind(s);
        let before = r.state().clone();
        super::kicker::manual(&mut r, id);
        admitted(&r, id, Some(2));
        answer(&mut r, 0);
        picker(&r, Some(2), &[t], true);
        pay(&mut r, &[t]);
        reservation_at_targets(&r, t);
        assert_eq!(r.state().players[0].mana_pool, before.players[0].mana_pool);
        if cancel {
            r.act(GameAction::CancelCast).unwrap();
            rollback(&r, &before, id);
            continue;
        }
        let want = [TargetRef::Object(t)];
        select(&mut r, want.to_vec());
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ManaPayment { .. }
        ));
        let p = r.state().pending_cast.as_ref().unwrap();
        assert_eq!(p.deferred_tap_ids().collect::<Vec<_>>(), [t]);
        assert!(!r.state().objects[&t].tapped);
        targets(&r, &p.ability, &want);
        let held = p.deferred_tapped_permanents.clone();
        let (s, k, _) = simple(Some(2));
        let donor = start(s, k);
        admitted(&donor, k, Some(2));
        reject(&donor, |s| pending(s).deferred_tapped_permanents = held);
        r.act(GameAction::PassPriority).unwrap();
        ledger(&r, id, Some(2), &[t], true, 3);
        targets(&r, finished(&r, id, &[], 3).unwrap(), &want);
    }
}
#[test]
fn route_and_pins() {
    for (case, name, budget, n) in [
        (3, CROSS, "CCR", Some(2)),
        (9, "Heroic Teamwork", "CCW", Some(3)),
        (12, "Repulsor Blast", "CCCR", Some(2)),
        (15, EVIL, "CCB", Some(4)),
        (16, "We Say Thee Nay!", "CU", Some(2)),
        (20, "Burn Trail", "CCCR", None),
        (27, "Rally the Galadhrim", "CCGU", None),
    ] {
        let mut b = set_up(case, name, budget, n, case == 9);
        announce(&mut b, case);
        let r = &b.r;
        admitted(r, b.id, n);
        reject(r, |s| pending(s).deferred_target_selection ^= true);
        reject(r, |s| pending(s).keyword_queue_before_targets ^= true);
        if case == 15 {
            reject(r, |s| {
                let a = &mut pending(s).ability;
                a.targets = b.want.clone();
                a.chosen_target_slots = ChosenTargetSlots::Recorded(vec![0]);
                a.announce_target_pins(r.state());
                assert!(a.target_occurrence_is_current(0, r.state()));
            });
            continue;
        }
        let a = &offer(r, b.id).1.ability;
        targets(r, a, &b.want);
        if case == 27 {
            let other = *r
                .state()
                .battlefield
                .iter()
                .find(|id| {
                    let o = &r.state().objects[id];
                    o.controller == P1 && o.name == BEARS
                })
                .unwrap();
            reject(r, |s| {
                let illegal = &mut pending(s).ability;
                illegal.targets[0] = TargetRef::Object(other);
                illegal.announce_target_pins(r.state());
                assert_eq!(illegal.chosen_target_slots.slots(), [0]);
                assert_eq!(illegal.target_pins[0].as_ref().unwrap().object_id, other);
                assert!(illegal.target_occurrence_is_current(0, r.state()));
                assert_eq!(
                    declared_targets_in_chain(illegal),
                    [TargetRef::Object(other)]
                );
            });
        }
        if case == 20 {
            assert!(a.target_pins.is_empty());
        }
        for (i, t) in b.want.iter().enumerate() {
            if let TargetRef::Object(k) = t {
                reject(r, |s| s.objects.get_mut(k).unwrap().incarnation += 1);
                reject(r, |s| pending(s).ability.target_pins.clear());
                reject(r, |s| pending(s).ability.target_pins[i] = None);
                reject(r, |s| {
                    pending(s).ability.target_pins[i]
                        .as_mut()
                        .unwrap()
                        .incarnation += 1
                });
            }
            reject(r, |s| {
                pending(s).ability.chosen_target_slots = ChosenTargetSlots::Recorded(vec![i, i])
            });
            reject(r, |s| {
                pending(s).ability.chosen_target_slots =
                    ChosenTargetSlots::Recorded(vec![b.want.len()])
            });
            reject(r, |s| {
                pending(s).ability.targets[i] = TargetRef::Object(ObjectId(0))
            });
        }
        if case == 9 {
            reject(r, |s| pending(s).ability.target_pins.swap(0, 1));
            reject(r, |s| pending(s).ability.target_pins.truncate(1));
            reject(r, |s| {
                pending(s).ability.chosen_target_slots = ChosenTargetSlots::Recorded(vec![1])
            });
        }
        if matches!(case, 9 | 12) {
            reject(r, |s| {
                let a = pending(s).ability.as_mut();
                let child = a.sub_ability.as_mut().unwrap();
                std::mem::swap(&mut a.targets, &mut child.targets);
                std::mem::swap(&mut a.target_pins, &mut child.target_pins);
                std::mem::swap(&mut a.chosen_target_slots, &mut child.chosen_target_slots);
                assert_eq!(
                    engine::game::ability_utils::flatten_targets_in_chain(a),
                    b.want
                );
            });
        }
    }
}
#[test]
fn keyword_queue_and_prefix() {
    for (name, price, n) in [
        ("Beast Mode", "CG", Some(1)),
        ("Burn Trail", "CCCR", None),
        (CRUEL, "CCB", Some(2)),
    ] {
        for repeat in [false, true] {
            if repeat && name == CRUEL {
                continue;
            }
            for i in 0..3 {
                let (mut s, id) = board(name, &price.repeat(if repeat { 3 } else { 2 }));
                let ids = if n.is_some() {
                    helpers(&mut s, n)
                } else {
                    [PIKER, GIANT]
                        .map(|x| card(&mut s, P0, x, Zone::Battlefield))
                        .to_vec()
                };
                let djinn = card(&mut s, P0, DJINN, Zone::Battlefield);
                let low = card(&mut s, P1, BEARS, Zone::Battlefield);
                let high = card(&mut s, P1, ANGEL, Zone::Battlefield);
                let mut r = bind(s);
                let before = r.state().clone();
                let prefix = |r: &mut GameRunner| {
                    cast(r, id);
                    queue_key(r, id, Origin::Replicate, 0);
                    assert_eq!(
                        offer(r, id)
                            .1
                            .additional_cost_queue
                            .iter()
                            .map(|e| e.origin)
                            .collect::<Vec<_>>(),
                        [Origin::Replicate, origin(n)]
                    );
                    if repeat {
                        answer(r, 0);
                        queue_key(r, id, Origin::Replicate, 1);
                    }
                    answer(r, 1);
                    election(r, id, n);
                    if repeat {
                        withheld(r.state());
                    } else {
                        admitted(r, id, n);
                    }
                };
                prefix(&mut r);
                let p = offer(&r, id).1;
                assert!(
                    p.deferred_target_selection
                        && p.keyword_queue_before_targets
                        && p.ability.targets.is_empty()
                        && p.ability.target_pins.is_empty()
                );
                if i == 2 {
                    let input = cancel_submission(&r);
                    let old = r.state().active_interaction_slots[0].interaction_id.clone();
                    r.act(GameAction::CancelCast).unwrap();
                    rollback(&r, &before, id);
                    prefix(&mut r);
                    assert_ne!(r.state().active_interaction_slots[0].interaction_id, old);
                    stale(&mut r, input);
                    continue;
                }
                answer(&mut r, i);
                let mut rows = vec![];
                if repeat {
                    rows.push(Payment::new(Origin::Replicate, 1));
                }
                if i == 0 {
                    let mut eligible = ids.clone();
                    eligible.push(djinn);
                    picker(&r, n, &eligible, true);
                    pay(&mut r, &ids);
                    for t in &ids {
                        reservation_at_targets(&r, *t);
                    }
                    rows.push(Payment::new(origin(n), 1));
                }
                if name == CRUEL && i == 1 {
                    invalid(
                        &mut r,
                        GameAction::SelectTargets {
                            targets: vec![TargetRef::Object(high)],
                        },
                    );
                }
                let target = TargetRef::Object(if name == CRUEL && i == 0 { high } else { low });
                select(&mut r, vec![target.clone()]);
                if repeat && i == 0 && n.is_none() {
                    let WaitingFor::OrderTriggers { triggers, .. } = &r.state().waiting_for else {
                        panic!()
                    };
                    assert_eq!(triggers.len(), 2);
                    for label in ["Replicate", "Conspire"] {
                        assert!(triggers
                            .iter()
                            .any(|x| x.source_id == id && x.description.contains(label)));
                    }
                    r.act(GameAction::OrderTriggers { order: vec![1, 0] })
                        .unwrap();
                }
                let a =
                    finished(&r, id, &[], price.len() as u32 * (1 + u32::from(repeat))).unwrap();
                targets(&r, a, &[target]);
                assert_eq!(a.context.additional_cost_payments, rows);
                assert!(!r.state().objects[&djinn].tapped);
                for t in ids {
                    assert_eq!(r.state().objects[&t].tapped, i == 0);
                }
                assert_eq!(
                    r.state().stack.len(),
                    1 + usize::from(repeat) + usize::from(n.is_none() && i == 0)
                );
            }
        }
    }
}
fn plane_board(name: &str, budget: &str) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let (mut s, id) = board(name, budget);
    let angel = card(&mut s, P0, ANGEL, Zone::Battlefield);
    let bear = card(&mut s, P0, BEARS, Zone::Battlefield);
    card(&mut s, P0, PLANE, Zone::Command);
    if name == EVIL {
        card(&mut s, P0, BEARS, Zone::Graveyard);
        card(&mut s, P0, LION, Zone::Graveyard);
    }
    (start(s, id), id, angel, bear)
}
// Fork at every actual offer, including the suffix reached after declining
// another instance of the same keyword. Only one instance is paid per cast.
pub(super) fn grant_forks(
    mut r: GameRunner,
    id: ObjectId,
    n: Option<u32>,
    eligible: &[ObjectId],
    spent: u32,
    on_finish: impl Fn(&GameRunner, bool),
) {
    let selected = &eligible[..if n.is_some() { 1 } else { 2 }];
    let initial = offer(&r, id).1.additional_cost_queue.clone();
    assert!(!initial.is_empty());
    let check = |r: &GameRunner| {
        election(r, id, n);
        withheld(r.state());
        offer(r, id).1.additional_cost_prompt.unwrap()
    };
    let finish = |mut r: GameRunner, key| {
        if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
            r.choose_first_legal_target().unwrap();
        }
        keyed_ledger(&r, id, selected, key, spent);
        assert!(r.state().players[0].mana_pool.is_empty());
        // A separately preserved grant can have no corresponding trigger
        // definition yet. Check any copy that did appear and forbid duplicates.
        if n.is_none() && initial.len() > 1 && key.is_some() {
            if r.state().stack.len() > 1 {
                copy_trigger(&r, id, true);
                assert_eq!(r.state().stack.len(), 2);
            }
        } else {
            on_finish(&r, key.is_some());
        }
        for other in &eligible[selected.len()..] {
            assert!(!r.state().objects[other].tapped);
        }
    };
    for (position, instance) in initial.iter().enumerate() {
        let key = check(&r);
        assert_eq!(key, instance.key());
        let mut paid = GameRunner::from_state(r.state().clone());
        let early = offer(&paid, id).1.deferred_target_selection;
        answer(&mut paid, 0);
        picker_for(&paid, n, eligible, early, key);
        pay(&mut paid, selected);
        let mut suffix = initial[position + 1..].iter();
        while matches!(
            paid.state().waiting_for,
            WaitingFor::OptionalCostChoice { .. }
        ) {
            assert_eq!(check(&paid), suffix.next().unwrap().key());
            answer(&mut paid, 1);
        }
        finish(paid, Some(key));
        answer(&mut r, 1);
    }
    finish(r, None);
}

#[test]
fn teamwork_grant() {
    for (name, budget) in [("Opt", "U"), (EVIL, "CCB")] {
        let (r, id, angel, bear) = plane_board(name, budget);
        election(&r, id, Some(4));
        withheld(r.state());
        let mut cancel = GameRunner::from_state(r.state().clone());
        cancel.act(GameAction::CancelCast).unwrap();
        assert_eq!(zone(&cancel, id), Zone::Hand);
        grant_forks(
            r,
            id,
            Some(4),
            &[angel, bear],
            budget.len() as u32,
            |r, _| {
                if name == EVIL {
                    let a = finished(r, id, &[], 3).unwrap();
                    assert_eq!(declared_targets_in_chain(a).len(), 1);
                    assert!(a.target_occurrence_is_current(0, r.state()));
                }
            },
        );
    }

    for payment in [None, Some(2), Some(4)] {
        let (mut r, id, angel, bear) = plane_board(CROSS, "CCR");
        let mut elected = None;
        for power in [2, 4] {
            election(&r, id, Some(power));
            withheld(r.state());
            let p = offer(&r, id).1;
            let key = p.additional_cost_prompt.unwrap();
            let early = p.deferred_target_selection;
            answer(&mut r, usize::from(payment != Some(power)));
            if payment == Some(power) {
                picker_for(&r, Some(power), &[angel, bear], early, key);
                elected = Some(key);
                pay(&mut r, &[if power == 2 { bear } else { angel }]);
            }
        }
        keyed_ledger(&r, id, &[], elected, 3);
        assert_eq!(r.state().objects[&bear].tapped, payment == Some(2));
        assert_eq!(r.state().objects[&angel].tapped, payment == Some(4));
    }
}
#[test]
fn grant_channels() {
    use engine::types::ability::{ContinuousModification, Duration};
    for (n, donor) in [(Some(4), PLANE), (None, SCHEMES)] {
        for next in [true, false] {
            for printed in [true, false] {
                let (mut s, id) = match (printed, n) {
                    (false, _) => board("Opt", "U"),
                    (true, None) => board(DISC, "CCU"),
                    _ => board(EVIL, "CCB"),
                };
                let ids = helpers(&mut s, n);
                if printed && n.is_some() {
                    card(&mut s, P0, BEARS, Zone::Graveyard);
                    card(&mut s, P0, LION, Zone::Graveyard);
                }
                let source = card(&mut s, P1, donor, Zone::Battlefield);
                let mut r = bind(s);
                let grant = |s: &mut GameState| {
                    if next {
                        grant_next(s, source, n.map_or(Keyword::Conspire, Keyword::Teamwork));
                    } else {
                        let def = s.objects[&source]
                            .static_definitions
                            .iter_all()
                            .find(|d| matches!(d.mode, StaticMode::CastWithKeyword { .. }))
                            .unwrap()
                            .clone();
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
                let mut clean = GameRunner::from_state(r.state().clone());
                cast(&mut clean, id);
                if printed {
                    admitted(&clean, id, n);
                    reject(&clean, grant);
                    reject(&clean, |s| {
                        s.objects.get_mut(&id).unwrap().keywords.clear();
                        grant(s);
                    });
                } else {
                    ledger(&clean, id, n, &ids, false, 1);
                }
                grant(r.state_mut());
                let before = r.state().clone();
                cast(&mut r, id);
                election(&r, id, n);
                withheld(r.state());
                let mut cancel = GameRunner::from_state(r.state().clone());
                cancel.act(GameAction::CancelCast).unwrap();
                rollback(&cancel, &before, id);
                grant_forks(r, id, n, &ids, if printed { 3 } else { 1 }, |r, paid| {
                    // Synthetic next-spell grants are consumed at finalization.
                    // Their later trigger discovery is outside this declaration test.
                    if printed || !next || !paid || n.is_some() {
                        copy_trigger(r, id, paid && n.is_none());
                    }
                });
            }
        }
    }
}
#[test]
fn competing_tail() {
    for first in [true, false] {
        for second in [true, false] {
            let (mut s, id, ids) = simple(Some(2));
            let pair = [0, 1].map(|_| card(&mut s, P0, PIKER, Zone::Battlefield));
            let source = card(&mut s, P0, SCHEMES, Zone::Battlefield);
            let mut r = start(s, id);
            election(&r, id, Some(2));
            withheld(r.state());
            let tail = offer(&r, id).1.additional_cost_queue[1].clone();
            assert_eq!(tail.origin, Origin::Conspire);
            let (mut s, k, _) = simple(Some(2));
            for _ in 0..2 {
                card(&mut s, P0, PIKER, Zone::Battlefield);
            }
            let donor = card(&mut s, P1, SCHEMES, Zone::Battlefield);
            assert_eq!(donor, source);
            let clean = start(s, k);
            admitted(&clean, k, Some(2));
            for matched in [true, false] {
                reject(&clean, |s| {
                    s.objects.get_mut(&donor).unwrap().controller = P0;
                    if matched {
                        pending(s).additional_cost_queue.push(tail.clone());
                    }
                });
            }
            let team = offer(&r, id).1.additional_cost_prompt.unwrap();
            answer(&mut r, usize::from(!first));
            let mut rows = vec![];
            if first {
                let mut eligible = ids.clone();
                eligible.extend(pair);
                picker_for(&r, Some(2), &eligible, false, team);
                pay(&mut r, &ids);
                rows.push(payment_row(team));
            }
            election(&r, id, None);
            withheld(r.state());
            let conspire = offer(&r, id).1.additional_cost_prompt.unwrap();
            answer(&mut r, usize::from(!second));
            if second {
                picker_for(&r, None, &pair, false, conspire);
                pay(&mut r, &pair);
                rows.push(payment_row(conspire));
            }
            let a = finished(&r, id, &[], 3).unwrap();
            assert_eq!(a.context.additional_cost_payments, rows);
            assert_eq!(r.state().objects[&ids[0]].tapped, first);
            for t in pair {
                assert_eq!(r.state().objects[&t].tapped, second);
            }
            assert_eq!(r.state().stack.len(), 1 + usize::from(second));
            copy_trigger(&r, id, second);
        }
    }
}
#[test]
fn controlled_and_hidden() {
    for (name, n, land) in [(CROSS, Some(2), "Mountain"), (DISC, None, "Island")] {
        for mode in 0..3 {
            for i in 0..3 {
                let (mut r, id, seat) = if mode == 2 {
                    let (r, id) = super::kicker::hidden_offer(name);
                    (r, id, P0)
                } else {
                    super::kicker::kicker_with_controller(name, mode == 1)
                };
                let grants = r.state().objects[&id].casting_permissions.clone();
                if mode == 2 {
                    election(&r, id, n);
                    withheld(r.state());
                    assert_eq!(offer(&r, id).1.origin_zone, Zone::Exile);
                } else {
                    admitted(&r, id, n);
                }
                assert_eq!(authorized_submitters(r.state()), [seat]);
                let ids = r
                    .state()
                    .battlefield
                    .iter()
                    .copied()
                    .filter(|k| matches!(r.state().objects[k].name.as_str(), BEARS | FISH | CROW))
                    .collect::<Vec<_>>();
                let action = if i == 2 {
                    GameAction::CancelCast
                } else {
                    GameAction::DecideOptionalCost { index: i }
                };
                for p in r.state().players.iter().map(|p| p.id).collect::<Vec<_>>() {
                    if p != seat {
                        let before = checkpoint(r.state());
                        assert!(apply(r.state_mut(), p, action.clone()).is_err());
                        assert_eq!(checkpoint(r.state()), before);
                    }
                }
                apply(r.state_mut(), seat, action).unwrap();
                if i == 0 {
                    let mut eligible = ids.clone();
                    if mode == 2 && n.is_some() {
                        eligible.push(
                            *r.state()
                                .battlefield
                                .iter()
                                .find(|t| r.state().objects[t].name == "Gonti, Lord of Luxury")
                                .unwrap(),
                        );
                    }
                    picker(&r, n, &eligible, false);
                    let selection = GameAction::SelectCards { cards: ids.clone() };
                    assert_eq!(authorized_submitters(r.state()), [seat]);
                    for other in r.state().players.iter().map(|p| p.id).collect::<Vec<_>>() {
                        if other != seat {
                            let before = checkpoint(r.state());
                            assert!(apply(r.state_mut(), other, selection.clone()).is_err());
                            assert_eq!(checkpoint(r.state()), before);
                        }
                    }
                    apply(r.state_mut(), seat, selection).unwrap();
                }
                if i == 2 {
                    assert_eq!(
                        zone(&r, id),
                        if mode == 2 { Zone::Exile } else { Zone::Hand }
                    );
                    assert_eq!(r.state().objects[&id].casting_permissions, grants);
                    assert_eq!(r.state().objects[&id].face_down, mode == 2);
                } else {
                    ledger(&r, id, n, &ids, i == 0, 3);
                }
                if mode != 2 {
                    for p in [P0, P1] {
                        assert_eq!(
                            r.state()
                                .battlefield
                                .iter()
                                .filter(|k| {
                                    let o = &r.state().objects[k];
                                    o.controller == p && o.name == land && o.tapped
                                })
                                .count(),
                            3 * usize::from(i != 2 && p == P0)
                        );
                    }
                }
            }
        }
    }
}
pub(super) fn record_frames(frames: &mut Value) {
    frames["Teamwork"] = capture(&super::kicker::teamwork_offer().0, P0);
    frames["Conspire"] = capture(&super::kicker::conspire_offer().0, P0);
    for (case, name, budget, power, label) in [
        (2, "Beast Mode", "CG", 1, "TeamworkBeast"),
        (5, "Earth's Mightiest Heroes", "CCCCGG", 5, "TeamworkHeroes"),
        (9, "Heroic Teamwork", "CCW", 3, "TeamworkHeroic"),
    ] {
        let mut b = set_up(case, name, budget, Some(power), false);
        announce(&mut b, case);
        admitted(&b.r, b.id, Some(power));
        frames[label] = capture(&b.r, P0);
    }
    let r = historical_atlantis();
    frames["ModalTap"] = capture(&r, P0);
    let (r, _, _) = super::conspire::wort_board();
    withheld(r.state());
    frames["GrantedTap"] = capture(&r, P0);
    let (r, _, _, _) = plane_board(CROSS, "CCR");
    withheld(r.state());
    frames["CompetingTap"] = capture(&r, P0);
    for (name, n, prefix, label) in [
        (CROSS, Some(2), "Teamwork", "TeamworkCrossover"),
        (DISC, None, "Conspire", "ConspireDiscovery"),
    ] {
        let (s, id, _) = simple(n);
        let mut r = start(s, id);
        admitted(&r, id, n);
        frames[label] = capture(&r, P0);
        r.act(GameAction::CancelCast).unwrap();
        cast(&mut r, id);
        admitted(&r, id, n);
        frames[format!("{prefix}Recast")] = capture(&r, P0);
        for delegated in [false, true] {
            let (r, id, seat) = super::kicker::kicker_with_controller(name, delegated);
            admitted(&r, id, n);
            frames[format!("{prefix}{}", if delegated { "Delegated" } else { "Owner" })] =
                capture(&r, seat);
        }
        let (r, id) = super::kicker::hidden_offer(name);
        election(&r, id, n);
        withheld(r.state());
        frames[format!("{prefix}Hidden")] = capture(&r, P0);
    }
}
const SAVES: &[(u8, &str, &str, Option<u32>)] = &[
    (3, CROSS, "CCR", Some(2)),
    (22, DISC, "CCU", None),
    (15, EVIL, "CCB", Some(4)),
    (16, "We Say Thee Nay!", "CU", Some(2)),
    (18, "Aethertow", "CCCW", None),
    (1, "Atlantis Attacks", "CCCCCUU", Some(4)),
    (6, "Go Nuts!", "G", Some(3)),
    (7, "HULK SMASH!", "CR", Some(4)),
    (10, "Murdock's Crusade", "CW", Some(4)),
    (17, "Widow's Bite", "CB", Some(3)),
    (11, "Quantum Reduction", "CU", Some(2)),
];
fn save_path(case: u8) -> std::path::PathBuf {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    match case {
        3 => root.join("../../client/e2e/teamwork.state.json"),
        22 => root.join("../../client/e2e/conspire.state.json"),
        _ => root.join(format!(
            "tests/integration/choice_presentation/tap-{case:02}.json"
        )),
    }
}
pub(super) fn historical_atlantis() -> GameRunner {
    let r = restore(serde_json::from_slice(&std::fs::read(save_path(1)).unwrap()).unwrap());
    withheld(r.state());
    r
}
#[test]
#[ignore = "refresh historical cast and browser checkpoints"]
fn capture_tap_saves() {
    for &(case, name, budget, n) in SAVES {
        let mut b = set_up(case, name, budget, n, false);
        announce(&mut b, case);
        election(&b.r, b.id, n);
        let raw = checkpoint(b.r.state())["state"].clone();
        assert_eq!(raw["waiting_for"]["type"], "OptionalCostChoice");
        std::fs::write(save_path(case), format!("{raw}\n")).unwrap();
    }
}
#[test]
fn saved_keys() {
    for &(case, name, budget, n) in SAVES {
        let mut b = set_up(case, name, budget, n, false);
        let before = b.r.state().clone();
        let id = b.id;
        let raw: Value = serde_json::from_slice(&std::fs::read(save_path(case)).unwrap()).unwrap();
        assert!(!raw.to_string().contains("choice_presentation"));
        let rebind = |saved| {
            let mut r = restore(saved);
            bind_interaction_authority(r.state_mut(), InteractionSessionId("reload".into()))
                .unwrap();
            r
        };
        if modal(case) || case == 11 {
            for i in 0..3 {
                b.r = rebind(raw.clone());
                b.want.truncate(1);
                election(&b.r, id, n);
                withheld(b.r.state());
                let a = &offer(&b.r, id).1.ability;
                targets(&b.r, a, &b.want);
                if case == 11 {
                    break;
                }
                assert_eq!(a.context.chosen_modes, [0]);
                if i == 2 {
                    let input = cancel_submission(&b.r);
                    b.r.act(GameAction::CancelCast).unwrap();
                    rollback(&b.r, &before, id);
                    announce(&mut b, case);
                    election(&b.r, id, n);
                    stale(&mut b.r, input);
                } else {
                    finish_modal(&mut b, case, n, i == 0, budget.len() as u32);
                }
            }
            continue;
        }
        announce(&mut b, case);
        admitted(&b.r, id, n);
        assert_eq!(
            raw["waiting_for"],
            checkpoint(b.r.state())["state"]["waiting_for"]
        );
        for keyless in [true, false] {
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
                admitted(&twin, id, n);
                let old = choice(&twin, P0)["interaction_id"].clone();
                assert_ne!(old, choice(&b.r, P0)["interaction_id"]);
                if i == 2 {
                    let input = cancel_submission(&twin);
                    twin.act(GameAction::CancelCast).unwrap();
                    rollback(&twin, &before, id);
                    cast(&mut twin, id);
                    if matches!(twin.state().waiting_for, WaitingFor::TargetSelection { .. }) {
                        select(&mut twin, b.want.clone());
                    }
                    admitted(&twin, id, n);
                    assert_ne!(old, choice(&twin, P0)["interaction_id"]);
                    stale(&mut twin, input);
                    continue;
                }
                answer(&mut twin, i);
                if i == 0 {
                    picker(&twin, n, &b.ids, case == 15);
                    pay(&mut twin, &b.ids);
                }
                let want = if case == 15 && i == 0 {
                    vec![TargetRef::Object(b.high.unwrap())]
                } else {
                    b.want.clone()
                };
                if case == 15 {
                    if i == 0 {
                        reservation_at_targets(&twin, b.ids[0]);
                    } else {
                        invalid(
                            &mut twin,
                            GameAction::SelectTargets {
                                targets: vec![TargetRef::Object(b.high.unwrap())],
                            },
                        );
                    }
                    select(&mut twin, want.clone());
                }
                ledger(&twin, id, n, &b.ids, i == 0, budget.len() as u32);
                assert!(twin
                    .state()
                    .stack
                    .iter()
                    .take(before.stack.len())
                    .eq(before.stack.iter()));
                assert!(twin.state().players[0].mana_pool.is_empty());
                if !want.is_empty() {
                    targets(
                        &twin,
                        finished(&twin, id, &[], budget.len() as u32).unwrap(),
                        &want,
                    );
                }
            }
            let mut counted = saved.clone();
            counted["waiting_for"]["data"]["times_kicked"] = json!(1);
            let counted = rebind(counted);
            assert!(matches!(
                counted.state().waiting_for,
                WaitingFor::OptionalCostChoice {
                    times_kicked: 1,
                    ..
                }
            ));
            assert_eq!(
                offer(&counted, id).1.additional_cost_prompt,
                offer(&b.r, id).1.additional_cost_prompt
            );
            withheld(counted.state());
            admitted(&rebind(saved.clone()), id, n);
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
                    p["additional_cost_prompt"]["grant_source"] = json!(b.ids[0]);
                }
                let expected = if keyless {
                    (j >= 3).then(|| offer(&b.r, id).1.additional_cost_prompt.unwrap())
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
                admitted(&rebind(saved.clone()), id, n);
            }
        }
    }
}
