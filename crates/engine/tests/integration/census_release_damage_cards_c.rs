//! Printed damage census witnesses, batch C. Manticore's independent targets
//! and Wall's reflections use live trigger choices.
//! Moment's Peace and Vine Snare span two combats and expire at cleanup.
//! Spirit en-Kor redirects individual points.
//!
//! The fixture supplies every object. A fresh Oracle parse checks the same
//! definitions exercised through public GameRunner actions.

use crate::support::damage_census::{
    activation, attack, card, choose, count, end_combat, exact, finish, fund, marked, next_main,
    priority, round, start, stats, table, tap, targets, three, zone, P2,
};
use crate::support::{assert_complete, shared_card_db};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastingVariant, CombatDamageAssignmentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

fn walkers(s: &mut GameScenario) -> [ObjectId; 2] {
    [P0, P1].map(|p| card(s, p, "Jace Beleren", Zone::Battlefield))
}

// SHAPE. Run the production Oracle parser and keyword synthesis on the
// fixture's verbatim text.
#[test]
fn fresh_damage_clauses_match_the_printed_runtime_definitions() {
    let db = shared_card_db().unwrap();
    for (name, kind, keywords) in [
        ("Manticore of the Gauntlet", "Creature", &[][..]),
        ("Spirit en-Kor", "Creature", &["Flying"]),
        ("Vine Snare", "Instant", &[]),
        ("Wall of Souls", "Creature", &["Defender"]),
    ] {
        let face = db.get_face_by_name(name).unwrap();
        let input: engine::database::mtgjson::AtomicCard =
            serde_json::from_value(serde_json::json!({
                "name": name, "types": [kind], "subtypes": face.card_type.subtypes,
                "text": face.oracle_text.as_deref().unwrap(), "keywords": keywords,
                "layout": "normal", "colors": [], "colorIdentity": [],
                "manaValue": face.mana_cost.mana_value(), "identifiers": {}
            }))
            .unwrap();
        let fresh = engine::database::synthesis::build_oracle_face(&input, None);
        assert_eq!(fresh.abilities, face.abilities, "{name}");
        assert_eq!(fresh.triggers, face.triggers, "{name}");
        assert_eq!(fresh.keywords, face.keywords, "{name}");
    }
}

// CR 120.2b + CR 510.2: distinguish spell/ability damage from combat
// and check every recipient, including split and redirected hits.
type Hit = (ObjectId, TargetRef, u32);

fn damage_round(r: &mut GameRunner, combat: bool, expected: &[Hit]) {
    check_damage(&round(r), combat, expected);
}

fn check_damage(events: &[GameEvent], combat: bool, expected: &[Hit]) {
    let hits = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                is_combat,
                ..
            } => {
                assert_eq!(*is_combat, combat);
                Some((*source_id, target.clone(), *amount))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    exact(&hits, expected);
}

fn resolve_damage(r: &mut GameRunner, source: ObjectId, expected: &[Hit]) {
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].source_id, source);
    damage_round(r, false, expected);
    assert_complete(r.state());
}

fn recipients(pair: [ObjectId; 2], opponents: &[PlayerId]) -> Vec<TargetRef> {
    let players = opponents.iter().copied().map(TargetRef::Player);
    players.chain(pair.map(TargetRef::Object)).collect()
}

// CR 603.3d: the trigger needs every target in `slots`, and the choice being
// made now offers exactly the same ones for the slot at `current`.
fn offers(r: &GameRunner, who: PlayerId, slots: &[Vec<TargetRef>], current: usize) {
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        selection,
        ..
    } = &r.state().waiting_for
    else {
        panic!("{:?}", r.state().waiting_for)
    };
    assert_eq!(*player, who);
    assert_eq!(target_slots.len(), slots.len());
    for (slot, expected) in target_slots.iter().zip(slots) {
        assert!(!slot.optional);
        exact(&slot.legal_targets, expected);
    }
    assert_eq!(selection.current_slot, current);
    exact(&selection.current_legal_targets, &slots[current]);
}

// CR 603.3d + CR 608.2b: losing either target, or control of the creature,
// leaves the other instruction intact. Even a walker you control is a legal
// second target. CR 608.2h: a Manticore that left still deals the damage.
#[test]
fn manticore_checks_each_target_independently() {
    for (walker, response) in [
        (false, None),
        (true, None),
        (false, Some((P0, "Disperse", 0))),
        (true, Some((P0, "Disperse", 1))),
        (false, Some((P0, "Disperse", 2))),
        (true, Some((P1, "Ray of Command", 0))),
    ] {
        let mut s = three();
        let m = card(&mut s, P0, "Manticore of the Gauntlet", Zone::Hand);
        let body = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
        let steal = card(&mut s, P0, "Mind Control", Zone::Hand);
        let enemy = card(&mut s, P2, "Hill Giant", Zone::Battlefield);
        let pair = walkers(&mut s);
        let response = response.map(|(player, name, hit)| {
            let id = [body, pair[0], m][hit];
            (player, card(&mut s, player, name, Zone::Hand), id)
        });
        let mut r = s.build();
        r.cast(steal).target_object(body).resolve();
        assert_complete(r.state());
        assert_eq!(r.state().objects[&body].controller, P0);
        r.cast(m).commit();
        round(&mut r);
        let slots = [
            [body, m].map(TargetRef::Object).to_vec(),
            recipients(pair, &[P1, P2]),
        ];
        offers(&r, P0, &slots, 0);
        choose(&mut r, TargetRef::Object(body));
        offers(&r, P0, &slots, 1);
        let target = if walker {
            TargetRef::Object(pair[0])
        } else {
            TargetRef::Player(P2)
        };
        choose(&mut r, target.clone());
        if let Some((player, spell, id)) = response {
            priority(&mut r, player);
            r.cast(spell).target_object(id).commit();
            round(&mut r);
            if player == P0 {
                assert_eq!(zone(&r, id), Zone::Hand);
            } else {
                assert_eq!(r.state().objects[&id].controller, P1);
            }
        }
        let lost = |id| response.is_some_and(|(_, _, hit)| hit == id);
        if lost(pair[0]) {
            resolve_damage(&mut r, m, &[]);
        } else {
            resolve_damage(&mut r, m, &[(m, target, 3)]);
        }
        assert_eq!(
            count(&r, body, CounterType::Minus1Minus1),
            u32::from(!lost(body))
        );
        if !lost(body) {
            assert_eq!(stats(&r, body), (2, 2));
        }
        for id in [m, enemy] {
            assert_eq!(count(&r, id, CounterType::Minus1Minus1), 0);
        }
        assert_eq!(
            [P0, P1, P2].map(|p| r.life(p)),
            [20, 20, if walker { 20 } else { 17 }]
        );
        assert_eq!(
            zone(&r, pair[0]),
            if lost(pair[0]) {
                Zone::Hand
            } else if walker {
                Zone::Graveyard
            } else {
                Zone::Battlefield
            }
        );
        assert_eq!(
            r.state().objects[&pair[1]].loyalty(Reader::Outside),
            Some(3)
        );
    }
}

// CR 702.11c + CR 603.3d: with no legal second target, even the
// counter instruction drops out. Planeswalkers restore the slot.
#[test]
fn manticore_requires_a_legal_damage_target_when_it_enters() {
    for walker in [false, true] {
        let mut s = table();
        let m = card(&mut s, P0, "Manticore of the Gauntlet", Zone::Hand);
        card(&mut s, P1, "Leyline of Sanctity", Zone::Battlefield);
        let friend = card(&mut s, P0, "Hill Giant", Zone::Battlefield);
        let pair = walker.then(|| walkers(&mut s));
        let mut r = s.build();
        r.cast(m).commit();
        round(&mut r);
        if let Some(pair) = pair {
            let slots = [[m, friend], pair].map(|ids| ids.map(TargetRef::Object).to_vec());
            offers(&r, P0, &slots, 0);
            let id = pair[0];
            choose(&mut r, TargetRef::Object(m));
            offers(&r, P0, &slots, 1);
            choose(&mut r, TargetRef::Object(id));
            resolve_damage(&mut r, m, &[(m, TargetRef::Object(id), 3)]);
            assert_eq!(zone(&r, id), Zone::Graveyard);
        }
        assert_complete(r.state());
        assert_eq!(zone(&r, m), Zone::Battlefield);
        assert_eq!(count(&r, m, CounterType::Minus1Minus1), u32::from(walker));
        assert_eq!(count(&r, friend, CounterType::Minus1Minus1), 0);
        assert_eq!(r.life(P1), 20);
    }
}

// CR 603.3a + CR 120.3a + CR 120.3c: the damaged creature's
// controller chooses, even when it dies, and the full hit is reflected.
fn reflect(
    r: &mut GameRunner,
    source: ObjectId,
    pair: [ObjectId; 2],
    controller: PlayerId,
    opponents: &[PlayerId],
    target: TargetRef,
    amount: u32,
) {
    offers(r, controller, &[recipients(pair, opponents)], 0);
    let before: Vec<_> = r.state().players.iter().map(|p| (p.id, p.life)).collect();
    choose(r, target.clone());
    resolve_damage(r, source, &[(source, target.clone(), amount)]);
    for (p, life) in before {
        assert_eq!(
            r.life(p),
            life - if target == TargetRef::Player(p) {
                amount as i32
            } else {
                0
            }
        );
    }
    for id in pair {
        let hit = target == TargetRef::Object(id);
        if hit && amount >= 3 {
            assert_eq!(zone(r, id), Zone::Graveyard);
        } else {
            assert_eq!(
                r.state().objects[&id].loyalty(Reader::Outside),
                Some(if hit { 3 - amount } else { 3 })
            );
        }
    }
}

// CR 702.19b: assign lethal to the only blocker and the rest to P1.
fn split_trample(
    r: &mut GameRunner,
    attacker: ObjectId,
    blocker: ObjectId,
    lethal: u32,
) -> Vec<GameEvent> {
    attack(r, &[attacker], P1);
    r.declare_blockers(&[(blocker, attacker)]).unwrap();
    round(r);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::AssignCombatDamage {
            player: P0, attacker_id, total_damage: 6, trample: Some(_), ..
        } if attacker_id == attacker
    ));
    r.act(GameAction::AssignCombatDamage {
        mode: CombatDamageAssignmentMode::Normal,
        assignments: vec![(blocker, lethal)],
        trample_damage: 6 - lethal,
        controller_damage: 0,
    })
    .unwrap()
    .events
}

// CR 603.2: combat damage to a different blocker and noncombat damage
// to the Wall both miss its trigger.
#[test]
fn wall_of_souls_reflects_only_combat_damage_to_itself() {
    for (name, power) in [("Hill Giant", 3), ("Spined Wurm", 5)] {
        let mut s = three();
        let wall = card(&mut s, P2, "Wall of Souls", Zone::Battlefield);
        let ray = card(&mut s, P1, "Ray of Command", Zone::Hand);
        let attacker = card(&mut s, P0, name, Zone::Battlefield);
        let other = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let blocker = card(&mut s, P1, "Squire", Zone::Battlefield);
        let pair = walkers(&mut s);
        let mut r = s.build();
        priority(&mut r, P1);
        r.cast(ray).target_object(wall).resolve();
        assert_complete(r.state());
        assert_eq!(r.state().objects[&wall].controller, P1);
        assert!(r.state().objects[&wall].has_keyword(&Keyword::Defender));
        attack(&mut r, &[attacker, other], P1);
        r.declare_blockers(&[(wall, attacker), (blocker, other)])
            .unwrap();
        damage_round(
            &mut r,
            true,
            &[
                (attacker, TargetRef::Object(wall), power),
                (other, TargetRef::Object(blocker), 2),
                (blocker, TargetRef::Object(other), 1),
            ],
        );
        if power == 3 {
            assert_eq!(marked(&r, wall), 3);
        } else {
            assert_eq!(zone(&r, wall), Zone::Graveyard);
        }
        let target = if power == 3 {
            TargetRef::Object(pair[1])
        } else {
            TargetRef::Player(P2)
        };
        reflect(&mut r, wall, pair, P1, &[P0, P2], target, power);
    }
    let mut s = three();
    let wall = card(&mut s, P1, "Wall of Souls", Zone::Battlefield);
    let bolt = card(&mut s, P0, "Lightning Bolt", Zone::Hand);
    let mut r = s.build();
    r.cast(bolt).target_object(wall).commit();
    resolve_damage(&mut r, bolt, &[(bolt, TargetRef::Object(wall), 3)]);
    assert_eq!(marked(&r, wall), 3);
}

// CR 614.9 + CR 510.2: the redirected point is still combat damage
// from the attacker, even though the Wall never blocked.
#[test]
fn wall_of_souls_reflects_the_point_redirected_by_spirit_en_kor() {
    let mut s = three();
    let bear = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let spirit = card(&mut s, P1, "Spirit en-Kor", Zone::Battlefield);
    let wall = card(&mut s, P1, "Wall of Souls", Zone::Battlefield);
    let pair = walkers(&mut s);
    let mut r = s.build();
    attack(&mut r, &[bear], P1);
    r.declare_blockers(&[(spirit, bear)]).unwrap();
    priority(&mut r, P1);
    r.activate(spirit, 0).target_object(wall).resolve();
    assert_complete(r.state());
    damage_round(
        &mut r,
        true,
        &[
            (bear, TargetRef::Object(spirit), 1),
            (bear, TargetRef::Object(wall), 1),
            (spirit, TargetRef::Object(bear), 2),
        ],
    );
    assert_eq!((marked(&r, spirit), marked(&r, wall)), (1, 1));
    reflect(&mut r, wall, pair, P1, &[P0, P2], TargetRef::Player(P2), 1);
}

// CR 510.2 + CR 603.2c: the blocked attacker and the redirected point hit
// the Wall in the same step, so it triggers once, for both.
#[test]
fn wall_of_souls_reflects_simultaneous_hits_from_two_sources_once() {
    let mut s = table();
    let giant = card(&mut s, P0, "Hill Giant", Zone::Battlefield);
    let bear = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let wall = card(&mut s, P1, "Wall of Souls", Zone::Battlefield);
    let spirit = card(&mut s, P1, "Spirit en-Kor", Zone::Battlefield);
    let pair = walkers(&mut s);
    let mut r = s.build();
    attack(&mut r, &[giant, bear], P1);
    r.declare_blockers(&[(wall, giant), (spirit, bear)])
        .unwrap();
    priority(&mut r, P1);
    r.activate(spirit, 0).target_object(wall).resolve();
    assert_complete(r.state());
    damage_round(
        &mut r,
        true,
        &[
            (giant, TargetRef::Object(wall), 3),
            (bear, TargetRef::Object(wall), 1),
            (bear, TargetRef::Object(spirit), 1),
            (spirit, TargetRef::Object(bear), 2),
        ],
    );
    assert_eq!(zone(&r, wall), Zone::Graveyard);
    reflect(&mut r, wall, pair, P1, &[P0], TargetRef::Player(P0), 4);
}

// CR 510.4 + CR 603.2c: each strike is its own event, so the second trigger
// reflects one point and not the two marked by then.
#[test]
fn wall_of_souls_reflects_each_strike_of_a_double_striker_by_itself() {
    let mut s = three();
    let blade = card(&mut s, P0, "Boros Swiftblade", Zone::Battlefield);
    let wall = card(&mut s, P1, "Wall of Souls", Zone::Battlefield);
    let pair = walkers(&mut s);
    let mut r = s.build();
    attack(&mut r, &[blade], P1);
    r.declare_blockers(&[(wall, blade)]).unwrap();
    for (strike, target) in [(1, P2), (2, P0)] {
        damage_round(&mut r, true, &[(blade, TargetRef::Object(wall), 1)]);
        assert_eq!(marked(&r, wall), strike);
        let target = TargetRef::Player(target);
        reflect(&mut r, wall, pair, P1, &[P0, P2], target, 1);
        assert_eq!(r.between_combat_damage_steps(), strike == 1);
    }
}

// CR 115.1d: "target opponent or planeswalker" leaves out a battle that
// entered through its own spell, for its controller and for its protector.
#[test]
fn manticore_and_wall_of_souls_exclude_battles_from_their_damage_targets() {
    let mut s = table();
    let siege = card(&mut s, P0, "Invasion of Zendikar", Zone::Hand);
    let m = card(&mut s, P0, "Manticore of the Gauntlet", Zone::Hand);
    let giant = card(&mut s, P0, "Hill Giant", Zone::Battlefield);
    let wall = card(&mut s, P1, "Wall of Souls", Zone::Battlefield);
    let pair = walkers(&mut s);
    let mut r = s.build();
    r.cast(siege).resolve();
    let choice = P1.0.to_string();
    r.act(GameAction::ChooseOption { choice }).unwrap();
    finish(&mut r);
    let battle = &r.state().objects[&siege];
    assert_eq!(
        (battle.zone, battle.protector()),
        (Zone::Battlefield, Some(P1))
    );
    assert_eq!(battle.defense(Reader::Outside), Some(3));
    r.cast(m).commit();
    round(&mut r);
    let slots = [
        [giant, m].map(TargetRef::Object).to_vec(),
        recipients(pair, &[P1]),
    ];
    offers(&r, P0, &slots, 0);
    choose(&mut r, TargetRef::Object(m));
    offers(&r, P0, &slots, 1);
    choose(&mut r, TargetRef::Player(P1));
    resolve_damage(&mut r, m, &[(m, TargetRef::Player(P1), 3)]);
    attack(&mut r, &[giant], P1);
    r.declare_blockers(&[(wall, giant)]).unwrap();
    damage_round(&mut r, true, &[(giant, TargetRef::Object(wall), 3)]);
    reflect(&mut r, wall, pair, P1, &[P0], TargetRef::Player(P0), 3);
    assert_eq!(r.state().objects[&siege].defense(Reader::Outside), Some(3));
}

fn ping(r: &mut GameRunner, source: ObjectId, target: TargetRef) {
    r.act(activation(source, 0)).unwrap();
    choose(r, target.clone());
    resolve_damage(r, source, &[(source, target, 1)]);
}

// CR 616.1 + CR 614.9: choose which shield spends the first point.
// A second ping must use the other one, and a third must hit Spirit.
#[test]
fn spirit_en_kor_orders_two_shields_against_separate_points() {
    for index in [0, 1] {
        let mut s = table();
        let spirit = card(&mut s, P0, "Spirit en-Kor", Zone::Battlefield);
        let guards =
            ["Hill Giant", "Grizzly Bears"].map(|n| card(&mut s, P0, n, Zone::Battlefield));
        let [first, second, third] =
            ["Prodigal Sorcerer"; 3].map(|n| card(&mut s, P1, n, Zone::Battlefield));
        let mut r = s.build();
        for guard in guards {
            r.activate(spirit, 0).target_object(guard).resolve();
            assert_complete(r.state());
        }
        priority(&mut r, P1);
        r.act(activation(first, 0)).unwrap();
        choose(&mut r, TargetRef::Object(spirit));
        round(&mut r);
        let WaitingFor::ReplacementChoice {
            player: P0,
            candidates,
            ..
        } = &r.state().waiting_for
        else {
            panic!("{:?}", r.state().waiting_for)
        };
        assert_eq!(candidates.len(), 2);
        let destinations = [0, 1].map(|i| {
            assert_eq!(candidates[i].source_id, spirit);
            if let Some(damage) = &candidates[i].damage {
                return damage.destination.clone().unwrap();
            }
            let rid = r.state().pending_replacement.as_ref().unwrap().candidates[i];
            let shield = r.state().objects[&spirit]
                .replacement_definitions
                .get_by_rid(rid)
                .unwrap();
            TargetRef::Object(shield.redirect_destination.unwrap().object_id)
        });
        exact(&destinations, &guards.map(TargetRef::Object));
        let result = r.act(GameAction::ChooseReplacement { index }).unwrap();
        assert_complete(r.state());
        check_damage(
            &result.events,
            false,
            &[(first, destinations[index].clone(), 1)],
        );
        for guard in guards {
            assert_eq!(
                marked(&r, guard),
                u32::from(destinations[index] == TargetRef::Object(guard))
            );
        }
        priority(&mut r, P1);
        r.act(activation(second, 0)).unwrap();
        choose(&mut r, TargetRef::Object(spirit));
        resolve_damage(
            &mut r,
            second,
            &[(second, destinations[1 - index].clone(), 1)],
        );
        assert_eq!(guards.map(|id| marked(&r, id)), [1, 1]);
        assert_eq!(marked(&r, spirit), 0);
        priority(&mut r, P1);
        ping(&mut r, third, TargetRef::Object(spirit));
        assert_eq!(marked(&r, spirit), 1);
    }
}

// CR 614.9: a destination that left the battlefield takes nothing, so the
// whole hit stays on Spirit.
#[test]
fn spirit_en_kor_keeps_the_point_when_its_destination_has_left() {
    let mut s = table();
    let spirit = card(&mut s, P0, "Spirit en-Kor", Zone::Battlefield);
    let guard = card(&mut s, P0, "Hill Giant", Zone::Battlefield);
    let bounce = card(&mut s, P0, "Disperse", Zone::Hand);
    let bolt = card(&mut s, P1, "Lightning Bolt", Zone::Hand);
    let mut r = s.build();
    r.activate(spirit, 0).target_object(guard).resolve();
    r.cast(bounce).target_object(guard).resolve();
    assert_complete(r.state());
    assert_eq!(zone(&r, guard), Zone::Hand);
    priority(&mut r, P1);
    r.cast(bolt).target_object(spirit).commit();
    resolve_damage(&mut r, bolt, &[(bolt, TargetRef::Object(spirit), 3)]);
    assert_eq!(zone(&r, spirit), Zone::Graveyard);
}

// CR 614.9 + CR 616.1: two choices redirect separate points from
// the same hit. A hit elsewhere or the end of combat (CR 511.2) consumes
// neither, cleanup (CR 514.2) removes both.
#[test]
fn spirit_en_kor_redirects_one_point_per_activation_or_expires_unused() {
    for expire in [false, true] {
        let mut s = table();
        let spirit = card(&mut s, P0, "Spirit en-Kor", Zone::Battlefield);
        let guard = card(&mut s, P1, "Siege Mastodon", Zone::Battlefield);
        let other = card(&mut s, P0, "Siege Mastodon", Zone::Battlefield);
        let steal = card(&mut s, P0, "Mind Control", Zone::Hand);
        let stray = card(&mut s, P0, "Shock", Zone::Hand);
        let bolt = card(&mut s, P1, "Lightning Bolt", Zone::Hand);
        let land = card(&mut s, P1, "Mountain", Zone::Battlefield);
        let pinger = card(&mut s, P1, "Prodigal Sorcerer", Zone::Battlefield);
        card(&mut s, P1, "Forest", Zone::Library);
        let mut r = s.build();
        r.cast(steal).target_object(guard).resolve();
        assert_complete(r.state());
        assert!(r.state().objects[&spirit].has_keyword(&Keyword::Flying));
        assert_eq!(r.state().objects[&guard].controller, P0);
        for id in [guard, other] {
            r.act(activation(spirit, 0)).unwrap();
            targets(&r, &[spirit, guard, other].map(TargetRef::Object), false);
            choose(&mut r, TargetRef::Object(id));
            finish(&mut r);
        }
        r.cast(stray).target_object(other).resolve();
        assert_complete(r.state());
        assert_eq!(marked(&r, other), 2);
        attack(&mut r, &[other], P1);
        r.declare_blockers(&[]).unwrap();
        damage_round(&mut r, true, &[(other, TargetRef::Player(P1), 3)]);
        end_combat(&mut r);
        round(&mut r);
        assert_eq!(r.state().phase, Phase::PostCombatMain);
        if expire {
            next_main(&mut r);
        } else {
            priority(&mut r, P1);
        }
        tap(&mut r, land);
        r.cast(bolt).target_object(spirit).commit();
        if expire {
            resolve_damage(&mut r, bolt, &[(bolt, TargetRef::Object(spirit), 3)]);
            assert_eq!((marked(&r, guard), marked(&r, other)), (0, 0));
        } else {
            round(&mut r);
            let WaitingFor::ReplacementChoice {
                player: P0,
                candidates,
                ..
            } = &r.state().waiting_for
            else {
                panic!("{:?}", r.state().waiting_for)
            };
            assert_eq!(candidates.len(), 2);
            assert!(candidates.iter().all(|c| c.source_id == spirit));
            let result = r.act(GameAction::ChooseReplacement { index: 1 }).unwrap();
            assert_complete(r.state());
            check_damage(
                &result.events,
                false,
                &[spirit, guard, other].map(|id| (bolt, TargetRef::Object(id), 1)),
            );
            assert_eq!([spirit, guard, other].map(|id| marked(&r, id)), [1, 1, 3]);
            priority(&mut r, P1);
            ping(&mut r, pinger, TargetRef::Object(spirit));
            assert_eq!((marked(&r, guard), marked(&r, other)), (1, 3));
        }
        assert_eq!(zone(&r, spirit), Zone::Graveyard);
    }
}

// CR 615.1a + CR 510.4 + CR 514.2: prevent both strikes, damage
// to both creatures and damage to the defender, also in a second combat of
// the same turn (CR 511.2). The same double striker returns to its controller
// and connects twice on the following turn.
#[test]
fn moments_peace_and_vine_snare_cover_both_steps_until_cleanup() {
    for flashback in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        fund(&mut s, P0);
        s.with_mana_pool(
            P1,
            [ManaType::Green, ManaType::Colorless, ManaType::Colorless]
                .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
                .to_vec(),
        );
        let fog = if flashback {
            card(&mut s, P1, "Moment's Peace", Zone::Graveyard)
        } else {
            card(&mut s, P1, "Vine Snare", Zone::Hand)
        };
        let blade = card(&mut s, P1, "Boros Swiftblade", Zone::Battlefield);
        let ray = card(&mut s, P0, "Ray of Command", Zone::Hand);
        // Peace also prevents hits above Vine Snare's cutoff.
        let attacker = card(
            &mut s,
            P0,
            if flashback {
                "Spined Wurm"
            } else {
                "Rumbling Baloth"
            },
            Zone::Battlefield,
        );
        let blocker = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
        let pinger = card(&mut s, P0, "Prodigal Sorcerer", Zone::Battlefield);
        let assault = card(&mut s, P0, "Relentless Assault", Zone::Hand);
        for _ in 0..4 {
            card(&mut s, P0, "Mountain", Zone::Battlefield);
        }
        card(&mut s, P0, "Squire", Zone::Battlefield);
        card(&mut s, P1, "Forest", Zone::Library);
        let mut r = s.build();
        r.cast(ray).target_object(blade).resolve();
        assert_complete(r.state());
        assert_eq!(r.state().objects[&blade].controller, P0);
        priority(&mut r, P1);
        if flashback {
            r.cast(fog)
                .casting_variant(CastingVariant::Flashback)
                .resolve();
        } else {
            start(&mut r, fog);
            assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
            finish(&mut r);
        }
        assert_complete(r.state());
        assert_eq!(
            zone(&r, fog),
            if flashback {
                Zone::Exile
            } else {
                Zone::Graveyard
            }
        );
        assert_eq!(r.state().players[1].mana_pool.total(), 0);
        priority(&mut r, P0);
        ping(&mut r, pinger, TargetRef::Player(P1));
        let turn = r.state().turn_number;
        for again in [false, true] {
            if again {
                round(&mut r);
                assert_eq!(r.state().phase, Phase::PostCombatMain);
                r.cast(assault).resolve();
                assert_complete(r.state());
            }
            attack(&mut r, &[attacker, blade], P1);
            r.declare_blockers(&[(blocker, attacker)]).unwrap();
            damage_round(&mut r, true, &[]);
            assert!(r.between_combat_damage_steps());
            damage_round(&mut r, true, &[]);
            end_combat(&mut r);
            assert_eq!(r.life(P1), 19);
            for id in [blocker, attacker] {
                assert_eq!((zone(&r, id), marked(&r, id)), (Zone::Battlefield, 0));
            }
        }
        assert_eq!(r.state().turn_number, turn);
        next_main(&mut r);
        assert_eq!(r.state().objects[&blade].controller, P1);
        attack(&mut r, &[blade], P0);
        r.declare_blockers(&[]).unwrap();
        damage_round(&mut r, true, &[(blade, TargetRef::Player(P0), 1)]);
        assert!(r.between_combat_damage_steps());
        damage_round(&mut r, true, &[(blade, TargetRef::Player(P0), 1)]);
        end_combat(&mut r);
        assert_eq!(r.life(P0), 18);
    }
}

// CR 611.2c + CR 615.1: preventing damage changes no object, so a creature
// that arrives after the spell resolved is covered as source and recipient.
#[test]
fn moments_peace_and_vine_snare_cover_a_creature_that_arrives_later() {
    for name in ["Moment's Peace", "Vine Snare"] {
        let mut s = table();
        let fog = card(&mut s, P1, name, Zone::Hand);
        let viper = card(&mut s, P1, "Ambush Viper", Zone::Hand);
        let giant = card(&mut s, P0, "Hill Giant", Zone::Battlefield);
        let mut r = s.build();
        priority(&mut r, P1);
        r.cast(fog).resolve();
        assert_complete(r.state());
        priority(&mut r, P1);
        r.cast(viper).resolve();
        assert_complete(r.state());
        attack(&mut r, &[giant], P1);
        r.declare_blockers(&[(viper, giant)]).unwrap();
        damage_round(&mut r, true, &[]);
        end_combat(&mut r);
        for id in [giant, viper] {
            assert_eq!((zone(&r, id), marked(&r, id)), (Zone::Battlefield, 0));
        }
    }
}

// CR 615.12: Questing Beast makes the attacker's damage unpreventable
// while the same spell still prevents the blocker's damage.
#[test]
fn moments_peace_and_vine_snare_respect_unpreventable_combat_damage() {
    for name in ["Moment's Peace", "Vine Snare"] {
        let mut s = table();
        let fog = card(&mut s, P1, name, Zone::Hand);
        card(&mut s, P0, "Questing Beast", Zone::Battlefield);
        let bear = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let giant = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
        let mut r = s.build();
        priority(&mut r, P1);
        r.cast(fog).resolve();
        assert_complete(r.state());
        attack(&mut r, &[bear], P1);
        r.declare_blockers(&[(giant, bear)]).unwrap();
        damage_round(&mut r, true, &[(bear, TargetRef::Object(giant), 2)]);
        end_combat(&mut r);
        assert_eq!(zone(&r, bear), Zone::Battlefield);
        assert_eq!((marked(&r, bear), marked(&r, giant)), (0, 2));
    }
}

// Power is checked at damage time. The 3/5 and 5/4 distinguish it
// from toughness, and the second Baloth changes after resolution.
#[test]
fn vine_snare_checks_current_source_power_below_at_and_above_four() {
    let mut s = table();
    let snare = card(&mut s, P0, "Vine Snare", Zone::Hand);
    let pump = card(&mut s, P0, "Battlegrowth", Zone::Hand);
    let [small, four, grown, five] = [
        "Siege Mastodon",
        "Rumbling Baloth",
        "Rumbling Baloth",
        "Spined Wurm",
    ]
    .map(|n| card(&mut s, P0, n, Zone::Battlefield));
    let blocker = card(&mut s, P1, "Rumbling Baloth", Zone::Battlefield);
    let mut r = s.build();
    start(&mut r, snare);
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    finish(&mut r);
    assert_eq!(stats(&r, grown), (4, 4));
    r.cast(pump).target_object(grown).resolve();
    assert_complete(r.state());
    assert_eq!(stats(&r, grown), (5, 5));
    attack(&mut r, &[small, four, grown, five], P1);
    r.declare_blockers(&[(blocker, five)]).unwrap();
    damage_round(
        &mut r,
        true,
        &[
            (grown, TargetRef::Player(P1), 5),
            (five, TargetRef::Object(blocker), 5),
        ],
    );
    end_combat(&mut r);
    assert_eq!(r.life(P1), 15);
    assert_eq!(zone(&r, blocker), Zone::Graveyard);
    assert_eq!((zone(&r, five), marked(&r, five)), (Zone::Battlefield, 0));
}

// CR 702.19b + CR 615.1a: both three-point portions come from a
// six-power creature. Only the three-power blocker is covered.
#[test]
fn vine_snare_checks_source_power_for_each_trample_recipient() {
    let mut s = table();
    let maw = card(&mut s, P0, "Colossal Dreadmaw", Zone::Battlefield);
    let giant = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
    let snare = card(&mut s, P1, "Vine Snare", Zone::Hand);
    let mut r = s.build();
    priority(&mut r, P1);
    r.cast(snare).resolve();
    assert_complete(r.state());
    let events = split_trample(&mut r, maw, giant, 3);
    check_damage(
        &events,
        true,
        &[
            (maw, TargetRef::Object(giant), 3),
            (maw, TargetRef::Player(P1), 3),
        ],
    );
    end_combat(&mut r);
    assert_eq!(r.life(P1), 17);
    assert_eq!(zone(&r, giant), Zone::Graveyard);
    assert_eq!((zone(&r, maw), marked(&r, maw)), (Zone::Battlefield, 0));
}
