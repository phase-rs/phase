//! Printed damage census witnesses, batch C. Manticore's independent targets,
//! Maniac's and Wall's reflections, Mawloc's death replacement and Ravenous,
//! and Mammoth's entry fights use live trigger choices. Moment's Peace and
//! Vine Snare span both strikes and expire at cleanup. Opal-Eye and Spirit
//! en-Kor spend or lose their shields. Thada searches the damaged player's
//! library and grants temporary play permission. Warren-Scourge Elf tests
//! Goblin protection against blocking, targeting and damage.
//!
//! The fixture supplies every object. A fresh Oracle parse checks the same
//! definitions exercised through public GameRunner actions.

use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{CastPaymentMode, CastingVariant, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed fixture"),
    )
}

fn fund(s: &mut GameScenario, player: PlayerId) {
    let mana = [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
    ]
    .into_iter()
    .flat_map(|kind| (0..12).map(move |_| ManaUnit::new(kind, ObjectId(0), false, vec![])))
    .collect();
    s.with_mana_pool(player, mana);
}

fn table() -> GameScenario {
    funded_table(GameScenario::new())
}

fn funded_table(mut s: GameScenario) -> GameScenario {
    s.at_phase(Phase::PreCombatMain);
    fund(&mut s, P0);
    fund(&mut s, P1);
    s
}

fn settled(r: &GameRunner) {
    assert!(r.state().stack.is_empty(), "{:?}", r.state().stack);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        r.state().waiting_for
    );
}

fn zone(r: &GameRunner, id: ObjectId) -> Zone {
    r.state().objects[&id].zone
}

fn activation(source_id: ObjectId, ability_index: usize) -> GameAction {
    GameAction::ActivateAbility {
        source_id,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    }
}

fn choose(r: &mut GameRunner, target: TargetRef) {
    r.act(GameAction::ChooseTarget {
        target: Some(target),
    })
    .expect("choose the legal target");
}

fn three() -> GameScenario {
    let mut s = funded_table(GameScenario::new_n_player(3, 42));
    fund(&mut s, P2);
    s
}

fn exact<T: PartialEq + std::fmt::Debug>(actual: &[T], expected: &[T]) {
    assert_eq!(actual.len(), expected.len(), "{actual:?} vs {expected:?}");
    for item in expected {
        assert!(actual.contains(item), "{item:?} missing from {actual:?}");
    }
}

fn start(r: &mut GameRunner, object_id: ObjectId) {
    r.act(GameAction::CastSpell {
        object_id,
        card_id: r.state().objects[&object_id].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("announce spell");
}

fn targets(r: &GameRunner, expected: &[TargetRef], optional: bool) {
    let slots = match &r.state().waiting_for {
        WaitingFor::TriggerTargetSelection {
            player: P0,
            target_slots,
            ..
        }
        | WaitingFor::TargetSelection {
            player: P0,
            target_slots,
            ..
        } => target_slots,
        other => panic!("expected P0's targets, got {other:?}"),
    };
    assert_eq!(slots.len(), 1);
    assert_eq!(slots[0].optional, optional);
    exact(&slots[0].legal_targets, expected);
}

fn priority(r: &mut GameRunner, who: PlayerId) {
    for _ in 0..r.state().players.len() {
        if matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == who) {
            return;
        }
        r.pass_holding_team().expect("rotate priority");
    }
    panic!("no priority for {who:?}");
}

fn round(r: &mut GameRunner) {
    for _ in 0..r.state().players.len() {
        r.pass_holding_team().expect("pass around the table");
    }
}

fn next_main(r: &mut GameRunner) {
    let turn = r.state().turn_number;
    // Empty attacks are automatic when nobody can attack. Stop at the first
    // main phase of the next turn even if no declaration prompt appeared.
    for _ in 0..32 {
        if r.state().turn_number != turn && r.state().phase == Phase::PreCombatMain {
            break;
        }
        match r.state().waiting_for {
            WaitingFor::Priority { .. } => {
                r.pass_holding_team().expect("advance to next main");
            }
            WaitingFor::DeclareAttackers { .. } => {
                r.declare_attackers(&[]).unwrap();
            }
            ref other => panic!("unexpected prompt before next main: {other:?}"),
        }
    }
    assert_eq!(r.state().turn_number, turn + 1);
    assert_eq!(r.state().phase, Phase::PreCombatMain);
    settled(r);
}

fn tap(r: &mut GameRunner, land: ObjectId) {
    let (_, _, actions) = engine::ai_support::legal_actions_full(r.state());
    let action = actions[&land]
        .iter()
        .find(|a| matches!(a, GameAction::TapLandForMana { .. }))
        .unwrap()
        .clone();
    r.act(action).unwrap();
}

fn finish(r: &mut GameRunner) {
    r.advance_until_stack_empty();
    settled(r);
}

fn marked(r: &GameRunner, id: ObjectId) -> u32 {
    r.state().objects[&id].damage_marked(Reader::Outside)
}

fn attack(r: &mut GameRunner, attackers: &[ObjectId], defender: PlayerId) {
    r.advance_to_combat();
    let attacks: Vec<_> = attackers
        .iter()
        .map(|&id| (id, AttackTarget::Player(defender)))
        .collect();
    r.declare_attackers(&attacks).unwrap();
    round(r);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::DeclareBlockers { player, .. } if player == defender),
        "{:?}",
        r.state().waiting_for
    );
}

fn end_combat(r: &mut GameRunner) {
    r.combat_damage();
    settled(r);
    assert_eq!(r.state().phase, Phase::EndCombat);
}

fn count(r: &GameRunner, id: ObjectId, kind: CounterType) -> u32 {
    r.state().objects[&id]
        .counters(Reader::Outside)
        .get(&kind)
        .copied()
        .unwrap_or(0)
}

fn stats(r: &GameRunner, id: ObjectId) -> (i32, i32) {
    let o = &r.state().objects[&id];
    (
        o.power(Reader::Outside).unwrap(),
        o.toughness(Reader::Outside).unwrap(),
    )
}

fn walkers(s: &mut GameScenario) -> [ObjectId; 2] {
    [P0, P1].map(|p| card(s, p, "Jace Beleren", Zone::Battlefield))
}

// SHAPE. Run the production Oracle parser and keyword synthesis on the
// fixture's verbatim text, including parameterized protection and flashback.
#[test]
fn fresh_damage_clauses_match_the_printed_runtime_definitions() {
    let db = shared_card_db().unwrap();
    for (name, kind, keywords) in [
        ("Manticore of the Gauntlet", "Creature", &[][..]),
        ("Mawloc", "Creature", &["Ravenous"]),
        ("Mogg Maniac", "Creature", &[]),
        ("Moment's Peace", "Instant", &["Flashback"]),
        (
            "Opal-Eye, Konda's Yojimbo",
            "Creature",
            &["Defender", "Bushido"],
        ),
        ("Spirit en-Kor", "Creature", &["Flying"]),
        ("Thada Adel, Acquisitor", "Creature", &["Islandwalk"]),
        ("Thorn Mammoth", "Creature", &["Trample"]),
        ("Vine Snare", "Instant", &[]),
        ("Wall of Souls", "Creature", &["Defender"]),
        ("Warren-Scourge Elf", "Creature", &["Protection"]),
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
    let mut hits = vec![];
    for _ in 0..r.state().players.len() {
        for event in r.pass_holding_team().unwrap() {
            if let GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                is_combat,
                ..
            } = event
            {
                assert_eq!(is_combat, combat);
                hits.push((source_id, target, amount));
            }
        }
    }
    exact(&hits, expected);
}

fn resolve_damage(r: &mut GameRunner, source: ObjectId, expected: &[Hit]) {
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].source_id, source);
    damage_round(r, false, expected);
    settled(r);
}

fn recipients(pair: [ObjectId; 2], opponents: [PlayerId; 2]) -> [TargetRef; 4] {
    [
        TargetRef::Player(opponents[0]),
        TargetRef::Player(opponents[1]),
        TargetRef::Object(pair[0]),
        TargetRef::Object(pair[1]),
    ]
}

// CR 603.3d + CR 608.2b: losing either target leaves the other
// instruction intact. Even a walker you control is a legal second target.
#[test]
fn manticore_checks_each_target_independently() {
    for (walker, bounce_first, bounce_second) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (true, false, true),
    ] {
        let mut s = three();
        let m = card(&mut s, P0, "Manticore of the Gauntlet", Zone::Hand);
        let body = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
        let steal = card(&mut s, P0, "Mind Control", Zone::Hand);
        let enemy = card(&mut s, P2, "Hill Giant", Zone::Battlefield);
        let pair = walkers(&mut s);
        let bounce = card(&mut s, P0, "Disperse", Zone::Hand);
        let mut r = s.build();
        r.cast(steal).target_object(body).resolve();
        settled(&r);
        assert_eq!(r.state().objects[&body].controller, P0);
        r.cast(m).commit();
        round(&mut r);
        let WaitingFor::TriggerTargetSelection {
            player: P0,
            target_slots,
            ..
        } = &r.state().waiting_for
        else {
            panic!("{:?}", r.state().waiting_for)
        };
        assert_eq!(target_slots.len(), 2);
        assert!(target_slots.iter().all(|slot| !slot.optional));
        exact(
            &target_slots[0].legal_targets,
            &[body, m].map(TargetRef::Object),
        );
        exact(&target_slots[1].legal_targets, &recipients(pair, [P1, P2]));
        choose(&mut r, TargetRef::Object(body));
        let target = if walker {
            TargetRef::Object(pair[0])
        } else {
            TargetRef::Player(P2)
        };
        choose(&mut r, target.clone());
        if bounce_first || bounce_second {
            let id = if bounce_first { body } else { pair[0] };
            r.cast(bounce).target_object(id).commit();
            round(&mut r);
            assert_eq!(zone(&r, id), Zone::Hand);
        }
        if bounce_second {
            resolve_damage(&mut r, m, &[]);
        } else {
            resolve_damage(&mut r, m, &[(m, target, 3)]);
        }
        assert_eq!(
            count(&r, body, CounterType::Minus1Minus1),
            u32::from(!bounce_first)
        );
        if !bounce_first {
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
            if bounce_second {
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

// CR 603.3a + CR 120.3a + CR 120.3c: the damaged creature's
// controller chooses, even when it dies, and the full hit is reflected.
fn reflect(
    r: &mut GameRunner,
    source: ObjectId,
    pair: [ObjectId; 2],
    controller: PlayerId,
    opponents: [PlayerId; 2],
    target: TargetRef,
    amount: u32,
) {
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        ..
    } = &r.state().waiting_for
    else {
        panic!("{:?}", r.state().waiting_for)
    };
    assert_eq!(*player, controller);
    assert_eq!(target_slots.len(), 1);
    assert!(!target_slots[0].optional);
    exact(&target_slots[0].legal_targets, &recipients(pair, opponents));
    let before = [P0, P1, P2].map(|p| r.life(p));
    choose(r, target.clone());
    resolve_damage(r, source, &[(source, target.clone(), amount)]);
    for (p, life) in [P0, P1, P2].into_iter().zip(before) {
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

#[test]
fn mogg_maniac_reflects_only_its_own_combat_and_noncombat_hits() {
    for combat in [false, true] {
        let mut s = three();
        let maniac = card(&mut s, P2, "Mogg Maniac", Zone::Battlefield);
        let ray = card(&mut s, P0, "Ray of Command", Zone::Hand);
        let giant = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
        let [other, player, hit] = ["Shock"; 3].map(|n| card(&mut s, P0, n, Zone::Hand));
        let pair = walkers(&mut s);
        let mut r = s.build();
        r.cast(ray).target_object(maniac).resolve();
        settled(&r);
        assert_eq!(r.state().objects[&maniac].controller, P0);
        r.cast(other).target_object(giant).resolve();
        settled(&r);
        r.cast(player).target_player(P0).resolve();
        settled(&r);
        assert_eq!((marked(&r, giant), r.life(P0)), (2, 18));
        if combat {
            attack(&mut r, &[maniac], P1);
            r.declare_blockers(&[(giant, maniac)]).unwrap();
            damage_round(
                &mut r,
                true,
                &[
                    (giant, TargetRef::Object(maniac), 3),
                    (maniac, TargetRef::Object(giant), 1),
                ],
            );
        } else {
            r.cast(hit).target_object(maniac).commit();
            damage_round(&mut r, false, &[(hit, TargetRef::Object(maniac), 2)]);
        }
        assert_eq!(zone(&r, maniac), Zone::Graveyard);
        let (target, amount) = if combat {
            (TargetRef::Player(P2), 3)
        } else {
            (TargetRef::Object(pair[0]), 2)
        };
        reflect(&mut r, maniac, pair, P0, [P1, P2], target, amount);
    }
}

// CR 603.2: surviving the first hit neither suppresses its trigger nor
// makes the second trigger use cumulative damage.
#[test]
fn mogg_maniac_reflects_each_hit_even_when_it_survives() {
    let mut s = three();
    let maniac = card(&mut s, P0, "Mogg Maniac", Zone::Battlefield);
    let growth = card(&mut s, P0, "Giant Growth", Zone::Hand);
    let ping = card(&mut s, P1, "Prodigal Sorcerer", Zone::Battlefield);
    let shock = card(&mut s, P2, "Shock", Zone::Hand);
    let pair = walkers(&mut s);
    let mut r = s.build();
    r.cast(growth).target_object(maniac).resolve();
    settled(&r);
    priority(&mut r, P1);
    r.act(activation(ping, 0)).unwrap();
    choose(&mut r, TargetRef::Object(maniac));
    damage_round(&mut r, false, &[(ping, TargetRef::Object(maniac), 1)]);
    reflect(&mut r, maniac, pair, P0, [P1, P2], TargetRef::Player(P2), 1);
    priority(&mut r, P2);
    r.cast(shock).target_object(maniac).commit();
    damage_round(&mut r, false, &[(shock, TargetRef::Object(maniac), 2)]);
    reflect(
        &mut r,
        maniac,
        pair,
        P0,
        [P1, P2],
        TargetRef::Object(pair[1]),
        2,
    );
    assert_eq!(
        (zone(&r, maniac), marked(&r, maniac)),
        (Zone::Battlefield, 3)
    );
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
        settled(&r);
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
        reflect(&mut r, wall, pair, P1, [P0, P2], target, power);
    }
    let mut s = three();
    let wall = card(&mut s, P1, "Wall of Souls", Zone::Battlefield);
    let bolt = card(&mut s, P0, "Lightning Bolt", Zone::Hand);
    let mut r = s.build();
    r.cast(bolt).target_object(wall).commit();
    resolve_damage(&mut r, bolt, &[(bolt, TargetRef::Object(wall), 3)]);
    assert_eq!(marked(&r, wall), 3);
}

// CR 603.3d + CR 701.14a: one optional slot, and both creatures
// deal their own power. The creature entering need not be the fighter.
fn fight(r: &mut GameRunner, fighter: ObjectId, choices: &[ObjectId], selected: Option<ObjectId>) {
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player: P0, .. }
        ),
        "{:?}",
        r.state().waiting_for
    );
    targets(
        r,
        &choices
            .iter()
            .copied()
            .map(TargetRef::Object)
            .collect::<Vec<_>>(),
        true,
    );
    r.act(GameAction::ChooseTarget {
        target: selected.map(TargetRef::Object),
    })
    .unwrap();
    let hits = if let Some(id) = selected {
        vec![
            (fighter, TargetRef::Object(id), stats(r, fighter).0 as u32),
            (id, TargetRef::Object(fighter), stats(r, id).0 as u32),
        ]
    } else {
        vec![]
    };
    resolve_damage(r, fighter, &hits);
}

// CR 614.1a + CR 704.5g: even a simultaneous trade exiles only
// the chosen opponent's creature. Declining leaves both untouched.
#[test]
fn mawloc_can_skip_the_fight_or_exile_only_its_victim() {
    for accept in [false, true] {
        let mut s = three();
        let maw = card(&mut s, P0, "Mawloc", Zone::Hand);
        let friend = card(&mut s, P0, "Hill Giant", Zone::Battlefield);
        let other = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
        let victim = card(&mut s, P2, "Hill Giant", Zone::Battlefield);
        let bolt = card(&mut s, P0, "Lightning Bolt", Zone::Hand);
        let mut r = s.build();
        r.cast(maw).x(1).commit();
        round(&mut r);
        assert_eq!(stats(&r, maw), (3, 3));
        fight(&mut r, maw, &[victim, other], accept.then_some(victim));
        assert_eq!(
            zone(&r, maw),
            if accept {
                Zone::Graveyard
            } else {
                Zone::Battlefield
            }
        );
        assert_eq!(
            zone(&r, victim),
            if accept {
                Zone::Exile
            } else {
                Zone::Battlefield
            }
        );
        assert_eq!((marked(&r, friend), marked(&r, other)), (0, 0));
        r.cast(bolt).target_object(other).resolve();
        settled(&r);
        assert_eq!(zone(&r, other), Zone::Graveyard);
    }
}

// CR 700.4 + CR 514.2: the victim can die later, after Mawloc
// has gone. Cleanup ends the replacement even when it went unused.
#[test]
fn mawloc_follows_a_survivor_only_until_cleanup() {
    for expire in [false, true] {
        let mut s = table();
        let maw = card(&mut s, P0, "Mawloc", Zone::Hand);
        let victim = card(&mut s, P1, "Siege Mastodon", Zone::Battlefield);
        let other = card(&mut s, P1, "Siege Mastodon", Zone::Battlefield);
        let shock = card(&mut s, P0, "Shock", Zone::Hand);
        let [first, second] = ["Lightning Bolt"; 2].map(|n| card(&mut s, P1, n, Zone::Hand));
        let lands = ["Mountain"; 2].map(|n| card(&mut s, P1, n, Zone::Battlefield));
        card(&mut s, P1, "Forest", Zone::Library);
        let mut r = s.build();
        r.cast(maw).x(1).commit();
        round(&mut r);
        fight(&mut r, maw, &[victim, other], Some(victim));
        assert_eq!(zone(&r, maw), Zone::Graveyard);
        assert_eq!(marked(&r, victim), 3);
        if expire {
            next_main(&mut r);
            assert_eq!(marked(&r, victim), 0);
            for (land, spell) in lands.into_iter().zip([first, second]) {
                tap(&mut r, land);
                r.cast(spell).target_object(victim).resolve();
                settled(&r);
            }
        } else {
            r.cast(shock).target_object(victim).resolve();
            settled(&r);
        }
        assert_eq!(
            zone(&r, victim),
            if expire { Zone::Graveyard } else { Zone::Exile }
        );
        assert_eq!(zone(&r, other), Zone::Battlefield);
    }
}

// CR 702.156a: X sets the counters and gates a single draw.
#[test]
fn mawloc_ravenous_counts_x_not_total_power() {
    for x in [4, 5, 6] {
        let mut s = table();
        let maw = card(&mut s, P0, "Mawloc", Zone::Hand);
        card(&mut s, P1, "Squire", Zone::Battlefield);
        for n in ["Island", "Forest"] {
            card(&mut s, P0, n, Zone::Library);
        }
        let mut r = s.build();
        let top = r.state().library_of(P0)[0];
        r.cast(maw).x(x).resolve();
        settled(&r);
        assert_eq!(count(&r, maw, CounterType::Plus1Plus1), x);
        assert_eq!(r.state().players[0].hand.len(), usize::from(x >= 5));
        assert_eq!(
            zone(&r, top),
            if x >= 5 { Zone::Hand } else { Zone::Library }
        );
    }
}

#[test]
fn thorn_mammoth_fights_on_its_own_and_other_friendly_creature_entries() {
    let mut s = three();
    let mammoth = card(&mut s, P0, "Thorn Mammoth", Zone::Hand);
    let bear = card(&mut s, P1, "Ashcoat Bear", Zone::Hand);
    let first = card(&mut s, P2, "Squire", Zone::Battlefield);
    let spare = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
    let stolen = card(&mut s, P2, "Grizzly Bears", Zone::Graveyard);
    let reanimate = card(&mut s, P0, "Reanimate", Zone::Hand);
    let rock = card(&mut s, P0, "Sol Ring", Zone::Hand);
    let friend = card(&mut s, P0, "Squire", Zone::Hand);
    let mut r = s.build();
    r.cast(mammoth).commit();
    round(&mut r);
    assert!(r.state().objects[&mammoth].has_keyword(&Keyword::Trample));
    fight(&mut r, mammoth, &[first, spare], Some(first));
    assert_eq!(zone(&r, first), Zone::Graveyard);
    assert_eq!(marked(&r, mammoth), 1);
    priority(&mut r, P1);
    r.cast(bear).commit();
    round(&mut r);
    settled(&r);
    assert_eq!(zone(&r, bear), Zone::Battlefield);
    priority(&mut r, P0);
    r.cast(rock).commit();
    round(&mut r);
    settled(&r);
    assert_eq!(zone(&r, rock), Zone::Battlefield);
    r.cast(friend).commit();
    round(&mut r);
    fight(&mut r, mammoth, &[bear, spare], None);
    assert_eq!(marked(&r, mammoth), 1);
    r.cast(reanimate).target_object(stolen).commit();
    round(&mut r);
    assert_eq!(r.state().objects[&stolen].controller, P0);
    fight(&mut r, mammoth, &[bear, spare], Some(bear));
    assert_eq!(zone(&r, bear), Zone::Graveyard);
    assert_eq!(
        [mammoth, spare, friend, stolen].map(|id| marked(&r, id)),
        [3, 0, 0, 0]
    );
}

fn opal_shields(r: &mut GameRunner, opal: ObjectId, chosen: ObjectId, options: &[ObjectId]) {
    priority(r, P1);
    r.activate(opal, 0).resolve();
    let WaitingFor::DamageSourceChoice {
        player: P1,
        options: offered,
        ..
    } = &r.state().waiting_for
    else {
        panic!("{:?}", r.state().waiting_for)
    };
    exact(offered, options);
    r.act(GameAction::ChooseDamageSource { source: chosen })
        .unwrap();
    finish(r);
    assert!(r.state().objects[&opal].tapped);
    priority(r, P1);
    let before = r.state().players[1].mana_pool.total();
    r.activate(opal, 1).resolve();
    settled(r);
    assert_eq!(r.state().players[1].mana_pool.total(), before - 2);
}

fn ping(r: &mut GameRunner, source: ObjectId, target: TargetRef) {
    r.act(activation(source, 0)).unwrap();
    choose(r, target.clone());
    resolve_damage(r, source, &[(source, target, 1)]);
}

// CR 614.9 + CR 615.7 + CR 510.4: a two-point first strike moves
// in full, one point is prevented, and neither shield works a second time.
#[test]
fn opal_eye_redirects_one_whole_hit_and_prevents_one_point() {
    let mut s = table();
    let opal = card(&mut s, P1, "Opal-Eye, Konda's Yojimbo", Zone::Battlefield);
    let guard = card(&mut s, P1, "Squire", Zone::Battlefield);
    let ace = card(&mut s, P0, "Fencing Ace", Zone::Battlefield);
    let growth = card(&mut s, P0, "Battlegrowth", Zone::Hand);
    let [before, after] = ["Prodigal Sorcerer"; 2].map(|n| card(&mut s, P0, n, Zone::Battlefield));
    let mut r = s.build();
    r.cast(growth).target_object(ace).resolve();
    settled(&r);
    assert_eq!(stats(&r, ace), (2, 2));
    opal_shields(&mut r, opal, ace, &[opal, guard, ace, before, after]);
    priority(&mut r, P0);
    ping(&mut r, before, TargetRef::Player(P1));
    attack(&mut r, &[ace], P1);
    r.declare_blockers(&[]).unwrap();
    damage_round(&mut r, true, &[(ace, TargetRef::Object(opal), 1)]);
    assert!(r.between_combat_damage_steps());
    assert_eq!((marked(&r, opal), r.life(P1)), (1, 19));
    damage_round(&mut r, true, &[(ace, TargetRef::Player(P1), 2)]);
    end_combat(&mut r);
    ping(&mut r, after, TargetRef::Object(opal));
    assert_eq!((marked(&r, opal), r.life(P1)), (2, 17));
}

// CR 514.2: each unused shield expires independently.
#[test]
fn opal_eye_loses_both_unused_shields_at_cleanup() {
    let mut s = table();
    let opal = card(&mut s, P1, "Opal-Eye, Konda's Yojimbo", Zone::Battlefield);
    let [chosen, other] = ["Prodigal Sorcerer"; 2].map(|n| card(&mut s, P1, n, Zone::Battlefield));
    card(&mut s, P1, "Island", Zone::Library);
    let mut r = s.build();
    opal_shields(&mut r, opal, chosen, &[opal, chosen, other]);
    next_main(&mut r);
    ping(&mut r, chosen, TargetRef::Player(P0));
    priority(&mut r, P1);
    ping(&mut r, other, TargetRef::Object(opal));
    assert_eq!((r.life(P0), marked(&r, opal)), (19, 1));
}

// CR 702.45a: blocking adds one power and toughness before damage.
#[test]
fn opal_eye_blocks_with_bushido() {
    let mut s = table();
    let opal = card(&mut s, P1, "Opal-Eye, Konda's Yojimbo", Zone::Battlefield);
    let bear = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let mut r = s.build();
    assert!(r.state().objects[&opal].has_keyword(&Keyword::Defender));
    attack(&mut r, &[bear], P1);
    r.declare_blockers(&[(opal, bear)]).unwrap();
    finish(&mut r);
    assert_eq!(stats(&r, opal), (2, 5));
    end_combat(&mut r);
    assert_eq!(zone(&r, bear), Zone::Graveyard);
    assert_eq!(marked(&r, opal), 2);
}

// CR 614.9 + CR 616.1: two choices redirect separate points from
// the same hit. A hit elsewhere consumes neither, cleanup removes both.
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
        settled(&r);
        assert!(r.state().objects[&spirit].has_keyword(&Keyword::Flying));
        assert_eq!(r.state().objects[&guard].controller, P0);
        for id in [guard, other] {
            r.act(activation(spirit, 0)).unwrap();
            targets(&r, &[spirit, guard, other].map(TargetRef::Object), false);
            choose(&mut r, TargetRef::Object(id));
            finish(&mut r);
        }
        r.cast(stray).target_object(other).resolve();
        settled(&r);
        assert_eq!(marked(&r, other), 2);
        if expire {
            next_main(&mut r);
            tap(&mut r, land);
        } else {
            priority(&mut r, P1);
        }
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
            settled(&r);
            let hits = result
                .events
                .iter()
                .filter_map(|e| match e {
                    GameEvent::DamageDealt {
                        source_id,
                        target,
                        amount,
                        is_combat,
                        ..
                    } => {
                        assert!(!*is_combat);
                        Some((*source_id, target.clone(), *amount))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            exact(
                &hits,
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

// CR 702.34a: flashback replaces every exit from the stack, including
// Unsubstantiate returning the spell. A normal cast can return to hand.
#[test]
fn moments_peace_exiles_on_flashback_even_when_returned_from_the_stack() {
    for flashback in [true, false] {
        let mut s = table();
        let peace = card(
            &mut s,
            P0,
            "Moment's Peace",
            if flashback {
                Zone::Graveyard
            } else {
                Zone::Hand
            },
        );
        let answer = card(&mut s, P1, "Unsubstantiate", Zone::Hand);
        let mut r = s.build();
        let cast = r.cast(peace);
        if flashback {
            cast.casting_variant(CastingVariant::Flashback).commit();
        } else {
            cast.commit();
        }
        assert_eq!(zone(&r, peace), Zone::Stack);
        priority(&mut r, P1);
        r.cast(answer).target_object(peace).resolve();
        settled(&r);
        assert_eq!(
            zone(&r, peace),
            if flashback { Zone::Exile } else { Zone::Hand }
        );
        assert_eq!(zone(&r, answer), Zone::Graveyard);
    }
}

// CR 615.1a + CR 510.4 + CR 514.2: prevent both strikes, damage
// to both creatures and damage to the defender. The same double striker
// returns to its controller and connects twice on the following turn.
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
        card(&mut s, P0, "Squire", Zone::Battlefield);
        card(&mut s, P1, "Forest", Zone::Library);
        let mut r = s.build();
        r.cast(ray).target_object(blade).resolve();
        settled(&r);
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
        settled(&r);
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
    settled(&r);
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

// CR 701.23a + CR 701.23b: search only the damaged player's library.
// Failing to find still shuffles that library.
fn thada_search(
    r: &mut GameRunner,
    thada: ObjectId,
    damaged: PlayerId,
    artifacts: &[ObjectId],
    found: Option<ObjectId>,
) {
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].source_id, thada);
    round(r);
    let WaitingFor::SearchChoice {
        player: P0,
        library_owner: Some(owner),
        cards,
        count: 1,
        allows_partial_find: true,
        ..
    } = &r.state().waiting_for
    else {
        panic!("{:?}", r.state().waiting_for)
    };
    assert_eq!(*owner, damaged);
    exact(cards, artifacts);
    let result = r
        .act(GameAction::SelectCards {
            cards: found.into_iter().collect(),
        })
        .unwrap();
    settled(r);
    let shuffles = result
        .events
        .iter()
        .filter_map(|e| match e {
            GameEvent::PlayerPerformedAction {
                player_id,
                action: PlayerActionKind::ShuffledLibrary,
                ..
            } => Some(*player_id),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(shuffles, [damaged]);
    for &id in artifacts {
        assert_eq!(
            zone(r, id),
            if Some(id) == found {
                Zone::Exile
            } else {
                Zone::Library
            }
        );
    }
    end_combat(r);
    r.advance_to_phase(Phase::PostCombatMain);
    assert_eq!(r.state().phase, Phase::PostCombatMain);
    settled(r);
}

fn can_cast(r: &GameRunner, id: ObjectId) -> bool {
    engine::ai_support::legal_actions(r.state())
        .iter()
        .any(|a| matches!(a, GameAction::CastSpell { object_id, .. } if *object_id == id))
}

// CR 702.14c + CR 603.3a: the defending Island rules out only
// Thada. Even when stolen, she gives her controller the paid cast.
#[test]
fn thada_searches_the_player_hit_and_only_grants_the_found_card_this_turn() {
    for cast_now in [true, false] {
        let mut s = three();
        let thada = card(
            &mut s,
            if cast_now { P1 } else { P0 },
            "Thada Adel, Acquisitor",
            Zone::Battlefield,
        );
        let ray = card(&mut s, P0, "Ray of Command", Zone::Hand);
        let bear = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let guard = card(&mut s, P2, "Hill Giant", Zone::Battlefield);
        card(&mut s, P2, "Island", Zone::Battlefield);
        card(&mut s, P1, "Squire", Zone::Battlefield);
        let land = card(&mut s, P0, "Forest", Zone::Battlefield);
        let spare_land = card(&mut s, P0, "Mountain", Zone::Battlefield);
        let control = card(&mut s, P0, "Sol Ring", Zone::Hand);
        let own = card(&mut s, P0, "Mind Stone", Zone::Library);
        let others =
            ["Sol Ring", "Mind Stone", "Ornithopter"].map(|n| card(&mut s, P1, n, Zone::Library));
        let [stone, ring] = ["Mind Stone", "Sol Ring"].map(|n| card(&mut s, P2, n, Zone::Library));
        let forest = card(&mut s, P2, "Forest", Zone::Library);
        let mut r = s.build();
        if cast_now {
            r.cast(ray).target_object(thada).resolve();
            settled(&r);
            assert_eq!(r.state().objects[&thada].controller, P0);
        }
        attack(&mut r, &[thada, bear], P2);
        let WaitingFor::DeclareBlockers {
            valid_block_targets,
            ..
        } = &r.state().waiting_for
        else {
            unreachable!()
        };
        exact(&valid_block_targets[&guard], &[bear]);
        r.declare_blockers(&[]).unwrap();
        damage_round(
            &mut r,
            true,
            &[thada, bear].map(|id| (id, TargetRef::Player(P2), 2)),
        );
        thada_search(&mut r, thada, P2, &[stone, ring], Some(ring));
        for id in [own, forest, others[0], others[1], others[2]] {
            assert_eq!(zone(&r, id), Zone::Library);
        }
        tap(&mut r, land);
        assert!(can_cast(&r, ring));
        assert!(!can_cast(&r, stone));
        if cast_now {
            r.cast(ring).resolve();
            settled(&r);
            assert_eq!(r.state().players[0].mana_pool.total(), 0);
            let obj = &r.state().objects[&ring];
            assert_eq!(
                (obj.zone, obj.owner, obj.controller),
                (Zone::Battlefield, P2, P0)
            );
        } else {
            // CR 514.2: compare in another legal main phase with mana and
            // a castable copy in hand, then fail the next search with the same Thada.
            for _ in 0..3 {
                next_main(&mut r);
            }
            priority(&mut r, P0);
            tap(&mut r, land);
            assert!(can_cast(&r, control));
            assert!(!can_cast(&r, ring));
            attack(&mut r, &[thada], P1);
            r.declare_blockers(&[]).unwrap();
            damage_round(&mut r, true, &[(thada, TargetRef::Player(P1), 2)]);
            let remaining = others
                .into_iter()
                .filter(|id| zone(&r, *id) == Zone::Library)
                .collect::<Vec<_>>();
            assert_eq!(remaining.len(), 2);
            thada_search(&mut r, thada, P1, &remaining, None);
            assert_eq!(zone(&r, ring), Zone::Exile);
            // The second main needs fresh mana for the permission control.
            tap(&mut r, spare_land);
            assert!(can_cast(&r, control));
            assert!(!can_cast(&r, ring));
        }
    }
}

// CR 603.2 + CR 614.9: "a player" includes her own controller.
// Combat against a creature, another attacker connecting and a noncombat
// hit by Thada herself are separate negatives.
#[test]
fn thada_requires_her_own_combat_damage_to_a_player() {
    for redirect in [true, false] {
        let mut s = three();
        let thada = card(&mut s, P0, "Thada Adel, Acquisitor", Zone::Battlefield);
        let bear = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let guard = card(&mut s, P2, "Squire", Zone::Battlefield);
        let way = card(&mut s, P2, "Harm's Way", Zone::Hand);
        let mine = ["Sol Ring", "Mind Stone"].map(|n| card(&mut s, P0, n, Zone::Library));
        card(&mut s, P2, "Sol Ring", Zone::Library);
        let mut r = s.build();
        if redirect {
            priority(&mut r, P2);
            r.cast(way).target_player(P0).resolve();
            let WaitingFor::DamageSourceChoice {
                player: P2,
                options,
                ..
            } = &r.state().waiting_for
            else {
                panic!("{:?}", r.state().waiting_for)
            };
            exact(options, &[thada, bear, guard]);
            r.act(GameAction::ChooseDamageSource { source: thada })
                .unwrap();
            finish(&mut r);
        }
        attack(&mut r, &[thada, bear], P2);
        let WaitingFor::DeclareBlockers {
            valid_block_targets,
            ..
        } = &r.state().waiting_for
        else {
            unreachable!()
        };
        exact(&valid_block_targets[&guard], &[bear, thada]);
        if redirect {
            r.declare_blockers(&[]).unwrap();
            damage_round(
                &mut r,
                true,
                &[
                    (thada, TargetRef::Player(P0), 2),
                    (bear, TargetRef::Player(P2), 2),
                ],
            );
            thada_search(&mut r, thada, P0, &mine, None);
        } else {
            r.declare_blockers(&[(guard, thada)]).unwrap();
            damage_round(
                &mut r,
                true,
                &[
                    (thada, TargetRef::Object(guard), 2),
                    (guard, TargetRef::Object(thada), 1),
                    (bear, TargetRef::Player(P2), 2),
                ],
            );
            settled(&r);
            assert_eq!(zone(&r, guard), Zone::Graveyard);
        }
    }
    let mut s = three();
    let thada = card(&mut s, P0, "Thada Adel, Acquisitor", Zone::Battlefield);
    let gift = card(&mut s, P0, "Psionic Gift", Zone::Hand);
    card(&mut s, P2, "Sol Ring", Zone::Library);
    let mut r = s.build();
    r.cast(gift).target_object(thada).resolve();
    settled(&r);
    ping(&mut r, thada, TargetRef::Player(P2));
}

// CR 702.16f: all three blockers are red ground creatures. Both
// Goblins can block the ordinary attacker, only the Giant can block Elf.
#[test]
fn warren_scourge_elf_excludes_only_goblin_blockers() {
    let mut s = table();
    let elf = card(&mut s, P0, "Warren-Scourge Elf", Zone::Battlefield);
    let bear = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let [piker, goblin, giant] = ["Goblin Piker", "Raging Goblin", "Hill Giant"]
        .map(|n| card(&mut s, P1, n, Zone::Battlefield));
    let mut r = s.build();
    attack(&mut r, &[elf, bear], P1);
    let WaitingFor::DeclareBlockers {
        valid_block_targets,
        ..
    } = &r.state().waiting_for
    else {
        unreachable!()
    };
    for id in [piker, goblin] {
        exact(&valid_block_targets[&id], &[bear]);
    }
    exact(&valid_block_targets[&giant], &[elf, bear]);
    r.declare_blockers(&[(giant, elf), (piker, bear)]).unwrap();
    end_combat(&mut r);
    assert_eq!(marked(&r, giant), 1);
    for id in [elf, bear, piker] {
        assert_eq!(zone(&r, id), Zone::Graveyard);
    }
}

// CR 702.16b + CR 702.16e: the same Aura grants each red source
// its ping. Blocking a second copy tests damage independently of targeting.
#[test]
fn warren_scourge_elf_checks_the_ability_source_and_combat_damage_source() {
    for (name, goblin) in [
        ("Goblin Piker", true),
        ("Raging Goblin", true),
        ("Hill Giant", false),
    ] {
        let mut s = table();
        let attacker = card(&mut s, P0, name, Zone::Battlefield);
        let pinger = card(&mut s, P0, name, Zone::Battlefield);
        let gift = card(&mut s, P0, "Psionic Gift", Zone::Hand);
        let [target, blocker] =
            ["Warren-Scourge Elf"; 2].map(|n| card(&mut s, P1, n, Zone::Battlefield));
        let other = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
        let mut r = s.build();
        r.cast(gift).target_object(pinger).resolve();
        settled(&r);
        r.act(activation(pinger, 0)).unwrap();
        let mut legal = vec![
            TargetRef::Player(P0),
            TargetRef::Player(P1),
            TargetRef::Object(attacker),
            TargetRef::Object(pinger),
            TargetRef::Object(other),
        ];
        if !goblin {
            legal.extend([target, blocker].map(TargetRef::Object));
        }
        targets(&r, &legal, false);
        let chosen = TargetRef::Object(if goblin { other } else { target });
        choose(&mut r, chosen.clone());
        resolve_damage(&mut r, pinger, &[(pinger, chosen, 1)]);
        assert_eq!(
            zone(&r, target),
            if goblin {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            }
        );
        attack(&mut r, &[attacker], P1);
        r.declare_blockers(&[(blocker, attacker)]).unwrap();
        let mut hits = vec![(blocker, TargetRef::Object(attacker), 1)];
        if !goblin {
            hits.push((attacker, TargetRef::Object(blocker), 3));
        }
        damage_round(&mut r, true, &hits);
        end_combat(&mut r);
        assert_eq!(
            zone(&r, blocker),
            if goblin {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            }
        );
        assert_eq!(
            zone(&r, attacker),
            if goblin {
                Zone::Graveyard
            } else {
                Zone::Battlefield
            }
        );
    }
}
