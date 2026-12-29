//! CR 702.166a–d and CR 601.2b: exercise the declaration independently of payment.

use super::buyback::{assert_binary_answers, family_view, pending, project, withheld};
use super::kicker::{
    answer, cast, finished, offer, pay_cards, pool, queue_key, select, zone, BEARS,
};
use super::kicker::{board, start};
use super::offspring::face;
use super::*;
use engine::types::ability::{
    AdditionalCost, AdditionalCostInstanceKey, AdditionalCostInstancePayment as Payment,
    AdditionalCostOrigin as Origin, AdditionalCostRepeatability as Repeat,
};
use engine::types::ability::{
    ChosenTargetSlots, CostPaidObjectRecord, CostPaidObjectSnapshot, KickerVariant::First,
    QuantityExpr, ResolvedAbility,
};
use engine::types::casting_costs::{CostReductionEntry, ReductionProvenance};
use engine::types::game_state::{
    AssistState, CastingVariant, ConvokeMode, DeferredHandDiscardCost, DeferredLifeGainCost,
    DeferredSpellSacrifice, DeferredSpellTap, PendingCast, PrepaidSpellFinalization,
    SpellCostSource,
};
use engine::types::game_state::{
    CostResume, PayCostKind, SpellAlternativeCostElection as Election,
};
use engine::types::keywords::GiftKind;
use engine::types::keywords::{Keyword, ReplicateCost};
use engine::types::mana::parse_mtgjson_mana_cost as price;

const MIRROR: &str = "Beseech the Mirror";

fn question() -> Value {
    json!({"type":"Once","cost":{"type":"Bargain"}})
}

pub(super) fn admitted(r: &GameRunner, id: ObjectId) -> AdditionalCostInstanceKey {
    let key = queue_key(r, id, Origin::Bargain, 0);
    let (cost, p) = offer(r, id);
    assert_eq!((key.origin_ordinal, key.grant_source), (0, None));
    assert_eq!(p.additional_cost_queue.len(), 1);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::OptionalCostChoice {
            gift_kind: None,
            ..
        }
    ));
    let AdditionalCost::Optional {
        cost: operand,
        repeatability: Repeat::Once,
        printed_additional_cost_ordinal: None,
    } = cost
    else {
        panic!()
    };
    assert!(matches!(operand, AbilityCost::Sacrifice(_)));
    assert!(
        !p.additional_cost_decided
            && p.additional_cost_flow.is_none()
            && p.paying_additional_cost.is_none()
            && p.declared_mana_additions.is_empty()
    );
    let ctx = &p.ability.context;
    assert!(
        !ctx.additional_cost_paid
            && ctx.additional_cost_payments.is_empty()
            && ctx.additional_cost_payment_count == 0
    );
    let o = &r.state().objects[&id];
    assert!(
        o.additional_cost_payments.is_empty()
            && o.kickers_paid.is_empty()
            && o.additional_cost_payment_count == 0
    );
    assert_binary_answers(r);
    family_view(r, id, question());
    key
}

pub(super) fn sacrifice(
    r: &mut GameRunner,
    key: AdditionalCostInstanceKey,
    eligible: &[ObjectId],
    chosen: ObjectId,
) {
    let WaitingFor::PayCost {
        player: P0,
        kind: PayCostKind::Sacrifice,
        count: 1,
        min_count: 1,
        choices,
        resume: CostResume::SpellCost { spell, .. },
    } = &r.state().waiting_for
    else {
        panic!("expected sacrifice, got {}", r.waiting_for_kind())
    };
    assert_eq!(choices.len(), eligible.len());
    assert!(eligible
        .iter()
        .all(|id| choices.contains(id) && zone(r, *id) == Zone::Battlefield));
    assert_eq!(spell.paying_additional_cost, Some(key));
    assert_eq!(
        spell
            .ability
            .context
            .additional_cost_payments
            .iter()
            .filter(|p| p.origin == key.origin
                && p.origin_ordinal == key.origin_ordinal
                && p.grant_source == key.grant_source)
            .count(),
        1
    );
    pay_cards(r, &[chosen]);
}

fn ledger(r: &GameRunner, id: ObjectId, paid: bool, spent: u32) {
    let mut row = Payment::new(Origin::Bargain, 1);
    row.objects_paid = 1;
    let o = &r.state().objects[&id];
    assert_eq!(o.additional_cost_payments, &[row][..usize::from(paid)]);
    assert_eq!(o.additional_cost_payment_count, u32::from(paid));
    if let Some(a) = finished(r, id, &[], spent) {
        assert_eq!(a.context.additional_cost_paid, paid);
        assert_eq!(a.context.additional_cost_payment_count, u32::from(paid));
    }
}

fn setup(name: &str, budget: &str) -> (GameScenario, ObjectId, ObjectId) {
    let (mut s, id) = board(name, budget);
    let fodder = card(&mut s, P0, "Memnite", Zone::Battlefield);
    (s, id, fodder)
}
fn mirror() -> (GameRunner, ObjectId, ObjectId) {
    let (s, id, fodder) = setup(MIRROR, "CBBB");
    (start(s, id), id, fodder)
}

fn printed(n: u8, name: &str, budget: &str, discount: u32, count: usize) {
    for i in 0..3 {
        let (mut s, id, fodder) = setup(name, if n == 14 { "" } else { budget });
        let mut targets = vec![];
        let mut lands = vec![];
        match n {
            2 | 3 | 5 | 6 | 13 | 14 | 17 | 21 => {
                let (player, fixture, z) = match n {
                    3 => (P0, BEARS, Zone::Graveyard),
                    5 => (P0, "Forest", Zone::Battlefield),
                    _ => (P1, BEARS, Zone::Battlefield),
                };
                for _ in 0..2 {
                    targets.push(card(&mut s, player, fixture, z));
                }
                if n == 14 {
                    for land in ["Wastes", "Plains"] {
                        lands.push(card(&mut s, P0, land, Zone::Battlefield));
                    }
                }
            }
            12 => {
                targets.push(card(&mut s, P1, "Shock", Zone::Hand));
                card(&mut s, P0, BEARS, Zone::Battlefield);
                card(&mut s, P0, "Opt", Zone::Hand);
                pool(&mut s, P1, "RCCC");
            }
            _ => {}
        }
        let mut r = build(s);
        bind_interaction_authority(r.state_mut(), InteractionSessionId("printed".into())).unwrap();
        if n == 5 {
            for t in &targets {
                r.state_mut().objects.get_mut(t).unwrap().tapped = true;
            }
        }
        if n == 12 {
            r.act(GameAction::PassPriority).unwrap();
            cast(&mut r, targets[0]);
            select(&mut r, vec![TargetRef::Player(P0)]);
            if matches!(
                r.state().waiting_for,
                WaitingFor::Priority { player: P1, .. }
            ) {
                r.act(GameAction::PassPriority).unwrap();
            }
        }
        if n == 14 {
            r.state_mut().active_player = P1;
            r.state_mut().priority_player = P1;
            r.state_mut()
                .set_waiting_for(WaitingFor::Priority { player: P1 });
            r.advance_to_phase(Phase::DeclareAttackers);
            r.declare_attackers(
                &targets
                    .iter()
                    .map(|t| (*t, AttackTarget::Player(P0)))
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            r.act(GameAction::PassPriority).unwrap();
        }
        let expected = targets
            .iter()
            .take(count)
            .copied()
            .map(TargetRef::Object)
            .collect::<Vec<_>>();
        let prefix = r.state().stack.clone();
        let before = r.state().players[0].mana_pool.clone();
        let announce = |r: &mut GameRunner| {
            cast(r, id);
            if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
                select(r, expected.clone());
            }
            if n == 5 {
                let key = queue_key(r, id, Origin::Bargain, 0);
                assert_binary_answers(r);
                let p = offer(r, id).1;
                if p.deferred_target_selection {
                    assert!(p.ability.targets.is_empty());
                    admitted(r, id);
                } else {
                    assert_eq!(p.ability.targets, expected);
                    withheld(r.state());
                }
                return key;
            }
            let key = admitted(r, id);
            let p = offer(r, id).1;
            assert!(!p.deferred_target_selection && !p.keyword_queue_before_targets);
            assert_eq!(p.ability.targets, expected);
            key
        };
        let occurrence = |r: &GameRunner| {
            let filtered = filter_state_for_viewer(r.state(), P0);
            let interaction =
                engine::game::interaction::derive_viewer_interaction(r.state(), &filtered, P0);
            assert_eq!(interaction.opportunities.len(), 1);
            interaction.opportunities[0].interaction_id.clone()
        };
        let key = announce(&mut r);
        if i == 2 {
            let old = occurrence(&r);
            r.act(GameAction::CancelCast).unwrap();
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::Priority { player: P0, .. }
            ));
            assert_eq!(r.state().stack, prefix);
            assert_eq!(zone(&r, id), Zone::Hand);
            assert_eq!(zone(&r, fodder), Zone::Battlefield);
            assert_eq!(r.state().players[0].mana_pool, before);
            assert!(
                r.state().pending_cast.is_none()
                    && r.state().objects[&id].additional_cost_payments.is_empty()
            );
            announce(&mut r);
            assert_ne!(occurrence(&r), old);
            continue;
        }
        answer(&mut r, i);
        if i == 0 {
            if n == 5 && matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
                select(&mut r, expected.clone());
            }
            sacrifice(&mut r, key, &[fodder], fodder);
            if n == 5 && matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
                select(&mut r, expected.clone());
            }
        }
        if n == 17 {
            r.act(GameAction::ChooseX { value: 2 }).unwrap();
        }
        let spent = budget.len() as u32 - if i == 0 { discount } else { 0 };
        ledger(&r, id, i == 0, spent);
        let ability = finished(&r, id, &[], spent);
        if n == 5 {
            if i == 0 {
                assert_eq!(ability.unwrap().targets, expected);
            } else {
                assert_eq!(zone(&r, fodder), Zone::Battlefield);
                assert!(!ability.unwrap().context.additional_cost_paid);
            }
        } else if let Some(a) = ability {
            assert_eq!(a.targets, expected);
            if n == 17 {
                assert_eq!(a.chosen_x, Some(2));
            }
        }
        assert_eq!(
            zone(&r, fodder),
            if i == 0 {
                Zone::Graveyard
            } else {
                Zone::Battlefield
            }
        );
        assert_eq!(
            r.state().players[0].mana_pool.total(),
            budget.len() - spent as usize
        );
        assert!(lands.iter().all(|l| r.state().objects[l].tapped));
        assert_eq!(r.state().players[0].life, 20);
        assert_eq!(r.state().players[1].life, 20);
        if n == 12 {
            assert_eq!(r.state().stack[0].source_id, targets[0]);
        }
    }
}
#[test]
fn printed_01() {
    printed(1, "Agatha's Champion", "CCCCG", 0, 1);
}
#[test]
fn printed_02() {
    printed(2, "Archon's Glory", "W", 0, 1);
}
#[test]
fn printed_03() {
    for count in [0, 1, 2] {
        printed(3, "Back for Seconds", "CCB", 0, count);
    }
}
#[test]
fn printed_04() {
    printed(4, "Beseech the Mirror", "CBBB", 0, 1);
}
#[test]
fn printed_05() {
    printed(5, "Brave the Wilds", "G", 0, 1);
}
#[test]
fn printed_06() {
    printed(6, "Candy Grapple", "CB", 0, 1);
}
#[test]
fn printed_07() {
    printed(7, "Diminisher Witch", "CCU", 0, 1);
}
#[test]
fn printed_08() {
    printed(8, "Dunbarrow Revivalist", "CB", 0, 1);
}
#[test]
fn printed_09() {
    printed(9, "Farsight Ritual", "CCUU", 0, 1);
}
#[test]
fn printed_10() {
    printed(10, "Hamlet Glutton", "CCCCCGG", 2, 1);
}
#[test]
fn printed_11() {
    printed(11, "High Fae Negotiator", "CCCBB", 0, 1);
}
#[test]
fn printed_12() {
    printed(12, "Ice Out", "CUU", 1, 1);
}
#[test]
fn printed_13() {
    printed(13, "Johann's Stopgap", "CCCU", 2, 1);
}
#[test]
fn printed_14() {
    printed(14, "Kellan's Lightblades", "CW", 0, 1);
}
#[test]
fn printed_15() {
    printed(15, "Realm-Scorcher Hellkite", "CCCCRR", 0, 1);
}
#[test]
fn printed_16() {
    printed(16, "Rowan's Grim Search", "CCB", 0, 1);
}
#[test]
fn printed_17() {
    printed(17, "Stonesplitter Bolt", "CCR", 0, 1);
}
#[test]
fn printed_18() {
    printed(18, "Talion's Throneguard", "CCUU", 0, 1);
}
#[test]
fn printed_19() {
    printed(19, "Tenacious Tomeseeker", "CCU", 0, 1);
}
#[test]
fn printed_20() {
    printed(20, "Thunderous Debut", "CCCCCCGG", 0, 1);
}
#[test]
fn printed_21() {
    printed(21, "Torch the Tower", "R", 0, 1);
}
#[test]
fn printed_22() {
    printed(22, "Troublemaker Ouphe", "CG", 0, 1);
}

#[track_caller]
fn reject(r: &GameRunner, edit: impl FnOnce(&mut GameState)) {
    reject_family(r, &question(), edit)
}
#[track_caller]
fn reject_family(r: &GameRunner, family: &Value, edit: impl FnOnce(&mut GameState)) {
    let before = checkpoint(r.state());
    let good = choice(r, P0);
    assert_eq!(&good["question"]["family"], family);
    assert_binary_answers(r);
    let mut bad = r.state().clone();
    edit(&mut bad);
    assert_ne!(checkpoint(&bad), before);
    withheld(&bad);
    assert_binary_answers(r);
    assert_eq!(choice(r, P0), good);
    assert_eq!(checkpoint(r.state()), before);
}

#[test]
fn declaring_instruction() {
    let (mut s, id, _) = setup("Johann's Stopgap", "CCCU");
    let bear = card(&mut s, P1, BEARS, Zone::Battlefield);
    let mut r = start(s, id);
    select(&mut r, vec![TargetRef::Object(bear)]);
    admitted(&r, id);
    let original = choice(&r, P0);
    let swap = |a: &mut ResolvedAbility| {
        let draw = a.sub_ability.as_mut().unwrap();
        std::mem::swap(&mut a.targets, &mut draw.targets);
        std::mem::swap(&mut a.target_pins, &mut draw.target_pins);
        std::mem::swap(&mut a.chosen_target_slots, &mut draw.chosen_target_slots);
    };
    let a = &mut pending(r.state_mut()).ability;
    assert_eq!(a.targets, [TargetRef::Object(bear)]);
    assert!(a.sub_ability.as_ref().unwrap().targets.is_empty());
    let original_slots = a.sub_ability.as_ref().unwrap().chosen_target_slots.clone();
    a.sub_ability.as_mut().unwrap().chosen_target_slots = ChosenTargetSlots::Recorded(vec![]);
    swap(a);
    withheld(r.state());
    let a = &mut pending(r.state_mut()).ability;
    swap(a);
    a.sub_ability.as_mut().unwrap().chosen_target_slots = original_slots;
    assert_eq!(choice(&r, P0), original);
}

#[test]
fn optional_zero_route() {
    let (mut s, id, _) = setup("Back for Seconds", "CCB");
    for _ in 0..2 {
        card(&mut s, P0, BEARS, Zone::Graveyard);
    }
    let mut r = start(s, id);
    select(&mut r, vec![]);
    admitted(&r, id);
    assert!(offer(&r, id).1.ability.targets.is_empty());
    reject(&r, |s| {
        let p = pending(s);
        p.deferred_target_selection = true;
        p.keyword_queue_before_targets = true;
    });
}

#[test]
fn pinned_illegal_target() {
    let (mut s, id, _) = setup("Archon's Glory", "W");
    let bear = card(&mut s, P1, BEARS, Zone::Battlefield);
    let land = card(&mut s, P1, "Forest", Zone::Battlefield);
    let mut r = start(s, id);
    select(&mut r, vec![TargetRef::Object(bear)]);
    admitted(&r, id);
    reject(&r, |s| {
        let a = &mut pending(s).ability;
        a.targets[0] = TargetRef::Object(land);
        a.announce_target_pins(r.state());
        assert!(a.target_occurrence_is_current(0, r.state()));
    });
}

#[test]
fn ordinary_slots() {
    for (name, budget, count) in [
        ("Archon's Glory", "W", 1),
        ("Back for Seconds", "CCB", 2),
        ("Torch the Tower", "R", 1),
        ("Stonesplitter Bolt", "CCR", 1),
    ] {
        let (mut s, id, fodder) = setup(name, budget);
        let grave = count == 2;
        let ts = [0, 1].map(|_| {
            card(
                &mut s,
                if grave { P0 } else { P1 },
                BEARS,
                if grave {
                    Zone::Graveyard
                } else {
                    Zone::Battlefield
                },
            )
        });
        let mut r = start(s, id);
        select(
            &mut r,
            ts[..count].iter().copied().map(TargetRef::Object).collect(),
        );
        admitted(&r, id);
        for i in 0..count {
            for j in 0..7 {
                reject(&r, |s| {
                    let a = &mut pending(s).ability;
                    match j {
                        0 => a.target_pins.clear(),
                        1 => a.target_pins[i] = None,
                        2 => a.target_pins[i].as_mut().unwrap().incarnation += 1,
                        3 => a.target_pins[i].as_mut().unwrap().object_id = fodder,
                        4 => a.targets[i] = TargetRef::Object(ObjectId(0)),
                        5 => a.chosen_target_slots = ChosenTargetSlots::Recorded(vec![i, i]),
                        _ => {
                            a.chosen_target_slots =
                                ChosenTargetSlots::Recorded((0..=count).collect())
                        }
                    }
                });
            }
        }
        if !grave {
            reject(&r, |s| {
                let a = &mut pending(s).ability;
                a.targets.clear();
                a.target_pins.clear();
                a.chosen_target_slots = ChosenTargetSlots::Recorded(vec![]);
            });
        }
        if let Some(child) = offer(&r, id).1.ability.sub_ability.as_ref() {
            assert!(child.targets.is_empty());
            reject(&r, |s| {
                pending(s)
                    .ability
                    .sub_ability
                    .as_mut()
                    .unwrap()
                    .targets
                    .push(TargetRef::Object(fodder))
            });
        }
        if grave {
            reject(&r, |s| {
                let a = &mut pending(s).ability;
                a.targets[1] = a.targets[0].clone();
                a.target_pins[1] = a.target_pins[0];
            });
        }
        for (defer, early) in [(true, false), (false, true), (true, true)] {
            reject(&r, |s| {
                let p = pending(s);
                p.deferred_target_selection = defer;
                p.keyword_queue_before_targets = early;
            });
        }
    }
}

#[test]
fn conditional_land_boundary() {
    // A single legal land also exercises automatic assignment.
    let (mut s, id, food) = setup("Brave the Wilds", "G");
    let land = card(&mut s, P0, "Forest", Zone::Battlefield);
    let mut r = build(s);
    r.state_mut().objects.get_mut(&land).unwrap().tapped = true;
    bind_interaction_authority(r.state_mut(), InteractionSessionId("conditional".into())).unwrap();
    cast(&mut r, id);
    super::kicker::target_if_needed(&mut r, land);
    let key = queue_key(&r, id, Origin::Bargain, 0);
    assert_binary_answers(&r);
    if offer(&r, id).1.deferred_target_selection {
        admitted(&r, id);
    } else {
        withheld(r.state());
    }
    let mut declined = GameRunner::from_state(r.state().clone());
    answer(&mut declined, 1);
    ledger(&declined, id, false, 1);
    assert_eq!(zone(&declined, food), Zone::Battlefield);
    answer(&mut r, 0);
    super::kicker::target_if_needed(&mut r, land);
    sacrifice(&mut r, key, &[food], food);
    super::kicker::target_if_needed(&mut r, land);
    ledger(&r, id, true, 1);
    assert_eq!(
        finished(&r, id, &[], 1).unwrap().targets,
        [TargetRef::Object(land)]
    );

    for fodder in [false, true] {
        let (mut s, id) = board("Brave the Wilds", "G");
        if fodder {
            card(&mut s, P0, "Memnite", Zone::Battlefield);
        }
        let mut r = build(s);
        assert!(!r
            .state()
            .battlefield
            .iter()
            .any(|k| r.state().objects[k].name == "Forest"));
        let result = r.act(GameAction::CastSpell {
            object_id: id,
            card_id: r.state().objects[&id].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        });
        match result {
            Err(error) => {
                assert!(
                    error.to_string().contains("No legal targets available"),
                    "{error}"
                );
                assert_eq!(zone(&r, id), Zone::Hand);
                assert!(r.state().stack.is_empty());
                assert_eq!(r.state().players[0].mana_pool.total(), 1);
            }
            Ok(_) => {
                if matches!(r.state().waiting_for, WaitingFor::OptionalCostChoice { .. }) {
                    assert!(fodder);
                    queue_key(&r, id, Origin::Bargain, 0);
                    answer(&mut r, 1);
                }
                ledger(&r, id, false, 1);
                assert!(finished(&r, id, &[], 1).unwrap().targets.is_empty());
            }
        }
    }
}

#[test]
fn live_offer_and_announcement_identity() {
    let (r, id, bear) = mirror();
    admitted(&r, id);
    announcement_faults(&r, id, bear, &question());
}
pub(super) fn announcement_faults(r: &GameRunner, id: ObjectId, bear: ObjectId, family: &Value) {
    super::buyback::check_announcement(r, id, bear);
    let (s, k) = board("Pouncing Kavu", "CCCRR");
    let kr = start(s, k);
    for i in 0..15 {
        reject_family(r, family, |s| {
            let WaitingFor::OptionalCostChoice {
                player,
                pending_cast: p,
                ..
            } = &mut s.waiting_for
            else {
                panic!()
            };
            match i {
                0 => *player = P1,
                1 => p.card_id.0 ^= 1,
                2 => p.origin_zone = Zone::Library,
                3 => p.ability.source_id = bear,
                4 => p.ability.controller = P1,
                5 => p.activation_ability_index = Some(0),
                6 => p.alternative_cost_election = Election::Offered,
                7 => p.alternative_cost_election = Election::Legacy,
                8 => p.additional_cost_source = SpellCostSource::Emerge,
                9 => p.additional_cost_flow = Some(offer(&kr, k).0.clone()),
                10 => p.paying_additional_cost = p.additional_cost_prompt,
                11 => p.deferred_target_selection ^= true,
                12 => p.keyword_queue_before_targets ^= true,
                13 => {
                    p.deferred_target_selection ^= true;
                    p.keyword_queue_before_targets ^= true;
                }
                _ => p.ability.targets.push(TargetRef::Object(bear)),
            }
        });
    }
    for i in 0..8 {
        reject_family(r, family, |s| {
            let o = s.objects.get_mut(&id).unwrap();
            match i {
                0 => o.is_copy = true,
                1 => o.is_token = true,
                2 => o.face_down = true,
                3 => {
                    o.layer1_copy_effect = Some(engine::types::ability::CopyEffectInstanceRef {
                        continuous_effect_id: 1,
                        modification_index: 0,
                    })
                }
                4 => o.printed_ref = None,
                5 => o.base_printed_ref = None,
                6 => o.base_printed_ref.as_mut().unwrap().face_name.clear(),
                _ => o.name.clear(),
            }
        });
    }
    let mut no_db = r.state().clone();
    no_db.card_db = None;
    withheld(&no_db);
    for i in 0..6 {
        reject_family(r, family, |s| {
            let WaitingFor::OptionalCostChoice {
                origin,
                times_kicked,
                gift_kind,
                pending_cast: p,
                ..
            } = &mut s.waiting_for
            else {
                panic!()
            };
            match i {
                0 => *origin = Origin::Offspring,
                1 => *gift_kind = Some(GiftKind::Card),
                2 => *times_kicked = 1,
                3 => p.object_id = bear,
                4 => p.additional_cost_decided = true,
                _ => p.additional_cost_source = SpellCostSource::Offering,
            }
        });
    }
}

fn life(value: i32) -> AbilityCost {
    AbilityCost::PayLife {
        amount: QuantityExpr::Fixed { value },
    }
}

#[test]
fn prior_records_and_no_other_obligation() {
    let (mut s, id, bear) = setup(MIRROR, "CCBBB");
    card(&mut s, P0, "Memnite", Zone::Battlefield);
    let r = start(s, id);
    admitted(&r, id);
    debt_faults(&r, id, bear, &question());
}
pub(super) fn debt_faults(r: &GameRunner, id: ObjectId, bear: ObjectId, family: &Value) {
    let edit = |f: fn(&mut PendingCast)| reject_family(r, family, |s| f(pending(s)));
    edit(|p| p.ability.context.additional_cost_paid = true);
    edit(|p| p.ability.context.additional_cost_payment_count = 1);
    edit(|p| {
        p.ability
            .context
            .additional_cost_payments
            .push(Payment::new(Origin::Bargain, 1))
    });
    edit(|p| p.declared_mana_additions.push(price("{1}")));
    edit(|p| p.declared_mana_additions.push(price("{0}")));
    for row in [
        Payment::new(Origin::Bargain, 0),
        Payment::new(Origin::Casualty, 1),
    ] {
        reject_family(r, family, |s| {
            pending(s)
                .ability
                .context
                .additional_cost_payments
                .push(row.clone())
        });
        reject_family(r, family, |s| {
            s.objects
                .get_mut(&id)
                .unwrap()
                .additional_cost_payments
                .push(row.clone())
        });
    }
    edit(|p| p.deferred_discard_origin = Origin::Printed);
    edit(|p| p.assist_state = AssistState::Offered);
    edit(|p| p.pinned_pool_units.push(engine::types::mana::ManaPipId(1)));
    edit(|p| p.chosen_modes.push(0));
    edit(|p| p.deferred_modal_choice = Some(Box::default()));
    edit(|p| p.ability.context.chosen_modes.push(0));
    edit(|p| p.ability.context.gift_recipient = Some(P1));
    edit(|p| p.ability.context.alternative_mana_cost_paid = true);
    reject_family(r, family, |s| {
        pending(s)
            .deferred_tapped_permanents
            .push(DeferredSpellTap {
                object_ids: vec![bear],
                cost: AbilityCost::Tap,
                replicate_ordinal: None,
            })
    });
    reject_family(r, family, |s| {
        pending(s).blight_in_flight = Some(ObjectIncarnationRef::of(bear, 0))
    });
    reject_family(r, family, |s| pending(s).convoked_creatures.push(bear));
    reject_family(r, family, |s| pending(s).delved_cards.push(bear));
    edit(|p| p.unpaid_replicate_energy = 1);
    edit(|p| p.ability.context.kickers_paid.push(First));
    edit(|p| p.additional_cost_decided = true);
    edit(|p| p.prepaid_actual_mana_spent = Some(1));
    edit(|p| p.declared_kickers_to_pay.push(First));
    edit(|p| p.additional_cost_payment_mode = Some(ConvokeMode::Convoke));
    edit(|p| p.object_cost_origin = Origin::Printed);
    edit(|p| p.deferred_required_additional_cost = Some(life(3)));
    edit(|p| {
        p.accepted_cost_reductions.push(CostReductionEntry {
            amount: price("{R}"),
            multiplier: 1,
            reach: Default::default(),
            provenance: ReductionProvenance::Defiler,
            display_name: "Defiler".into(),
            minimum_mana: 0,
        })
    });
    edit(|p| p.cost_reduction_election = Some(Default::default()));
    reject_family(r, family, |s| {
        pending(s)
            .deferred_sacrificed_permanents
            .push(DeferredSpellSacrifice::Selected {
                object_id: bear,
                filter: TargetFilter::Typed(TypedFilter::creature()),
                instance: None,
                payment_start: None,
                origin: Origin::Other,
                completed_action: None,
            })
    });
    edit(|p| p.deferred_hand_discard_cost = Some(DeferredHandDiscardCost::Random { count: 1 }));
    edit(|p| p.deferred_hand_discard_cost = Some(DeferredHandDiscardCost::WholeHand));
    edit(|p| {
        p.deferred_life_gain_cost = Some(DeferredLifeGainCost::Owed {
            recipients: vec![P1],
            amount: 3,
            staged: Default::default(),
            paused_on: None,
        })
    });
    edit(|p| {
        p.prepaid_finalization = Some(Box::new(PrepaidSpellFinalization {
            phyrexian_choices: None,
            pre_payment_checks: None,
        }))
    });
    let obj = &r.state().objects[&bear];
    let snap = CostPaidObjectSnapshot::capture(obj, obj.snapshot_for_mana_spent());
    reject_family(r, family, |s| {
        pending(s).ability.cost_paid_object = Some(snap.clone())
    });
    reject_family(r, family, |s| {
        pending(s)
            .ability
            .cost_paid_objects
            .push(CostPaidObjectRecord::Captured(snap.clone()))
    });
    reject_family(r, family, |s| {
        s.objects.get_mut(&id).unwrap().cast_cost_paid_object = Some(snap)
    });
    reject_family(r, family, |s| {
        s.objects
            .get_mut(&id)
            .unwrap()
            .additional_cost_payment_count = 2
    });
    reject_family(r, family, |s| {
        s.objects.get_mut(&id).unwrap().additional_cost_payments =
            vec![Payment::new(Origin::Bargain, 1); 2]
    });
    reject_family(r, family, |s| {
        s.objects.get_mut(&id).unwrap().kickers_paid.push(First)
    });
    reject_family(r, family, |s| {
        s.objects.get_mut(&id).unwrap().gift_recipient = Some(P1)
    });
}
#[test]
fn as_foretold() {
    use engine::types::counter::CounterType;
    for accept in [true, false] {
        let (mut s, id, fodder) = setup(MIRROR, "CBBB");
        let source = card(&mut s, P0, "As Foretold", Zone::Battlefield);
        s.with_counter(source, CounterType::Time, 4);
        let mut r = start(s, id);
        assert_eq!(offer(&r, id).1.alt_cost_grant_source, Some(source));
        answer(&mut r, usize::from(!accept));
        admitted(&r, id);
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
        assert!(!r.state().alt_cost_grant_permissions_used.contains(&source));
        answer(&mut r, 1);
        ledger(&r, id, false, if accept { 0 } else { 4 });
        assert_eq!(
            r.state().alt_cost_grant_permissions_used.contains(&source),
            accept
        );
    }
}

#[test]
fn replay_bounds() {
    let (mut s, id, fodder) = setup(MIRROR, "CBBBCCCC");
    card(&mut s, P0, "Swamp", Zone::Battlefield);
    let r = start(s, id);
    admitted(&r, id);
    for base in [
        None,
        Some(ManaCost::NoCost),
        Some(price("{2}{B}{B}{B}")),
        Some(price("{2}{B}{B}")),
        Some(ManaCost::SelfManaCost),
    ] {
        reject(&r, |s| pending(s).base_cost = base);
    }
    reject(&r, |s| {
        pending(s).declared_mana_additions.push(ManaCost::Cost {
            generic: u32::MAX,
            shards: vec![],
        })
    });
    for (a, b) in [
        (Some(fodder), None),
        (None, Some(fodder)),
        (Some(fodder), Some(fodder)),
    ] {
        reject(&r, |s| {
            let p = pending(s);
            p.alt_cost_grant_source = a;
            p.ability.context.alt_cost_grant_source = b;
        });
    }
}
#[test]
fn paid_and_free() {
    use engine::types::statics::CastFrequency;
    let (mut s, id, fodder) = setup(MIRROR, "CBBBCCCC");
    let source = card(&mut s, P0, "Omniscience", Zone::Battlefield);
    let menu = start(s, id);
    let WaitingFor::CastingVariantChoice { options, .. } = &menu.state().waiting_for else {
        panic!()
    };
    for (variant, base, swap, spent) in [
        (
            CastingVariant::Normal,
            price("{1}{B}{B}{B}"),
            ManaCost::NoCost,
            4,
        ),
        (
            CastingVariant::HandPermission {
                source,
                frequency: CastFrequency::Unlimited,
            },
            ManaCost::NoCost,
            price("{1}{B}{B}{B}"),
            0,
        ),
    ] {
        let index = options.iter().position(|o| o.variant == variant).unwrap();
        for i in [0, 1] {
            let mut r = GameRunner::from_state(menu.state().clone());
            r.act(GameAction::ChooseCastingVariant { index }).unwrap();
            let key = admitted(&r, id);
            assert_eq!(offer(&r, id).1.base_cost.as_ref(), Some(&base));
            for forged in [Some(swap.clone()), None, Some(price("{2}{B}{B}{B}"))] {
                reject(&r, |s| pending(s).base_cost = forged);
            }
            answer(&mut r, i);
            if i == 0 {
                sacrifice(&mut r, key, &[source, fodder], fodder);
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
        let id = card(&mut s, P0, MIRROR, Zone::Library);
        let source = card(&mut s, P0, "Bolas's Citadel", Zone::Battlefield);
        let fodder = card(&mut s, P0, "Memnite", Zone::Battlefield);
        let mut r = start(s, id);
        let key = admitted(&r, id);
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
        assert_eq!(p.deferred_required_additional_cost, Some(life(4)));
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
                    8 => p.base_cost = Some(price("{1}{B}{B}{B}")),
                    _ => {
                        p.alt_cost_grant_source = Some(source);
                        c.alt_cost_grant_source = Some(source);
                    }
                }
            });
        }
        answer(&mut r, i);
        if i == 0 {
            sacrifice(&mut r, key, &[source, fodder], fodder);
        }
        ledger(&r, id, i == 0, 0);
        assert_eq!(r.state().players[0].life, 16);
        assert_eq!(zone(&r, source), Zone::Battlefield);
    }
}

fn ice() -> (GameRunner, ObjectId, ObjectId) {
    let (mut s, id, fodder) = setup("Ice Out", "CUU");
    let shock = card(&mut s, P1, "Shock", Zone::Hand);
    pool(&mut s, P1, "RCCC");
    let mut r = build(s);
    bind_interaction_authority(r.state_mut(), InteractionSessionId("ice".into())).unwrap();
    r.act(GameAction::PassPriority).unwrap();
    cast(&mut r, shock);
    select(&mut r, vec![TargetRef::Player(P0)]);
    if matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P1, .. }
    ) {
        r.act(GameAction::PassPriority).unwrap();
    }
    cast(&mut r, id);
    super::kicker::target_if_needed(&mut r, shock);
    (r, id, fodder)
}
#[test]
fn unbargained_preview() {
    for i in [0, 1] {
        let (mut r, id, fodder) = ice();
        let key = admitted(&r, id);
        assert_eq!(offer(&r, id).1.base_cost, Some(price("{1}{U}{U}")));
        for n in [0, 1] {
            reject(&r, |s| {
                s.players[0].mana_pool.remove_at(n).unwrap();
            });
        }
        answer(&mut r, i);
        if i == 0 {
            sacrifice(&mut r, key, &[fodder], fodder);
        }
        ledger(&r, id, i == 0, 2 + i as u32);
        assert_eq!(r.state().players[0].mana_pool.total(), 1 - i);
    }
}

#[test]
fn skips_unpayable() {
    let (r, id, fodder) = mirror();
    admitted(&r, id);
    reject(&r, |s| s.objects.get_mut(&fodder).unwrap().controller = P1);
    for extra in [None, Some((P1, "Memnite")), Some((P0, BEARS))] {
        let (mut s, id) = board(MIRROR, "CBBB");
        let other = extra.map(|(p, name)| card(&mut s, p, name, Zone::Battlefield));
        let r = start(s, id);
        ledger(&r, id, false, 4);
        if let Some(o) = other {
            assert_eq!(zone(&r, o), Zone::Battlefield);
        }
    }
}

#[test]
fn granted_prefix() {
    for repeat in [false, true] {
        for i in 0..3 {
            let (mut s, id, fodder) = setup("Johann's Stopgap", "CCCCCCCCCUUU");
            card(&mut s, P0, "Djinn Illuminatus", Zone::Battlefield);
            let bear = card(&mut s, P1, BEARS, Zone::Battlefield);
            let mut r = start(s, id);
            let mana = price("{3}{U}");
            let (cost, p) = offer(&r, id);
            assert_eq!(
                cost,
                &AdditionalCost::Optional {
                    cost: AbilityCost::Mana { cost: mana.clone() },
                    repeatability: Repeat::Repeatable,
                    printed_additional_cost_ordinal: None
                }
            );
            assert_eq!(
                p.additional_cost_queue
                    .iter()
                    .map(|h| h.origin)
                    .collect::<Vec<_>>(),
                [Origin::Replicate, Origin::Bargain]
            );
            withheld(r.state());
            if repeat {
                answer(&mut r, 0);
                assert_eq!(offer(&r, id).1.declared_mana_additions, [mana]);
            }
            answer(&mut r, 1);
            let key = queue_key(&r, id, Origin::Bargain, 0);
            let p = offer(&r, id).1;
            assert!(
                p.deferred_target_selection
                    && p.keyword_queue_before_targets
                    && p.ability.targets.is_empty()
            );
            if repeat {
                withheld(r.state());
                assert_binary_answers(&r);
            } else {
                admitted(&r, id);
                for (a, b) in [(false, false), (true, false), (false, true)] {
                    reject(&r, |s| {
                        let p = pending(s);
                        p.deferred_target_selection = a;
                        p.keyword_queue_before_targets = b;
                    });
                }
                for child in [false, true] {
                    reject(&r, |s| {
                        let root = &mut pending(s).ability;
                        let a = if child {
                            root.sub_ability.as_deref_mut().unwrap()
                        } else {
                            root
                        };
                        a.targets.push(TargetRef::Object(bear));
                        a.chosen_target_slots = ChosenTargetSlots::Recorded(vec![0]);
                        a.announce_target_pins(r.state());
                        assert!(a.target_occurrence_is_current(0, r.state()));
                    });
                }
            }
            if i == 2 {
                r.act(GameAction::CancelCast).unwrap();
                assert_eq!(zone(&r, id), Zone::Hand);
                assert_eq!(r.state().players[0].mana_pool.total(), 12);
                continue;
            }
            answer(&mut r, i);
            if matches!(r.state().waiting_for, WaitingFor::PayCost { .. }) {
                sacrifice(&mut r, key, &[fodder], fodder);
            }
            select(&mut r, vec![TargetRef::Object(bear)]);
            if matches!(r.state().waiting_for, WaitingFor::PayCost { .. }) {
                sacrifice(&mut r, key, &[fodder], fodder);
            }
            let spent = if repeat { 4 } else { 0 } + if i == 0 { 2 } else { 4 };
            let a = finished(&r, id, &[], spent).unwrap();
            assert_eq!(a.targets, [TargetRef::Object(bear)]);
            assert_eq!(r.state().players[0].mana_pool.total(), 12 - spent as usize);
            let mut rows = vec![Payment::new(Origin::Replicate, 1); usize::from(repeat)];
            if i == 0 {
                let mut row = Payment::new(Origin::Bargain, 1);
                row.objects_paid = 1;
                rows.push(row);
            }
            assert_eq!(a.context.additional_cost_payments, rows);
            assert!(r.state().objects[&id]
                .cast_spell_keywords
                .contains(&Keyword::Replicate(ReplicateCost::Mana(
                    ManaCost::SelfManaCost
                ))));
        }
    }
}
#[test]
fn resolution_bargain() {
    use engine::types::actions::CastChoice;
    use engine::types::game_state::CastOfferKind;

    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let ogre = card(&mut s, P0, "Ogre Battlecaster", Zone::Battlefield);
    let fodder = card(&mut s, P0, "Memnite", Zone::Battlefield);
    let id = card(&mut s, P0, MIRROR, Zone::Graveyard);
    for name in ["Mountain", "Mountain", "Swamp", "Swamp", "Swamp", "Plains"] {
        card(&mut s, P0, name, Zone::Battlefield);
    }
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
    assert_eq!(p.base_cost, Some(price("{1}{B}{B}{B}{R}{R}")));
    let key = queue_key(&r, id, Origin::Bargain, 0);
    withheld(r.state());
    assert_binary_answers(&r);
    let mut bad = r.state().clone();
    pending(&mut bad).base_cost = Some(price("{1}{B}{B}{B}"));
    withheld(&bad);
    for i in [0, 1] {
        let mut branch = GameRunner::from_state(r.state().clone());
        answer(&mut branch, i);
        if i == 0 {
            sacrifice(&mut branch, key, &[fodder], fodder);
        }
    }
    let (clean, id, _) = mirror();
    admitted(&clean, id);
}
#[test]
fn canonical_operand_and_synchronized_operand() {
    let (r, id, _) = mirror();
    admitted(&r, id);
    let clean = json!(offer(&r, id).0);
    let mut changes = vec![];
    for i in 0..3 {
        for j in 0..4 {
            let mut v = clean.clone();
            let fs = v["data"]["cost"]["target"]["filters"]
                .as_array_mut()
                .unwrap();
            match j {
                0 => {
                    fs.remove(i);
                }
                1 => fs.push(fs[i].clone()),
                2 => fs[i]["controller"] = json!(ControllerRef::You),
                _ => fs[i]["controller"] = json!(ControllerRef::Opponent),
            }
            changes.push(v);
        }
    }
    for j in 0..12 {
        let mut v = clean.clone();
        let cost = &mut v["data"]["cost"];
        let fs = &mut cost["target"]["filters"];
        match j {
            0 | 1 => cost["count"] = json!(j * 2),
            2 => fs
                .as_array_mut()
                .unwrap()
                .push(json!(TargetFilter::Typed(TypedFilter::creature()))),
            3 => fs.as_array_mut().unwrap().swap(0, 1),
            4 => fs[2]["properties"] = json!([]),
            5 => fs[2]["type_filters"] = json!(["Creature"]),
            6 => fs[0]["properties"] = fs[2]["properties"].clone(),
            7 => cost["target"] = fs[0].clone(),
            8 => cost["target"] = json!(TargetFilter::Typed(TypedFilter::permanent())),
            9 => *cost = json!(life(1)),
            10 => v["data"]["printed_additional_cost_ordinal"] = json!(0),
            _ => v["data"]["repeatable"] = json!(true),
        }
        changes.push(v);
    }
    for edited in changes {
        let forged: AdditionalCost = serde_json::from_value(edited).unwrap();
        assert_ne!(&forged, offer(&r, id).0);
        for mask in [1, 2, 4, 8, 15] {
            let mut bad = r.state().clone();
            let WaitingFor::OptionalCostChoice {
                cost,
                pending_cast: p,
                ..
            } = &mut bad.waiting_for
            else {
                panic!()
            };
            if mask & 1 != 0 {
                *cost = forged.clone();
            }
            if mask & 2 != 0 {
                p.additional_cost_queue[0].cost = forged.clone();
            }
            if mask & 4 != 0 {
                bad.objects.get_mut(&id).unwrap().additional_cost = Some(forged.clone());
            }
            if mask & 8 != 0 {
                let mut f = face(&bad, id).clone();
                f.additional_cost = Some(forged.clone());
                crate::support::install_synthetic_card_db(&mut bad, &[f]);
                assert_eq!(face(&bad, id).additional_cost.as_ref(), Some(&forged));
            }
            withheld(&bad);
            assert_eq!(choice(&r, P0)["question"]["family"], question());
        }
    }
}

#[test]
fn printed_tiers() {
    let (r, id, _) = mirror();
    admitted(&r, id);
    for keywords in [vec![], vec![Keyword::Bargain; 2]] {
        let mut bad = r.state().clone();
        let mut f = face(&bad, id).clone();
        f.keywords.clone_from(&keywords);
        crate::support::install_synthetic_card_db(&mut bad, &[f]);
        assert_eq!(face(&bad, id).keywords, keywords);
        withheld(&bad);
        reject(&r, |s| {
            s.objects
                .get_mut(&id)
                .unwrap()
                .base_keywords
                .clone_from(&keywords)
        });
        reject(&r, |s| {
            s.objects
                .get_mut(&id)
                .unwrap()
                .keywords
                .clone_from(&keywords)
        });
        let mut filtered = filter_state_for_viewer(r.state(), P0);
        filtered.objects.get_mut(&id).unwrap().keywords = keywords;
        assert!(project(r.state(), &filtered, P0).is_null());
        admitted(&r, id);
    }
}

#[test]
fn queue_identity_and_disclosed_wait() {
    let (r, id, fodder) = mirror();
    admitted(&r, id);
    super::buyback::check_filtered(&r, id, Keyword::Flying);
    let (donor, other, ..) = super::kicker::teamwork_offer();
    let tail = offer(&donor, other).1.additional_cost_queue[0].clone();
    for j in 0..14 {
        let edit = |s: &mut GameState| {
            let p = pending(s);
            let q = &mut p.additional_cost_queue;
            let key = p.additional_cost_prompt.as_mut().unwrap();
            match j {
                0 => p.additional_cost_prompt = None,
                1 => key.origin = Origin::Casualty,
                2 => key.origin_ordinal = 1,
                3 => key.grant_source = Some(fodder),
                4 => q.clear(),
                5 => q[0].origin = Origin::Casualty,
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
                _ => q[0].cost = super::buyback::optional("{1}"),
            }
        };
        reject(&r, edit);
        let mut filtered = filter_state_for_viewer(r.state(), P0);
        assert_eq!(project(r.state(), &filtered, P0), choice(&r, P0));
        edit(&mut filtered);
        assert!(project(r.state(), &filtered, P0).is_null());
        admitted(&r, id);
    }
}

#[test]
fn occurrence_and_local_source() {
    use engine::types::interaction::InteractionSlotKind;
    let (r, id, _) = mirror();
    admitted(&r, id);
    let (s, k, _) = setup(MIRROR, "CBBB");
    let mut local = build(s);
    cast(&mut local, k);
    admitted(&local, k);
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
fn restore_origin_and_old_saves() {
    let (r, id, fodder) = mirror();
    admitted(&r, id);
    let raw: Value =
        serde_json::from_str(include_str!("../../../../../client/e2e/bargain.state.json")).unwrap();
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
            let key = admitted(&twin, id);
            assert_ne!(
                choice(&r, P0)["interaction_id"],
                choice(&twin, P0)["interaction_id"]
            );
            if i == 2 {
                twin.act(GameAction::CancelCast).unwrap();
                assert_eq!(zone(&twin, id), Zone::Hand);
                continue;
            }
            answer(&mut twin, i);
            if i == 0 {
                sacrifice(&mut twin, key, &[fodder], fodder);
            }
            ledger(&twin, id, i == 0, 4);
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
                    serde_json::from_value(wait["pending_cast"]["additional_cost_prompt"].clone())
                        .unwrap(),
                )
            };
            let twin = rebind(bad);
            assert_eq!(offer(&twin, id).1.additional_cost_prompt, expected);
            withheld(twin.state());
        }
    }
    let others: Value = serde_json::from_str(include_str!("declaration-saves.json")).unwrap();
    for (name, keyword, base, extra) in [
        ("Whispers of the Muse", "Buyback", 1, 5),
        ("Agate Instigator", "Offspring", 2, 2),
        ("Arco-Flagellant", "Squad", 5, 2),
        ("Train of Thought", "Replicate", 4, 2),
    ] {
        for i in [0, 1] {
            let mut twin = rebind(others[name].clone());
            let q = &choice(&twin, P0)["question"]["family"];
            if q["type"] == "Repeatable" {
                assert_eq!(q["keyword"], keyword);
                assert_eq!(q["declared"], 1);
            } else {
                assert_eq!(q["cost"]["type"], keyword);
            }
            answer(&mut twin, i);
            if matches!(
                twin.state().waiting_for,
                WaitingFor::OptionalCostChoice { .. }
            ) {
                answer(&mut twin, 1);
            }
            let ability = finished(&twin, id, &[], base + if i == 0 { extra } else { 0 });
            if keyword == "Buyback" {
                assert_eq!(
                    ability
                        .unwrap()
                        .context
                        .instance_payment_count(Origin::Buyback),
                    u32::from(i == 0)
                );
                twin.resolve_top();
                assert_eq!(
                    zone(&twin, id),
                    if i == 0 { Zone::Hand } else { Zone::Graveyard }
                );
            }
        }
    }
}

fn controlled(delegated: bool) -> (GameRunner, ObjectId, PlayerId) {
    super::kicker::kicker_with_controller("Torch the Tower", delegated)
}

#[test]
fn controlled_bargain() {
    for delegated in [false, true] {
        for i in 0..3 {
            let (mut r, id, seat) = controlled(delegated);
            admitted(&r, id);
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
                ledger(&r, id, i == 0, 1);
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
                assert_eq!(taps, usize::from(p == P0 && i != 2));
            }
        }
    }
}
#[test]
fn hidden_bargain() {
    for i in 0..3 {
        let (mut r, id) = super::kicker::hidden_offer(MIRROR);
        let key = queue_key(&r, id, Origin::Bargain, 0);
        withheld(r.state());
        assert_binary_answers(&r);
        let grants = r.state().objects[&id].casting_permissions.clone();
        let fodder = r
            .state()
            .battlefield
            .iter()
            .copied()
            .find(|k| r.state().objects[k].name == "Memnite")
            .unwrap();
        if i == 2 {
            r.act(GameAction::CancelCast).unwrap();
            assert_eq!(zone(&r, id), Zone::Exile);
            assert_eq!(r.state().objects[&id].casting_permissions, grants);
            continue;
        }
        answer(&mut r, i);
        if i == 0 {
            sacrifice(&mut r, key, &[fodder], fodder);
        }
        ledger(&r, id, i == 0, 4);
    }
}

pub(super) fn capture(r: &GameRunner, seat: PlayerId) -> Value {
    let mut frame = super::kicker::capture(r, seat);
    let filtered = filter_state_for_viewer(r.state(), seat);
    let interaction =
        engine::game::interaction::derive_viewer_interaction(r.state(), &filtered, seat);
    assert_eq!(interaction.opportunities.len(), 1);
    frame["interaction"] = json!(interaction);
    frame
}
pub(super) fn record_frames(frames: &mut Value) {
    let (mut r, id, _) = mirror();
    admitted(&r, id);
    frames["Bargain"] = capture(&r, P0);
    r.act(GameAction::CancelCast).unwrap();
    cast(&mut r, id);
    admitted(&r, id);
    frames["BargainRecast"] = capture(&r, P0);
    let (r, id, _) = ice();
    admitted(&r, id);
    frames["BargainIce"] = capture(&r, P0);
    let (s, id, _) = setup("High Fae Negotiator", "CCCBB");
    let r = start(s, id);
    admitted(&r, id);
    frames["BargainNegotiator"] = capture(&r, P0);
    for delegated in [false, true] {
        let (r, id, seat) = controlled(delegated);
        admitted(&r, id);
        frames[if delegated {
            "BargainDelegated"
        } else {
            "BargainTorch"
        }] = capture(&r, seat);
    }
    let (r, id) = super::kicker::hidden_offer(MIRROR);
    queue_key(&r, id, Origin::Bargain, 0);
    withheld(r.state());
    frames["BargainHidden"] = capture(&r, P0);
}
#[test]
fn overlapping_types() {
    use engine::types::card_type::CoreType;
    for i in 0..5 {
        let (mut s, id, fodder) = setup(MIRROR, "GCCCRBBB");
        let hammer = card(&mut s, P0, "Hammer of Purphoros", Zone::Battlefield);
        let forest = card(&mut s, P0, "Forest", Zone::Battlefield);
        let bear = card(&mut s, P0, BEARS, Zone::Battlefield);
        let aura = card(&mut s, P0, "Rancor", Zone::Hand);
        card(&mut s, P1, "Ornithopter", Zone::Battlefield);
        let mut r = build(s);
        bind_interaction_authority(r.state_mut(), InteractionSessionId("overlap".into())).unwrap();
        r.state_mut().objects.get_mut(&forest).unwrap().tapped = true;
        r.cast(aura).target_object(bear).resolve();
        r.activate(hammer, 0).pay_with(&[forest]).resolve();
        assert!(r.state().objects[&hammer].tapped);
        assert_eq!(zone(&r, forest), Zone::Graveyard);
        let token = *r
            .state()
            .battlefield
            .iter()
            .find(|k| r.state().objects[k].is_token)
            .unwrap();
        let obj = &r.state().objects[&token];
        for ty in [
            CoreType::Artifact,
            CoreType::Enchantment,
            CoreType::Creature,
        ] {
            assert!(obj.card_types.core_types.contains(&ty));
        }
        cast(&mut r, id);
        admitted(&r, id);
        answer(&mut r, usize::from(i == 4));
        let expected = [fodder, hammer, aura, token];
        if i != 4 {
            let WaitingFor::PayCost {
                choices,
                count: 1,
                min_count: 1,
                ..
            } = &r.state().waiting_for
            else {
                panic!()
            };
            assert_eq!(choices.len(), 4);
            assert!(expected.iter().all(|k| choices.contains(k)));
            assert_ne!(fodder, token);
            let before = checkpoint(r.state());
            assert!(r
                .act(GameAction::SelectCards {
                    cards: vec![fodder, token]
                })
                .is_err());
            assert_eq!(checkpoint(r.state()), before);
            let result = r
                .act(GameAction::SelectCards {
                    cards: vec![expected[i]],
                })
                .unwrap();
            let moved = result
                .events
                .iter()
                .filter_map(|e| {
                    if let GameEvent::PermanentSacrificed { object_id, .. } = e {
                        Some(*object_id)
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>();
            assert_eq!(moved, [expected[i]]);
        }
        for (j, k) in expected.iter().enumerate() {
            assert_eq!(r.state().battlefield.contains(k), i != j);
        }
        ledger(&r, id, i != 4, 4);
    }
}

pub(super) fn grant_next(s: &mut GameState, source: ObjectId, keyword: Keyword) {
    use engine::types::game_state::{NextSpellModifier, PendingNextSpellModifier};
    s.pending_next_spell_modifiers
        .push(PendingNextSpellModifier {
            player: P0,
            source_id: Some(source),
            spell_filter: None,
            modifier: NextSpellModifier::HasKeyword { keyword },
        });
}

#[test]
fn grant_provenance() {
    use engine::types::ability::{ContinuousModification, Duration};
    let zinnia = "Zinnia, Valley's Voice";
    let printed = "High Fae Negotiator";
    for channel in 0..3 {
        for has_print in [true, false] {
            let (mut s, id, fodder) = if has_print {
                setup(printed, "CCCCCCCBB")
            } else {
                setup(BEARS, "CG")
            };
            let source = card(
                &mut s,
                if channel == 0 { P0 } else { P1 },
                zinnia,
                Zone::Battlefield,
            );
            let mut r = build(s);
            bind_interaction_authority(r.state_mut(), InteractionSessionId("grant".into()))
                .unwrap();
            if has_print {
                cast(&mut r, id);
                if channel == 0 {
                    queue_key(&r, id, Origin::Offspring, 0);
                    answer(&mut r, 1);
                }
                admitted(&r, id);
            }
            let grant = |s: &mut GameState| {
                let defs = &mut s.objects.get_mut(&source).unwrap().static_definitions;
                let index = defs
                    .iter_all()
                    .position(|d| matches!(d.mode, StaticMode::CastWithKeyword { .. }))
                    .unwrap();
                let mut def = defs.get_mut(index).unwrap().clone();
                def.mode = StaticMode::CastWithKeyword {
                    keyword: Keyword::Bargain,
                };
                match channel {
                    0 => *defs.get_mut(index).unwrap() = def,
                    1 => {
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
                    _ => grant_next(s, source, Keyword::Bargain),
                }
            };
            if has_print {
                let mut bad = r.state().clone();
                grant(&mut bad);
                withheld(&bad);
                admitted(&r, id);
                r = GameRunner::from_state(bad);
            } else {
                grant(r.state_mut());
                cast(&mut r, id);
            }
            queue_key(&r, id, Origin::Bargain, 0);
            withheld(r.state());
            assert_binary_answers(&r);
            answer(&mut r, 1);
            ledger(&r, id, false, if has_print { 5 } else { 2 });
            assert_eq!(zone(&r, fodder), Zone::Battlefield);
            assert_eq!(
                r.state().objects[&id]
                    .cast_spell_keywords
                    .iter()
                    .filter(|kw| matches!(kw, Keyword::Bargain))
                    .count(),
                1
            );
        }
    }
}

#[test]
fn effective_tail() {
    let (mut s, id, fodder) = setup(MIRROR, "CBBB");
    for _ in 0..2 {
        card(&mut s, P0, BEARS, Zone::Battlefield);
    }
    let mut donor = build(s);
    bind_interaction_authority(donor.state_mut(), InteractionSessionId("team".into())).unwrap();
    let mut clean = GameRunner::from_state(donor.state().clone());
    cast(&mut clean, id);
    admitted(&clean, id);
    grant_next(donor.state_mut(), fodder, Keyword::Teamwork(4));
    cast(&mut donor, id);
    let queue = &offer(&donor, id).1.additional_cost_queue;
    assert_eq!(
        queue.iter().map(|h| h.origin).collect::<Vec<_>>(),
        [Origin::Bargain, Origin::Teamwork]
    );
    withheld(donor.state());
    let mut bad = clean.state().clone();
    grant_next(&mut bad, fodder, Keyword::Teamwork(4));
    withheld(&bad);
    pending(&mut bad).additional_cost_queue.clone_from(queue);
    withheld(&bad);
    answer(&mut donor, 1);
    queue_key(&donor, id, Origin::Teamwork, 0);
    answer(&mut donor, 1);
    ledger(&donor, id, false, 4);
    assert!(donor.state().objects[&id]
        .cast_spell_keywords
        .contains(&Keyword::Teamwork(4)));
}

#[test]
fn behold_witness() {
    for z in [Zone::Hand, Zone::Battlefield] {
        let (mut r, id, bear) = super::offspring::behold();
        let dragon = r
            .state()
            .objects
            .values()
            .find(|o| o.name == "Shivan Dragon" && o.zone == z)
            .unwrap()
            .id;
        answer(&mut r, 0);
        let pay = r
            .act(GameAction::SelectCards {
                cards: vec![dragon],
            })
            .unwrap();
        let target = r
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(bear)],
            })
            .unwrap();
        let reveals = pay
            .events
            .iter()
            .chain(&target.events)
            .filter_map(|e| {
                if let GameEvent::CardsRevealed { card_ids, .. } = e {
                    Some(card_ids.clone())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(reveals, &[vec![dragon]][..usize::from(z == Zone::Hand)]);
        assert_eq!(
            finished(&r, id, &[], 2).unwrap().targets,
            [TargetRef::Object(bear)]
        );
    }
}
