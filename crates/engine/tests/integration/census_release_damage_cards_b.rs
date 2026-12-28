//! Printed damage census witnesses, batch B.
//!
//! Festival of the Guildpact spends X across hits and Lancers en-Kor
//! redirects one point. Both shields expire at cleanup. Fireblade Artist
//! targets after sacrifice and Frilled Deathspitter after taking damage.
//! Flames of the Raze-Boar follows the target's controller, Flowstone
//! Salamander its own blocker. Grenzo's Ruffians spreads combat damage
//! to the remaining opponents. Hakka, Whispering Raven returns to its owner
//! before its controller scries. Ill-Gotten Inheritance separates upkeep
//! from its paid drain. Intervention of Keranos lasts through extra combat.
//! Jeska and Kamahl hits opponents, battles and planeswalkers.
//!
//! All gameplay uses GameRunner actions and printed cards from the shared
//! fixture. The fresh parse check ties those runtime witnesses to Oracle text.

use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ChosenAttribute, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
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

fn targets(r: &GameRunner, expected: &[TargetRef]) {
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
    assert!(!slots[0].optional);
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
            WaitingFor::DeclareAttackers { player: P0, .. } => {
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

fn decide(r: &mut GameRunner, accept: bool) {
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::DecideOptionalEffect { accept }).unwrap();
}

// SHAPE: compare the freshly parsed spell, activation or trigger to the
// definition actually exercised below. Melee adds a separate attack trigger
// during database synthesis, after Oracle parsing.
#[test]
fn fresh_damage_clauses_match_the_printed_runtime_definitions() {
    let db = shared_card_db().unwrap();
    for (name, kind, keywords) in [
        ("Festival of the Guildpact", "Instant", &[][..]),
        ("Fireblade Artist", "Creature", &["Haste"]),
        ("Flames of the Raze-Boar", "Instant", &[]),
        ("Flowstone Salamander", "Creature", &[]),
        ("Frilled Deathspitter", "Creature", &[]),
        ("Grenzo's Ruffians", "Creature", &["Melee"]),
        ("Hakka, Whispering Raven", "Creature", &["Flying"]),
        ("Ill-Gotten Inheritance", "Enchantment", &[]),
        ("Intervention of Keranos", "Sorcery", &[]),
        ("Jeska and Kamahl", "Creature", &["Haste", "First strike"]),
        ("Lancers en-Kor", "Creature", &["Trample"]),
    ] {
        let face = db.get_face_by_name(name).unwrap();
        let parsed = engine::parser::oracle::parse_oracle_text(
            face.oracle_text.as_deref().unwrap(),
            name,
            &keywords.iter().map(|k| k.to_string()).collect::<Vec<_>>(),
            &[kind.into()],
            &face.card_type.subtypes,
        );
        assert!(
            !parsed.abilities.is_empty() || !parsed.triggers.is_empty(),
            "{name}"
        );
        assert_eq!(parsed.abilities, face.abilities, "{name}");
        let mut fresh = face.clone();
        fresh.triggers = parsed.triggers;
        engine::database::synthesis::synthesize_melee(&mut fresh);
        assert_eq!(fresh.triggers, face.triggers, "{name}");
    }
}

fn select(r: &mut GameRunner, id: ObjectId) {
    r.act(GameAction::SelectCards { cards: vec![id] }).unwrap();
}

fn lives(r: &GameRunner) -> [i32; 3] {
    [P0, P1, P2].map(|p| r.life(p))
}

// CR 615.7: damage to other recipients spends none of X. Hits from
// different sources share the remaining points, including a partial hit.
#[test]
fn festival_draws_once_and_spends_only_the_announced_x() {
    for x in [0, 1, 3, 5, 7, 8] {
        let mut s = table();
        let festival = card(&mut s, P0, "Festival of the Guildpact", Zone::Hand);
        let body = card(&mut s, P0, "Hill Giant", Zone::Battlefield);
        let [other, creature, first, second] =
            ["Shock"; 4].map(|n| card(&mut s, P0, n, Zone::Hand));
        let bolt = card(&mut s, P1, "Lightning Bolt", Zone::Hand);
        for name in ["Forest", "Island"] {
            card(&mut s, P0, name, Zone::Library);
        }
        let mut r = s.build();
        let top = r.state().library_of(P0)[0];
        r.cast(festival).x(x).resolve().assert_hand_drawn(P0, 1);
        settled(&r);
        assert_eq!(zone(&r, top), Zone::Hand);
        r.cast(other).target_player(P1).resolve();
        settled(&r);
        r.cast(creature).target_object(body).resolve();
        settled(&r);
        assert_eq!((r.life(P1), marked(&r, body)), (18, 2));
        for (spell, total) in [(first, 2), (second, 4), (bolt, 7)] {
            if spell == bolt {
                priority(&mut r, P1);
            }
            r.cast(spell).target_player(P0).resolve();
            settled(&r);
            assert_eq!(
                r.life(P0),
                20 - (total - x as i32).max(0),
                "X={x}, damage={total}"
            );
        }
    }
}

// CR 514.2: cleanup ends even a completely unused shield.
#[test]
fn festival_expires_with_all_or_some_points_left() {
    for used in [false, true] {
        let mut s = table();
        let festival = card(&mut s, P0, "Festival of the Guildpact", Zone::Hand);
        let before = card(&mut s, P0, "Shock", Zone::Hand);
        let after = card(&mut s, P1, "Shock", Zone::Hand);
        let land = card(&mut s, P1, "Mountain", Zone::Battlefield);
        for player in [P0, P1] {
            card(&mut s, player, "Island", Zone::Library);
        }
        let mut r = s.build();
        r.cast(festival).x(3).resolve().assert_hand_drawn(P0, 1);
        settled(&r);
        if used {
            r.cast(before).target_player(P0).resolve();
            settled(&r);
            assert_eq!(zone(&r, before), Zone::Graveyard);
        }
        assert_eq!(r.life(P0), 20);
        next_main(&mut r);
        tap(&mut r, land);
        r.cast(after).target_player(P0).resolve();
        settled(&r);
        assert_eq!(r.life(P0), 18);
    }
}

// CR 614.9 + CR 514.2: the next point moves to the chosen creature.
// Another recipient doesn't consume it and cleanup removes an unused effect.
#[test]
fn lancers_redirects_one_point_once_or_expires_unused() {
    for expire in [false, true] {
        let mut s = table();
        let lancers = card(&mut s, P0, "Lancers en-Kor", Zone::Battlefield);
        let guard = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
        let steal = card(&mut s, P0, "Mind Control", Zone::Hand);
        let other = card(&mut s, P0, "Siege Mastodon", Zone::Battlefield);
        let ping = card(&mut s, P1, "Prodigal Sorcerer", Zone::Battlefield);
        let stray = card(&mut s, P0, "Shock", Zone::Hand);
        let hit = card(&mut s, P1, "Shock", Zone::Hand);
        let land = card(&mut s, P1, "Mountain", Zone::Battlefield);
        card(&mut s, P1, "Forest", Zone::Library);
        let mut r = s.build();
        r.cast(steal).target_object(guard).resolve();
        settled(&r);
        assert_eq!(r.state().objects[&guard].controller, P0);
        assert!(r.state().objects[&lancers].has_keyword(&Keyword::Trample));
        r.act(activation(lancers, 0)).unwrap();
        targets(&r, &[lancers, guard, other].map(TargetRef::Object));
        choose(&mut r, TargetRef::Object(guard));
        finish(&mut r);
        r.cast(stray).target_object(other).resolve();
        settled(&r);
        assert_eq!((marked(&r, other), marked(&r, guard)), (2, 0));
        if expire {
            next_main(&mut r);
            tap(&mut r, land);
        } else {
            priority(&mut r, P1);
        }
        start(&mut r, hit);
        choose(&mut r, TargetRef::Object(lancers));
        if expire {
            resolve_hit(&mut r, hit, TargetRef::Object(lancers), 2);
        } else {
            resolve_hits(
                &mut r,
                hit,
                &[lancers, guard].map(|id| (TargetRef::Object(id), 1)),
            );
        }
        assert_eq!(
            (marked(&r, lancers), marked(&r, guard)),
            if expire { (2, 0) } else { (1, 1) }
        );
        if !expire {
            priority(&mut r, P1);
            r.activate(ping, 0).target_object(lancers).resolve();
            settled(&r);
            assert_eq!((marked(&r, lancers), marked(&r, guard)), (2, 1));
        }
    }
}

// CR 601.2c + CR 608.2c: only an opponent's creature can be selected.
// The second instruction sees the stolen target's current controller.
#[test]
fn flames_hits_only_the_other_creatures_of_the_targets_controller_at_four_power() {
    for (name, power, pump) in [
        ("Siege Mastodon", 3, false),
        ("Siege Mastodon", 3, true),
        ("Rumbling Baloth", 4, false),
        ("Spined Wurm", 5, false),
    ] {
        let mut s = three();
        let spell = card(&mut s, P0, "Flames of the Raze-Boar", Zone::Hand);
        let own = card(&mut s, P0, name, Zone::Battlefield);
        let growth = card(&mut s, P0, "Giant Growth", Zone::Hand);
        let small = card(&mut s, P0, "Squire", Zone::Battlefield);
        let target = card(&mut s, P2, "Ancient Brontodon", Zone::Battlefield);
        let theft = card(&mut s, P1, "Ray of Command", Zone::Hand);
        let a = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
        let b = card(&mut s, P1, "Giant Spider", Zone::Battlefield);
        let third = card(&mut s, P2, "Gigantosaurus", Zone::Battlefield);
        let mut r = s.build();
        assert_eq!(r.state().objects[&own].power(Reader::Outside), Some(power));
        start(&mut r, spell);
        targets(&r, &[target, a, b, third].map(TargetRef::Object));
        choose(&mut r, TargetRef::Object(target));
        priority(&mut r, P1);
        start(&mut r, theft);
        choose(&mut r, TargetRef::Object(target));
        round(&mut r);
        if pump {
            priority(&mut r, P0);
            start(&mut r, growth);
            choose(&mut r, TargetRef::Object(own));
            round(&mut r);
            assert_eq!(r.state().objects[&own].power(Reader::Outside), Some(6));
        }
        let mut hits = vec![(TargetRef::Object(target), 4)];
        if power >= 4 || pump {
            hits.extend([a, b].map(|id| (TargetRef::Object(id), 2)));
        }
        resolve_hits(&mut r, spell, &hits);
        assert_eq!(r.state().objects[&target].controller, P1);
        let splash = if power >= 4 || pump { 2 } else { 0 };
        assert_eq!(
            [target, a, b, third, own, small].map(|id| marked(&r, id)),
            [4, splash, splash, 0, 0, 0]
        );
    }
}

// CR 602.2b + CR 601.2c: blocking another attacker doesn't qualify.
#[test]
fn flowstone_salamander_can_only_ping_its_own_blocker() {
    let mut s = table();
    let source = card(&mut s, P0, "Flowstone Salamander", Zone::Battlefield);
    let other = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let [a, b, c, idle] = ["Hill Giant"; 4].map(|n| card(&mut s, P1, n, Zone::Battlefield));
    let land = card(&mut s, P0, "Mountain", Zone::Battlefield);
    let mut r = s.build();
    let err = r.act(activation(source, 0)).expect_err("no blockers yet");
    assert!(format!("{err:?}").contains("No legal targets"), "{err:?}");
    settled(&r);
    attack(&mut r, &[source, other], P1);
    r.declare_blockers(&[(a, other), (b, source), (c, source)])
        .unwrap();
    tap(&mut r, land);
    r.act(activation(source, 0)).unwrap();
    targets(&r, &[b, c].map(TargetRef::Object));
    choose(&mut r, TargetRef::Object(c));
    resolve_hit(&mut r, source, TargetRef::Object(c), 1);
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    assert_eq!([a, b, c, idle].map(|id| marked(&r, id)), [0, 0, 1, 0]);
}

// CR 120.2b: life loss alone would not prove the named source dealt damage.
fn resolve_hit(r: &mut GameRunner, source: ObjectId, recipient: TargetRef, points: u32) {
    resolve_hits(r, source, &[(recipient, points)]);
}

fn resolve_hits(r: &mut GameRunner, source: ObjectId, expected: &[(TargetRef, u32)]) {
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].source_id, source);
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
                assert_eq!(source_id, source);
                assert!(!is_combat);
                hits.push((target, amount));
            }
        }
    }
    settled(r);
    exact(&hits, expected);
}

fn walkers(s: &mut GameScenario) -> [ObjectId; 2] {
    [P0, P1].map(|p| card(s, p, "Jace Beleren", Zone::Battlefield))
}

// CR 603.3d + CR 120.3a + CR 120.3c: both opponents and both walkers
// are legal. Only the selected player or permanent takes the hit.
fn opponent_or_walker(
    r: &mut GameRunner,
    source: ObjectId,
    walkers: [ObjectId; 2],
    target: TargetRef,
) {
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
        &[
            TargetRef::Player(P1),
            TargetRef::Player(P2),
            TargetRef::Object(walkers[0]),
            TargetRef::Object(walkers[1]),
        ],
    );
    let before = lives(r);
    choose(r, target.clone());
    resolve_hit(r, source, target.clone(), 2);
    assert_eq!(
        lives(r),
        [P0, P1, P2]
            .map(|p| before[p.0 as usize] - if target == TargetRef::Player(p) { 2 } else { 0 })
    );
    for id in walkers {
        assert_eq!(
            r.state().objects[&id].loyalty(Reader::Outside),
            Some(if target == TargetRef::Object(id) {
                1
            } else {
                3
            })
        );
    }
}

// CR 603.5 + CR 603.12: the may decision comes on resolution. The
// reflexive ability has no target until the sacrifice actually happens.
#[test]
fn fireblade_artist_targets_only_after_a_chosen_sacrifice() {
    for (controller, accept, hit_player) in [
        (P1, false, false),
        (P0, false, false),
        (P0, true, true),
        (P0, true, false),
    ] {
        let mut s = three();
        s.at_phase(Phase::Untap);
        let artist = card(&mut s, controller, "Fireblade Artist", Zone::Battlefield);
        let fodder = card(&mut s, controller, "Grizzly Bears", Zone::Battlefield);
        let other = card(&mut s, P2, "Hill Giant", Zone::Battlefield);
        let pair = walkers(&mut s);
        let mut r = s.build();
        r.advance_to_upkeep();
        assert_eq!(r.state().phase, Phase::Upkeep);
        if controller == P0 {
            assert_eq!(r.state().stack.len(), 1);
            assert_eq!(r.state().stack[0].source_id, artist);
            round(&mut r);
            decide(&mut r, accept);
        }
        if accept {
            let WaitingFor::EffectZoneChoice {
                player: P0,
                cards,
                count: 1,
                zone: Zone::Battlefield,
                up_to: false,
                ..
            } = &r.state().waiting_for
            else {
                panic!("sacrifice choice: {:?}", r.state().waiting_for)
            };
            exact(cards, &[artist, fodder]);
            select(&mut r, fodder);
            assert_eq!(zone(&r, fodder), Zone::Graveyard);
            assert_eq!(lives(&r), [20; 3]);
            let target = if hit_player {
                TargetRef::Player(P2)
            } else {
                TargetRef::Object(pair[0])
            };
            opponent_or_walker(&mut r, artist, pair, target);
        } else {
            settled(&r);
            assert_eq!(zone(&r, fodder), Zone::Battlefield);
            assert_eq!(lives(&r), [20; 3]);
            assert_eq!(
                pair.map(|id| r.state().objects[&id].loyalty(Reader::Outside)),
                [Some(3); 2]
            );
        }
        assert_eq!(zone(&r, artist), Zone::Battlefield);
        assert_eq!(zone(&r, other), Zone::Battlefield);
    }
}

// CR 702.10b: a newly cast Artist can join combat immediately.
#[test]
fn fireblade_artist_attacks_on_entry() {
    let mut s = table();
    let artist = card(&mut s, P0, "Fireblade Artist", Zone::Hand);
    card(&mut s, P1, "Squire", Zone::Battlefield);
    let mut r = s.build();
    r.cast(artist).resolve();
    settled(&r);
    attack(&mut r, &[artist], P1);
    r.declare_blockers(&[]).unwrap();
    r.combat_damage();
    settled(&r);
    assert_eq!(r.life(P1), 18);
}

// CR 603.2 + CR 603.3a: only damage to the Dinosaur counts. Its
// controller chooses even when a lethal hit sends it to its owner's graveyard.
#[test]
fn deathspitter_reacts_once_to_combat_or_noncombat_damage_to_itself() {
    for combat in [false, true] {
        let mut s = three();
        let dino = card(&mut s, P2, "Frilled Deathspitter", Zone::Battlefield);
        let ray = card(&mut s, P0, "Ray of Command", Zone::Hand);
        let blocker = card(&mut s, P1, "Squire", Zone::Battlefield);
        let body = card(&mut s, P0, "Hill Giant", Zone::Battlefield);
        let [self_hit, other, hit] = ["Shock"; 3].map(|n| card(&mut s, P0, n, Zone::Hand));
        let pair = walkers(&mut s);
        let mut r = s.build();
        r.cast(ray).target_object(dino).resolve();
        settled(&r);
        assert_eq!(r.state().objects[&dino].controller, P0);
        r.cast(self_hit).target_player(P0).resolve();
        settled(&r);
        r.cast(other).target_object(body).resolve();
        settled(&r);
        assert_eq!((r.life(P0), marked(&r, body)), (18, 2));
        if combat {
            attack(&mut r, &[dino], P1);
            r.declare_blockers(&[(blocker, dino)]).unwrap();
            round(&mut r);
            assert_eq!(marked(&r, dino), 1);
            assert_eq!(zone(&r, blocker), Zone::Graveyard);
            opponent_or_walker(&mut r, dino, pair, TargetRef::Object(pair[1]));
        } else {
            start(&mut r, hit);
            choose(&mut r, TargetRef::Object(dino));
            round(&mut r);
            assert_eq!(zone(&r, dino), Zone::Graveyard);
            opponent_or_walker(&mut r, dino, pair, TargetRef::Player(P2));
        }
    }
}

fn duel_with_siege(
    mut s: GameScenario,
    controller: PlayerId,
    phase: Phase,
) -> (GameRunner, ObjectId) {
    let id = card(
        &mut s,
        controller,
        "Invasion of Zendikar",
        Zone::Battlefield,
    );
    // add_real_card abandons the protector prompt with priority at the
    // controller. Restore the active player's window after placement.
    s.at_phase(phase);
    let mut r = s.build();
    // CR 310.12a + CR 310.4b: Model an already-entered Siege in a duel.
    let protector = if controller == P0 { P1 } else { P0 };
    let siege = r.state_mut().objects.get_mut(&id).unwrap();
    siege
        .chosen_attributes
        .push(ChosenAttribute::Player(protector));
    siege
        .counters_mut(Reader::Outside)
        .insert(CounterType::Defense, 3);
    assert_eq!(siege.protector(), Some(protector));
    assert_eq!(r.state().waiting_for, WaitingFor::Priority { player: P0 });
    (r, id)
}

// CR 603.12 + CR 603.3d: even sacrificing Artist itself creates the
// reflexive trigger. Neither it nor Enrage can target a battle.
#[test]
fn artist_and_deathspitter_exclude_battles_from_their_damage_targets() {
    let mut s = table();
    let artist = card(&mut s, P0, "Fireblade Artist", Zone::Battlefield);
    let dino = card(&mut s, P0, "Frilled Deathspitter", Zone::Battlefield);
    let ping = card(&mut s, P0, "Prodigal Sorcerer", Zone::Battlefield);
    let walker = card(&mut s, P1, "Jace Beleren", Zone::Battlefield);
    let (mut r, siege) = duel_with_siege(s, P1, Phase::Untap);
    r.advance_to_upkeep();
    round(&mut r);
    decide(&mut r, true);
    let WaitingFor::EffectZoneChoice {
        player: P0,
        cards,
        count: 1,
        up_to: false,
        zone: Zone::Battlefield,
        ..
    } = &r.state().waiting_for
    else {
        panic!("expected a sacrifice, got {:?}", r.state().waiting_for)
    };
    exact(cards, &[artist, dino, ping]);
    select(&mut r, artist);
    assert_eq!(zone(&r, artist), Zone::Graveyard);
    let legal = [TargetRef::Player(P1), TargetRef::Object(walker)];
    targets(&r, &legal);
    choose(&mut r, TargetRef::Object(walker));
    resolve_hit(&mut r, artist, TargetRef::Object(walker), 2);
    assert_eq!(r.state().objects[&walker].loyalty(Reader::Outside), Some(1));

    r.act(activation(ping, 0)).unwrap();
    choose(&mut r, TargetRef::Object(dino));
    round(&mut r);
    assert_eq!(marked(&r, dino), 1);
    targets(&r, &legal);
    choose(&mut r, TargetRef::Player(P1));
    resolve_hit(&mut r, dino, TargetRef::Player(P1), 2);
    assert_eq!(r.life(P1), 18);
    assert_eq!(zone(&r, siege), Zone::Battlefield);
    assert_eq!(r.state().objects[&siege].defense(Reader::Outside), Some(3));
}

// CR 702.10c + CR 602.2b + CR 120.3h: tap immediately, including for a
// battle. Use a duel for the Siege so it has a unique legal protector.
#[test]
fn jeska_and_kamahl_taps_for_two_to_exactly_the_printed_target_classes() {
    for choice in 0..5 {
        let siege = choice >= 3;
        let mut s = if siege { table() } else { three() };
        let source = card(&mut s, P0, "Jeska and Kamahl", Zone::Hand);
        let pair = walkers(&mut s);
        let body = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
        let mut legal = vec![
            TargetRef::Player(P1),
            TargetRef::Object(pair[0]),
            TargetRef::Object(pair[1]),
        ];
        let (mut r, battle) = if siege {
            let controller = if choice == 3 { P0 } else { P1 };
            let (runner, id) = duel_with_siege(s, controller, Phase::PreCombatMain);
            (runner, Some(id))
        } else {
            (s.build(), None)
        };
        legal.push(battle.map_or(TargetRef::Player(P2), TargetRef::Object));
        let target = match choice {
            0 => TargetRef::Player(P2),
            1 | 2 => legal[choice].clone(),
            _ => TargetRef::Object(battle.unwrap()),
        };
        r.cast(source).resolve();
        settled(&r);
        assert!(r.state().objects[&source].has_keyword(&Keyword::FirstStrike));
        r.act(activation(source, 0)).unwrap();
        targets(&r, &legal);
        choose(&mut r, target.clone());
        assert!(r.state().objects[&source].tapped);
        resolve_hit(&mut r, source, target.clone(), 2);
        assert_eq!(marked(&r, body), 0);
        assert_eq!((r.life(P0), r.life(P1)), (20, 20));
        if let Some(id) = battle {
            assert_eq!(r.state().objects[&id].defense(Reader::Outside), Some(1));
        } else {
            assert_eq!(r.life(P2), if choice == 0 { 18 } else { 20 });
        }
        for id in pair {
            assert_eq!(
                r.state().objects[&id].loyalty(Reader::Outside),
                Some(if target == TargetRef::Object(id) {
                    1
                } else {
                    3
                })
            );
        }
    }
}

// CR 503.1a + CR 602.2b + CR 601.2h: one gain for the whole upkeep,
// then mana and the enchantment itself are spent before the drain resolves.
#[test]
fn ill_gotten_inheritance_drains_each_opponent_then_only_the_chosen_one() {
    for controller in [P0, P1] {
        let mut s = GameScenario::new_n_player(3, 42);
        s.at_phase(Phase::Untap);
        let source = card(
            &mut s,
            controller,
            "Ill-Gotten Inheritance",
            Zone::Battlefield,
        );
        let steal = card(&mut s, P0, "Steal Enchantment", Zone::Hand);
        let blue = ["Island"; 2].map(|n| card(&mut s, P0, n, Zone::Battlefield));
        card(&mut s, P0, "Forest", Zone::Library);
        let lands = ["Swamp", "Island", "Island", "Island", "Island", "Island"]
            .map(|n| card(&mut s, P0, n, Zone::Battlefield));
        card(&mut s, P1, "Jace Beleren", Zone::Battlefield);
        card(&mut s, P2, "Hill Giant", Zone::Battlefield);
        let mut r = s.build();
        r.advance_to_upkeep();
        assert_eq!(r.state().phase, Phase::Upkeep);
        if controller == P1 {
            settled(&r);
            assert_eq!(lives(&r), [20; 3]);
            r.advance_to_phase(Phase::PreCombatMain);
            for land in blue {
                tap(&mut r, land);
            }
            r.cast(steal).target_object(source).resolve();
            settled(&r);
            assert_eq!(r.state().objects[&source].controller, P0);
        } else {
            assert_eq!(r.state().stack.len(), 1);
            assert_eq!(r.state().stack[0].source_id, source);
            resolve_hits(
                &mut r,
                source,
                &[(TargetRef::Player(P1), 1), (TargetRef::Player(P2), 1)],
            );
            assert_eq!(lives(&r), [21, 19, 19]);
        }
        let before = lives(&r);
        assert_eq!(zone(&r, source), Zone::Battlefield);
        for land in lands {
            tap(&mut r, land);
        }
        assert_eq!(r.state().players[0].mana_pool.total(), 6);
        r.act(activation(source, 0)).unwrap();
        targets(&r, &[TargetRef::Player(P1), TargetRef::Player(P2)]);
        choose(&mut r, TargetRef::Player(P2));
        assert_eq!(r.state().players[0].mana_pool.total(), 0);
        assert_eq!(zone(&r, source), Zone::Graveyard);
        assert_eq!(lives(&r), before);
        resolve_hit(&mut r, source, TargetRef::Player(P2), 4);
        assert_eq!(lives(&r), [before[0] + 4, before[1], before[2] - 4]);
    }
}

// CR 120.2b: give the creature itself a noncombat way to hit an opponent.
#[test]
fn ruffians_and_hakka_do_not_trigger_on_their_own_noncombat_damage() {
    for name in ["Grenzo's Ruffians", "Hakka, Whispering Raven"] {
        let mut s = three();
        let source = card(&mut s, P0, name, Zone::Battlefield);
        let gift = card(&mut s, P0, "Psionic Gift", Zone::Hand);
        for n in ["Island", "Forest"] {
            card(&mut s, P0, n, Zone::Library);
        }
        let mut r = s.build();
        r.cast(gift).target_object(source).resolve();
        settled(&r);
        r.act(activation(source, 0)).unwrap();
        choose(&mut r, TargetRef::Player(P2));
        resolve_hit(&mut r, source, TargetRef::Player(P2), 1);
        assert_eq!(lives(&r), [20, 20, 19]);
        assert_eq!(zone(&r, source), Zone::Battlefield);
    }
}

fn redirect_to_attacker(
    r: &mut GameRunner,
    way: ObjectId,
    source: ObjectId,
    expected: &[ObjectId],
) {
    priority(r, P2);
    r.cast(way).target_player(P0).resolve();
    let WaitingFor::DamageSourceChoice {
        player: P2,
        options,
        ..
    } = &r.state().waiting_for
    else {
        panic!("{:?}", r.state().waiting_for)
    };
    exact(options, expected);
    r.act(GameAction::ChooseDamageSource { source }).unwrap();
    finish(r);
}

// CR 702.121a + CR 510.2 + CR 614.9: two attacked opponents give +2/+2.
// A partial redirect leaves less damage to spread than the attacker's power.
// The second attacker hits another opponent in every branch.
#[test]
fn ruffians_spreads_only_the_damage_that_reached_an_opponent() {
    const P3: PlayerId = PlayerId(3);
    for (blocked, redirect, connected) in [(false, false, 4), (false, true, 2), (true, false, 0)] {
        let mut s = funded_table(GameScenario::new_n_player(4, 42));
        fund(&mut s, P2);
        let source = card(&mut s, P1, "Grenzo's Ruffians", Zone::Battlefield);
        let ray = card(&mut s, P0, "Ray of Command", Zone::Hand);
        let other = card(&mut s, P0, "Squire", Zone::Battlefield);
        let guard = card(&mut s, P2, "Siege Mastodon", Zone::Battlefield);
        let idle = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
        let way = card(&mut s, P2, "Harm's Way", Zone::Hand);
        let mut r = s.build();
        r.cast(ray).target_object(source).resolve();
        settled(&r);
        assert_eq!(r.state().objects[&source].controller, P0);
        if redirect {
            redirect_to_attacker(&mut r, way, source, &[source, other, guard, idle]);
        }
        r.advance_to_combat();
        r.declare_attackers(&[
            (source, AttackTarget::Player(P2)),
            (other, AttackTarget::Player(P1)),
        ])
        .unwrap();
        finish(&mut r);
        let obj = &r.state().objects[&source];
        assert_eq!(
            (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
            (Some(4), Some(4))
        );
        round(&mut r);
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::DeclareBlockers { player: P1, .. }
        ));
        r.declare_blockers(&[]).unwrap();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::DeclareBlockers { player: P2, .. }
        ));
        let block = [(guard, source)];
        r.declare_blockers(if blocked { &block } else { &[] })
            .unwrap();
        round(&mut r);
        assert_eq!(marked(&r, guard), if blocked { 4 } else { 0 });
        let controller_life = if redirect { 18 } else { 20 };
        assert_eq!(
            [P0, P1, P2, P3].map(|p| r.life(p)),
            [controller_life, 19, 20 - connected, 20]
        );
        if blocked {
            settled(&r);
        } else {
            resolve_hits(
                &mut r,
                source,
                &[P1, P3].map(|p| (TargetRef::Player(p), connected as u32)),
            );
        }
        assert_eq!(
            [P0, P1, P2, P3].map(|p| r.life(p)),
            [
                controller_life,
                19 - connected,
                20 - connected,
                20 - connected
            ]
        );
    }
}

// CR 400.3 + CR 603.3a + CR 701.22a: Hakka goes to its owner before the
// controller orders the top two cards. Another attacker always connects.
#[test]
fn stolen_hakka_returns_before_its_controller_scries_only_on_a_player_hit() {
    for (blocked, redirect) in [(false, false), (true, false), (false, true)] {
        let mut s = three();
        let raven = card(&mut s, P1, "Hakka, Whispering Raven", Zone::Battlefield);
        let ray = card(&mut s, P0, "Ray of Command", Zone::Hand);
        let bear = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let spider = card(&mut s, P2, "Giant Spider", Zone::Battlefield);
        let ground = card(&mut s, P2, "Hill Giant", Zone::Battlefield);
        let way = card(&mut s, P2, "Harm's Way", Zone::Hand);
        for p in [P0, P1, P2] {
            for name in ["Forest", "Island", "Mountain"] {
                card(&mut s, p, name, Zone::Library);
            }
        }
        let mut r = s.build();
        r.cast(ray).target_object(raven).resolve();
        settled(&r);
        let obj = &r.state().objects[&raven];
        assert_eq!((obj.owner, obj.controller), (P1, P0));
        // "A player" includes Hakka's controller.
        if redirect {
            redirect_to_attacker(&mut r, way, raven, &[raven, bear, spider, ground]);
        }
        let deck: Vec<_> = r.state().library_of(P0).iter().copied().collect();
        attack(&mut r, &[raven, bear], P2);
        // CR 702.9b: the Spider has reach, the Giant cannot block Hakka.
        let WaitingFor::DeclareBlockers {
            valid_block_targets,
            ..
        } = &r.state().waiting_for
        else {
            unreachable!()
        };
        exact(&valid_block_targets[&spider], &[raven, bear]);
        exact(&valid_block_targets[&ground], &[bear]);
        let block = [(spider, raven)];
        r.declare_blockers(if blocked { &block } else { &[] })
            .unwrap();
        round(&mut r);
        assert_eq!(r.life(P2), if blocked || redirect { 18 } else { 16 });
        assert_eq!(r.life(P0), if redirect { 18 } else { 20 });
        assert_eq!(zone(&r, bear), Zone::Battlefield);
        assert_eq!(zone(&r, raven), Zone::Battlefield);
        if blocked {
            settled(&r);
            assert_eq!(marked(&r, spider), 2);
            assert_eq!(marked(&r, raven), 2);
            continue;
        }
        assert_eq!(r.state().stack.len(), 1);
        assert_eq!(r.state().stack[0].source_id, raven);
        round(&mut r);
        assert_eq!(zone(&r, raven), Zone::Hand);
        assert!(r.state().players[1].hand.contains(&raven));
        assert!(r.state().players[0].hand.is_empty());
        let WaitingFor::ScryChoice { player: P0, cards } = &r.state().waiting_for else {
            panic!("{:?}", r.state().waiting_for)
        };
        assert_eq!(cards, &deck[..2]);
        select(&mut r, deck[1]);
        settled(&r);
        assert_eq!(
            r.state().library_of(P0).iter().copied().collect::<Vec<_>>(),
            [deck[1], deck[2], deck[0]]
        );
    }
}

// CR 118.6a: Electrodominance casts the sorcery with no mana cost.
// CR 603.7b: "this turn" covers each beginning of combat until cleanup.
#[test]
fn intervention_hits_each_creature_at_both_combat_beginnings_then_expires() {
    let mut s = table();
    let spell = card(&mut s, P0, "Intervention of Keranos", Zone::Hand);
    let electro = card(&mut s, P0, "Electrodominance", Zone::Hand);
    let extra = card(&mut s, P0, "Relentless Assault", Zone::Hand);
    let lands = ["Mountain"; 4].map(|n| card(&mut s, P0, n, Zone::Battlefield));
    let a = card(&mut s, P0, "Ancient Brontodon", Zone::Battlefield);
    let b = card(&mut s, P1, "Gigantosaurus", Zone::Battlefield);
    let small = card(&mut s, P0, "Hill Giant", Zone::Hand);
    let walker = card(&mut s, P0, "Jace Beleren", Zone::Battlefield);
    card(&mut s, P1, "Forest", Zone::Library);
    let mut r = s.build();
    let turn = r.state().turn_number;
    r.cast(electro)
        .x(2)
        .target_player(P1)
        .commit()
        .stop_at_optional()
        .resolve();
    decide(&mut r, true);
    let WaitingFor::EffectZoneChoice {
        player: P0,
        zone: Zone::Hand,
        cards,
        ..
    } = &r.state().waiting_for
    else {
        panic!("{:?}", r.state().waiting_for)
    };
    exact(cards, &[spell]);
    select(&mut r, spell);
    assert_eq!(zone(&r, spell), Zone::Stack);
    finish(&mut r);
    assert_eq!(zone(&r, spell), Zone::Graveyard);
    // The affected creatures aren't fixed when the delayed ability is created.
    r.cast(small).resolve();
    settled(&r);
    assert_eq!([a, b, small].map(|id| marked(&r, id)), [0; 3]);
    assert_eq!(zone(&r, small), Zone::Battlefield);
    for damage in [3, 6] {
        if damage == 6 {
            r.advance_to_phase(Phase::PostCombatMain);
            for land in lands {
                tap(&mut r, land);
            }
            r.cast(extra).resolve();
            settled(&r);
        }
        r.advance_to_phase(Phase::BeginCombat);
        assert_eq!(r.state().turn_number, turn);
        assert_eq!(r.state().phase, Phase::BeginCombat);
        assert_eq!(r.state().stack.len(), 1);
        assert_eq!([a, b].map(|id| marked(&r, id)), [damage - 3; 2]);
        let mut hits = vec![(TargetRef::Object(a), 3), (TargetRef::Object(b), 3)];
        if damage == 3 {
            hits.push((TargetRef::Object(small), 3));
        }
        resolve_hits(&mut r, spell, &hits);
        assert_eq!([a, b].map(|id| marked(&r, id)), [damage; 2]);
        assert_eq!(zone(&r, small), Zone::Graveyard);
        assert_eq!((r.life(P0), r.life(P1)), (20, 18));
        assert_eq!(r.state().objects[&walker].loyalty(Reader::Outside), Some(3));
        // Already at beginning-of-combat priority. advance_to_combat()
        // calls auto_advance on the current step, replaying its entry.
        round(&mut r);
        assert_eq!(r.state().phase, Phase::DeclareAttackers);
        r.declare_attackers(&[]).unwrap();
    }
    next_main(&mut r);
    r.advance_to_phase(Phase::BeginCombat);
    assert_eq!(r.state().phase, Phase::BeginCombat);
    settled(&r);
    assert_eq!([a, b].map(|id| marked(&r, id)), [0; 2]);
}

// CR 614.9 + CR 120.3d + CR 608.2c: check power after the redirected hit places counters.
#[test]
fn flames_checks_power_after_harms_way_redirects_wither_damage() {
    for (name, power, splash) in [("Colossal Dreadmaw", 6, 2), ("Spined Wurm", 5, 0)] {
        let mut s = table();
        card(&mut s, P0, "Everlasting Torment", Zone::Battlefield);
        let own = card(&mut s, P0, name, Zone::Battlefield);
        let flames = card(&mut s, P0, "Flames of the Raze-Boar", Zone::Hand);
        let way = card(&mut s, P1, "Harm's Way", Zone::Hand);
        let target = card(&mut s, P1, "Ancient Brontodon", Zone::Battlefield);
        let others = ["Hill Giant", "Giant Spider"].map(|n| card(&mut s, P1, n, Zone::Battlefield));
        let mut r = s.build();
        start(&mut r, flames);
        targets(&r, &[target, others[0], others[1]].map(TargetRef::Object));
        choose(&mut r, TargetRef::Object(target));
        priority(&mut r, P1);
        r.cast(way).target_object(own).commit();
        assert_eq!(r.state().stack.len(), 2);
        round(&mut r);
        assert!(matches!(&r.state().waiting_for,
            WaitingFor::DamageSourceChoice { player: P1, options, .. } if options.contains(&flames)));
        r.act(GameAction::ChooseDamageSource { source: flames })
            .unwrap();
        assert_eq!(zone(&r, way), Zone::Graveyard);
        assert_eq!(r.state().objects[&own].power(Reader::Outside), Some(power));
        let mut hits = vec![(TargetRef::Object(target), 2), (TargetRef::Object(own), 2)];
        if splash == 2 {
            hits.extend(others.map(|id| (TargetRef::Object(id), 2)));
        }
        resolve_hits(&mut r, flames, &hits);
        assert_eq!(
            r.state().objects[&own].power(Reader::Outside),
            Some(power - 2)
        );
        for (id, count) in [
            (own, 2),
            (target, 2),
            (others[0], splash),
            (others[1], splash),
        ] {
            assert_eq!(zone(&r, id), Zone::Battlefield);
            assert_eq!(marked(&r, id), 0);
            assert_eq!(
                r.state().objects[&id]
                    .counters(Reader::Outside)
                    .get(&CounterType::Minus1Minus1)
                    .copied()
                    .unwrap_or_default(),
                count
            );
        }
    }
}

// CR 712.11b + CR 712.14 + CR 400.7: the flickered back face returns as a new Alrund.
// CR 113.7a + CR 701.22a: Hakka's original controller still scries two.
#[test]
fn hakka_scries_without_returning_the_flickered_front_face_to_hand() {
    let mut s = table();
    let raven = card(&mut s, P0, "Alrund, God of the Cosmos", Zone::Hand);
    let blink = card(&mut s, P0, "Flicker of Fate", Zone::Hand);
    card(&mut s, P0, "Fervor", Zone::Battlefield);
    let lands = ["Plains"; 2].map(|n| card(&mut s, P0, n, Zone::Battlefield));
    card(&mut s, P1, "Giant Spider", Zone::Battlefield);
    let deck = ["Forest", "Island", "Mountain"].map(|n| card(&mut s, P0, n, Zone::Library));
    let mut r = s.build();
    r.cast(raven).modal_back_face(true).resolve();
    settled(&r);
    assert_eq!(r.state().objects[&raven].name, "Hakka, Whispering Raven");
    let original = r.state().objects[&raven].incarnation;
    attack(&mut r, &[raven], P1);
    r.declare_blockers(&[]).unwrap();
    round(&mut r);
    assert_eq!(r.life(P1), 18);
    assert_eq!(r.state().stack.len(), 1);
    let trigger = r.state().stack[0].id;
    assert_eq!(r.state().stack[0].source_id, raven);
    assert_eq!(r.state().stack[0].controller, P0);
    for land in lands {
        tap(&mut r, land);
    }
    r.cast(blink).target_object(raven).commit();
    assert_eq!(r.state().stack.len(), 2);
    round(&mut r);
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].id, trigger);
    let alrund = &r.state().objects[&raven];
    assert_eq!(alrund.zone, Zone::Battlefield);
    assert_eq!(alrund.name, "Alrund, God of the Cosmos");
    assert_ne!(alrund.incarnation, original);
    let returned = alrund.incarnation;
    round(&mut r);
    let WaitingFor::ScryChoice { player: P0, cards } = &r.state().waiting_for else {
        panic!("{:?}", r.state().waiting_for)
    };
    assert_eq!(cards, &deck[..2]);
    assert_eq!(zone(&r, raven), Zone::Battlefield);
    select(&mut r, deck[1]);
    settled(&r);
    assert_eq!(
        r.state().library_of(P0).iter().copied().collect::<Vec<_>>(),
        [deck[1], deck[2], deck[0]]
    );
    assert_eq!(zone(&r, raven), Zone::Battlefield);
    assert_eq!(r.state().objects[&raven].incarnation, returned);
    assert_eq!(r.state().objects[&raven].name, "Alrund, God of the Cosmos");
    assert!(r.state().players[0].hand.is_empty());
}
