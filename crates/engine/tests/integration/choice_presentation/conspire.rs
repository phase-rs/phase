use super::kicker::{answer, board, finished, offer, select, start, BEARS, LION};
use super::teamwork::*;
use super::*;
use engine::types::ability::AdditionalCostOrigin as Origin;
use engine::types::game_state::StackEntryKind;
const BURN: &str = "Burn Trail";
const WORT: &str = "Wort, the Raidmother";
const BAIT: &str = "Giantbaiting";
const CORPSE: &str = "Walking Corpse";
pub(super) fn board_for(case: u8, name: &str, budget: &str, alt: bool) -> Board {
    let (mut s, id) = board(name, if case == 18 { "" } else { budget });
    let pair = match case {
        18 if alt => [LION, FISH],
        18 | 26 => [LION, LION],
        19 => [BEARS, LION],
        20 => [PIKER, GIANT],
        21 => [CORPSE, CORPSE],
        22 => [FISH, CROW],
        23 => [PIKER, BEARS],
        24 => [BEARS, BEARS],
        25 => [FISH, CORPSE],
        27 => [BEARS, FISH],
        28 => [CORPSE, PIKER],
        _ => unreachable!(),
    };
    let ids = pair
        .map(|x| card(&mut s, P0, x, Zone::Battlefield))
        .to_vec();
    let mut want = vec![];
    let mut tapped = None;
    match case {
        18 => {
            for x in ["Wastes", "Wastes", "Wastes", "Plains"] {
                card(&mut s, P0, x, Zone::Battlefield);
            }
            let bear = card(&mut s, P1, BEARS, Zone::Battlefield);
            return Board {
                r: combat(s, bear),
                id,
                ids,
                want: vec![TargetRef::Object(bear)],
                high: None,
            };
        }
        21 | 26 => {
            let a = card(
                &mut s,
                P1,
                if case == 21 { BEARS } else { "Memnite" },
                Zone::Graveyard,
            );
            let b = card(
                &mut s,
                P0,
                if case == 21 { LION } else { "Pacifism" },
                Zone::Graveyard,
            );
            want.push(TargetRef::Object(if alt { b } else { a }));
        }
        22 | 23 => {}
        24 => {
            card(&mut s, P1, "Memnite", Zone::Battlefield);
            want.push(TargetRef::Object(card(
                &mut s,
                P1,
                "Darksteel Relic",
                Zone::Battlefield,
            )));
        }
        25 => want.push(TargetRef::Player(P1)),
        _ => {
            let bear = card(&mut s, P1, BEARS, Zone::Battlefield);
            if case == 28 {
                tapped = Some(card(&mut s, P1, BEARS, Zone::Battlefield));
            }
            want.push(match case {
                20 if !alt => TargetRef::Player(P1),
                27 => TargetRef::Object(ids[0]),
                _ => TargetRef::Object(bear),
            });
        }
    }
    let mut r = bind(s);
    if let Some(k) = tapped {
        r.state_mut().objects.get_mut(&k).unwrap().tapped = true;
    }
    Board {
        r,
        id,
        ids,
        want,
        high: None,
    }
}
#[test]
fn printed_18() {
    printed(18, "Aethertow", "CCCW", None);
}
#[test]
fn printed_19() {
    printed(19, "Barkshell Blessing", "G", None);
}
#[test]
fn printed_20() {
    printed(20, "Burn Trail", "CCCR", None);
}
#[test]
fn printed_21() {
    printed(21, "Disturbing Plot", "CB", None);
}
#[test]
fn printed_22() {
    printed(22, "Ghastly Discovery", "CCU", None);
}
#[test]
fn printed_23() {
    printed(23, "Giantbaiting", "CCR", None);
}
#[test]
fn printed_24() {
    printed(24, "Gleeful Sabotage", "CG", None);
}
#[test]
fn printed_25() {
    printed(25, "Memory Sluice", "U", None);
}
#[test]
fn printed_26() {
    printed(26, "Mine Excavation", "CW", None);
}
#[test]
fn printed_27() {
    printed(27, "Rally the Galadhrim", "CCGU", None);
}
#[test]
fn printed_28() {
    printed(28, "Traitor's Roar", "CCCCR", None);
}
#[test]
fn copy_targets() {
    for change in [true, false] {
        let mut b = board_for(20, BURN, "CCCR", true);
        let bear = b.want[0].clone();
        super::kicker::cast(&mut b.r, b.id);
        select(&mut b.r, vec![TargetRef::Player(P1)]);
        admitted(&b.r, b.id, None);
        answer(&mut b.r, 0);
        pay(&mut b.r, &b.ids);
        ledger(&b.r, b.id, None, &b.ids, true, 4);
        b.r.resolve_top();
        assert!(matches!(
            b.r.state().waiting_for,
            WaitingFor::CopyRetarget { .. }
        ));
        b.r.act(if change {
            GameAction::ChooseTarget {
                target: Some(bear.clone()),
            }
        } else {
            GameAction::KeepAllCopyTargets
        })
        .unwrap();
        targets(
            &b.r,
            finished(&b.r, b.id, &[], 4).unwrap(),
            &[TargetRef::Player(P1)],
        );
        assert_eq!(b.r.state().stack.len(), 2);
        let copy = &b.r.state().stack[1];
        let StackEntryKind::Spell {
            ability: Some(a), ..
        } = &copy.kind
        else {
            panic!()
        };
        assert_ne!(copy.id, b.id);
        assert!(a.cast_occurrence.is_none());
        assert_eq!(
            a.targets,
            [if change { bear } else { TargetRef::Player(P1) }]
        );
        assert!(b.r.state().players[0].mana_pool.is_empty());
    }
}
#[test]
fn color() {
    for pair in [
        [BEARS, BEARS],
        [FISH, FISH],
        [BEARS, FISH],
        [BEARS, DJINN],
        [BEARS, PIKER],
    ] {
        let (mut s, id) = board("Rally the Galadhrim", "CCGU");
        let ids = pair.map(|x| card(&mut s, P0, x, Zone::Battlefield));
        let mut eligible = ids.to_vec();
        if pair == [BEARS, FISH] {
            eligible.push(card(&mut s, P0, FISH, Zone::Battlefield));
        }
        let [mem, red, crow] =
            ["Memnite", PIKER, CROW].map(|x| card(&mut s, P0, x, Zone::Battlefield));
        let other = card(&mut s, P1, BEARS, Zone::Battlefield);
        let mut r = bind(s);
        r.state_mut().objects.get_mut(&crow).unwrap().tapped = true;
        super::kicker::cast(&mut r, id);
        if matches!(
            r.state().waiting_for,
            WaitingFor::OptionalCostChoice {
                origin: Origin::Replicate,
                ..
            }
        ) {
            answer(&mut r, 1);
        }
        let early = matches!(r.state().waiting_for, WaitingFor::OptionalCostChoice { .. });
        let target = |r: &mut GameRunner| {
            invalid(
                r,
                GameAction::SelectTargets {
                    targets: vec![TargetRef::Object(other)],
                },
            );
            select(r, vec![TargetRef::Object(ids[0])]);
        };
        if !early {
            target(&mut r);
        }
        let paid = pair[1] != PIKER;
        if paid {
            admitted(&r, id, None);
            answer(&mut r, 0);
            picker(&r, None, &eligible, early);
            if pair == [BEARS, FISH] {
                invalid(
                    &mut r,
                    GameAction::SelectCards {
                        cards: eligible.clone(),
                    },
                );
            }
            for cards in [
                vec![ids[0]],
                vec![ids[0]; 2],
                vec![ids[0], mem],
                vec![ids[0], red],
                vec![ids[0], crow],
                vec![ids[0], other],
            ] {
                invalid(&mut r, GameAction::SelectCards { cards });
            }
            pay(&mut r, &ids);
        }
        if early {
            target(&mut r);
        }
        ledger(&r, id, None, &ids, paid, 4);
        if pair == [BEARS, FISH] {
            assert!(!r.state().objects[&eligible[2]].tapped);
        }
        targets(
            &r,
            finished(&r, id, &[], 4).unwrap(),
            &[TargetRef::Object(ids[0])],
        );
    }
}
#[test]
fn deferred_color() {
    let (mut s, id) = board(BURN, "CCCRCCCR");
    let ids = [PIKER, GIANT].map(|x| card(&mut s, P0, x, Zone::Battlefield));
    let djinn = card(&mut s, P0, DJINN, Zone::Battlefield);
    let mut r = bind(s);
    super::kicker::manual(&mut r, id);
    super::kicker::queue_key(&r, id, Origin::Replicate, 0);
    answer(&mut r, 1);
    admitted(&r, id, None);
    answer(&mut r, 0);
    picker(&r, None, &[ids[0], ids[1], djinn], true);
    pay(&mut r, &ids);
    for t in ids {
        super::teamwork::reservation_at_targets(&r, t);
    }
    select(&mut r, vec![TargetRef::Player(P1)]);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    let pending = r.state().pending_cast.as_ref().unwrap();
    assert_eq!(pending.deferred_tap_ids().collect::<Vec<_>>(), ids);
    assert!(ids.iter().all(|t| !r.state().objects[t].tapped));
    let mut bad = GameRunner::from_state(r.state().clone());
    let obj = bad.state_mut().objects.get_mut(&ids[1]).unwrap();
    obj.color.clear();
    obj.base_color.clear();
    assert!(bad.act(GameAction::PassPriority).is_err());
    assert!(ids.iter().all(|t| !bad.state().objects[t].tapped));
    assert!(!matches!(
        bad.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    r.act(GameAction::PassPriority).unwrap();
    ledger(&r, id, None, &ids, true, 4);
}
pub(super) fn wort_board() -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let (mut s, id) = board(BAIT, "CCR");
    let ids = [PIKER, BEARS, WORT].map(|x| card(&mut s, P0, x, Zone::Battlefield));
    (start(s, id), id, ids.to_vec())
}
#[test]
fn wort_and_schemes() {
    for (spell, budget, source, copies) in [
        (BAIT, "CCR", WORT, 1),
        ("Shock", "R", WORT, 1),
        ("Opt", "U", SCHEMES, 1),
        (DISC, "CCU", SCHEMES, 1),
        (DISC, "CCU", SCHEMES, 2),
    ] {
        let (r, id, ids) = if spell == BAIT {
            wort_board()
        } else {
            let (mut s, id) = board(spell, budget);
            let mut ids = if spell == "Shock" {
                [PIKER, PIKER]
                    .map(|x| card(&mut s, P0, x, Zone::Battlefield))
                    .to_vec()
            } else {
                helpers(&mut s, None)
            };
            for _ in 0..copies {
                let k = card(&mut s, P0, source, Zone::Battlefield);
                if source == WORT {
                    ids.push(k);
                }
            }
            let mut r = start(s, id);
            if spell == "Shock" {
                select(&mut r, vec![TargetRef::Player(P1)]);
            }
            (r, id, ids)
        };
        election(&r, id, None);
        super::buyback::withheld(r.state());
        let mut cancel = GameRunner::from_state(r.state().clone());
        cancel.act(GameAction::CancelCast).unwrap();
        assert_eq!(super::kicker::zone(&cancel, id), Zone::Hand);
        grant_forks(r, id, None, &ids, budget.len() as u32, |r, paid| {
            super::teamwork::copy_trigger(r, id, paid);
            if spell == "Shock" {
                targets(
                    r,
                    finished(r, id, &[], 1).unwrap(),
                    &[TargetRef::Player(P1)],
                );
            }
        });
    }
    for (name, source, p) in [
        (DISC, WORT, P0),
        (BAIT, WORT, P1),
        (DISC, "Rassilon, the War President", P0),
    ] {
        let (mut s, id) = board(name, if name == BAIT { "CCR" } else { "CCU" });
        card(&mut s, p, source, Zone::Battlefield);
        if name == BAIT {
            for x in [PIKER, BEARS] {
                card(&mut s, P0, x, Zone::Battlefield);
            }
        } else {
            helpers(&mut s, None);
        }
        admitted(&start(s, id), id, None);
    }
    let (mut s, id) = board(FISH, "U");
    card(&mut s, P0, SCHEMES, Zone::Battlefield);
    helpers(&mut s, None);
    finished(&start(s, id), id, &[], 1);
}
#[test]
fn exile() {
    for active in [false, true] {
        for i in 0..3 {
            let (mut s, g) = board("Gonti, Lord of Luxury", "CCBBU");
            let id = card(&mut s, P1, "Opt", Zone::Library);
            for _ in 0..2 {
                card(&mut s, P1, "Forest", Zone::Library);
            }
            let mut ids = helpers(&mut s, None);
            if active {
                ids.push(card(
                    &mut s,
                    P0,
                    "Rassilon, the War President",
                    Zone::Battlefield,
                ));
            }
            let mut r = start(s, g);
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
                matches!(&r.state().waiting_for,WaitingFor::DigChoice{cards,..}if cards.contains(&id))
            );
            pay(&mut r, &[id]);
            assert!(r.state().objects[&id].face_down);
            super::kicker::cast(&mut r, id);
            if active {
                election(&r, id, None);
                super::buyback::withheld(r.state());
                assert_eq!(offer(&r, id).1.origin_zone, Zone::Exile);
                if i == 2 {
                    r.act(GameAction::CancelCast).unwrap();
                    assert_eq!(super::kicker::zone(&r, id), Zone::Exile);
                    continue;
                }
                answer(&mut r, i);
                if i == 0 {
                    picker(&r, None, &ids, false);
                    pay(&mut r, &ids[..2]);
                }
            }
            ledger(&r, id, None, &ids[..2], active && i == 0, 1);
        }
    }
}
