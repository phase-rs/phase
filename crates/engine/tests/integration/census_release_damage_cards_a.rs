//! Printed damage census witnesses for Angel of Suffering, Arm with Aether,
//! Black Widow, Intel Expert, Blind Fury, Caldera Breaker and Cinder Seer.
//!
//! All cards come from the shared fixture. Setup supplies zones, mana and
//! Caldera Breaker's printed-card registry. Play uses GameRunner actions.

use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ObjectSelectionCardinality, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{CastPaymentMode, CombatDamageAssignmentMode, WaitingFor};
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

fn hand(r: &GameRunner, seat: usize, expected: &[ObjectId]) {
    exact(
        &r.state().players[seat]
            .hand
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        expected,
    );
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

// CR 109.5 + CR 615.12: the current controller mills even if prevention is forbidden.
#[test]
fn angel_of_suffering_mills_twice_the_damage_to_its_controller_only() {
    for (spell, owner, milled) in [
        ("Lightning Bolt", P0, 6),
        ("Skullcrack", P0, 6),
        ("Shock", P1, 4),
    ] {
        let mut s = table();
        let angel = card(&mut s, owner, "Angel of Suffering", Zone::Battlefield);
        let ray = (owner == P1).then(|| card(&mut s, P0, "Ray of Command", Zone::Hand));
        let other = card(&mut s, P0, "Air Elemental", Zone::Battlefield);
        let [first, second] = ["Lightning Bolt"; 2].map(|n| card(&mut s, P0, n, Zone::Hand));
        let hit = card(&mut s, P1, spell, Zone::Hand);
        for p in [P0, P1] {
            for _ in 0..8 {
                card(&mut s, p, "Forest", Zone::Library);
            }
        }
        let mut r = s.build();
        let deck: Vec<_> = r.state().library_of(P0).iter().copied().collect();
        if let Some(ray) = ray {
            r.cast(ray).target_object(angel).resolve();
            settled(&r);
        }
        let object = &r.state().objects[&angel];
        assert_eq!((object.owner, object.controller), (owner, P0));
        assert!(r.state().objects[&angel].has_keyword(&Keyword::Flying));
        r.cast(first).target_player(P1).resolve();
        settled(&r);
        r.cast(second).target_object(other).resolve();
        settled(&r);
        assert_eq!((r.life(P1), marked(&r, other)), (17, 3));
        assert_eq!(r.state().library_of(P0).len(), 8);
        priority(&mut r, P1);
        r.cast(hit).target_player(P0).resolve();
        settled(&r);
        assert_eq!(r.life(P0), if spell == "Skullcrack" { 17 } else { 20 });
        assert_eq!(r.state().library_of(P1).len(), 8);
        assert_eq!(r.state().library_of(P0).len(), 8 - milled);
        for (i, id) in deck.into_iter().enumerate() {
            assert_eq!(
                zone(&r, id),
                if i < milled {
                    Zone::Graveyard
                } else {
                    Zone::Library
                }
            );
        }
    }
}

// CR 702.7b: the unblocked first striker draws before ordinary combat damage.
#[test]
fn black_widow_draws_only_for_the_two_participants() {
    for blocked in [false, true] {
        let mut s = three();
        let widow = card(&mut s, P0, "Black Widow, Intel Expert", Zone::Battlefield);
        let wall = card(&mut s, P2, "Air Elemental", Zone::Battlefield);
        let decks = [P0, P1, P2].map(|p| {
            ["Forest", "Island", "Mountain"].map(|name| card(&mut s, p, name, Zone::Library))
        });
        let mut r = s.build();
        assert!(r.state().objects[&widow].has_keyword(&Keyword::FirstStrike));
        attack(&mut r, &[widow], P2);
        let block = [(wall, widow)];
        r.declare_blockers(if blocked { &block } else { &[] })
            .unwrap();
        round(&mut r);
        assert_eq!(marked(&r, widow), 0);
        assert_eq!(marked(&r, wall), if blocked { 3 } else { 0 });
        assert_eq!(r.life(P2), if blocked { 20 } else { 17 });
        assert_eq!(r.state().stack.len(), usize::from(!blocked));
        finish(&mut r);
        for (seat, deck) in decks.iter().enumerate() {
            hand(
                &r,
                seat,
                if blocked || seat == 1 {
                    &[]
                } else {
                    &deck[..2]
                },
            );
        }
        end_combat(&mut r);
        assert_eq!(
            zone(&r, widow),
            if blocked {
                Zone::Graveyard
            } else {
                Zone::Battlefield
            }
        );
    }
}

// CR 614.9 + CR 603.2: redirect the entire first-strike hit, then let a
// different creature hit the opponent in the regular damage step.
#[test]
fn black_widow_draws_for_neither_redirected_nor_another_creatures_damage() {
    let mut s = three();
    let widow = card(&mut s, P0, "Black Widow, Intel Expert", Zone::Battlefield);
    let bear = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let afflict = card(&mut s, P1, "Afflict", Zone::Hand);
    let redirect = card(&mut s, P2, "Harm's Way", Zone::Hand);
    card(&mut s, P2, "Squire", Zone::Battlefield);
    let drawn = card(&mut s, P1, "Island", Zone::Library);
    for player in [P0, P2] {
        for _ in 0..4 {
            card(&mut s, player, "Forest", Zone::Library);
        }
    }
    let mut r = s.build();
    priority(&mut r, P1);
    r.cast(afflict).target_object(widow).resolve();
    settled(&r);
    hand(&r, 1, &[drawn]);
    priority(&mut r, P2);
    r.cast(redirect).target_player(P0).resolve();
    assert!(matches!(&r.state().waiting_for,
        WaitingFor::DamageSourceChoice { player: P2, options, .. } if options.contains(&widow)));
    r.act(GameAction::ChooseDamageSource { source: widow })
        .unwrap();
    finish(&mut r);
    attack(&mut r, &[widow, bear], P2);
    r.declare_blockers(&[]).unwrap();
    round(&mut r);
    settled(&r);
    assert!(r.between_combat_damage_steps());
    assert_eq!((r.life(P0), r.life(P2)), (18, 20));
    r.pass_combat_damage_window();
    settled(&r);
    assert_eq!((r.life(P0), r.life(P2)), (18, 18));
    end_combat(&mut r);
    hand(&r, 0, &[]);
    hand(&r, 1, &[drawn]);
    hand(&r, 2, &[]);
}

// CR 603.3d + CR 603.5: choose a target before deciding whether to return it.
fn bounce(r: &mut GameRunner, borrowed: ObjectId, other: ObjectId, accept: bool) {
    targets(r, &[borrowed, other].map(TargetRef::Object), false);
    choose(r, TargetRef::Object(borrowed));
    r.resolve_top();
    decide(r, accept);
    finish(r);
    assert_eq!(zone(r, other), Zone::Battlefield);
    assert_eq!(
        zone(r, borrowed),
        if accept {
            Zone::Hand
        } else {
            Zone::Battlefield
        }
    );
    hand(
        r,
        1,
        if accept {
            std::slice::from_ref(&borrowed)
        } else {
            &[]
        },
    );
    hand(r, 2, &[]);
}

// CR 611.2c + CR 514.2: the grant fixes its recipients on resolution and expires at cleanup.
#[test]
fn arm_with_aether_follows_the_damaged_opponent_and_returns_to_owner() {
    for accept in [true, false] {
        let mut s = three();
        let arm = card(&mut s, P0, "Arm with Aether", Zone::Hand);
        let attacker = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let pinger = card(&mut s, P0, "Prodigal Sorcerer", Zone::Battlefield);
        let late = card(&mut s, P0, "Vulshok Sorcerer", Zone::Hand);
        let borrowed = card(&mut s, P1, "Squire", Zone::Battlefield);
        card(&mut s, P1, "Hill Giant", Zone::Battlefield);
        let ray = card(&mut s, P2, "Ray of Command", Zone::Hand);
        let other = card(&mut s, P2, "Air Elemental", Zone::Battlefield);
        card(&mut s, P2, "Island", Zone::Battlefield);
        card(&mut s, P1, "Island", Zone::Library);
        let mut r = s.build();
        priority(&mut r, P2);
        r.cast(ray).target_object(borrowed).resolve();
        settled(&r);
        assert_eq!(r.state().objects[&borrowed].controller, P2);
        priority(&mut r, P0);
        r.cast(arm).resolve();
        settled(&r);
        r.cast(late).resolve();
        settled(&r);
        ping(&mut r, late, P2);
        settled(&r);
        assert_eq!(r.life(P2), 19);
        attack(&mut r, &[attacker], P2);
        r.declare_blockers(&[]).unwrap();
        r.combat_damage();
        assert_eq!(r.life(P2), 17);
        bounce(&mut r, borrowed, other, accept);
        end_combat(&mut r);
        next_main(&mut r);
        priority(&mut r, P0);
        ping(&mut r, pinger, P2);
        settled(&r);
        assert_eq!(r.life(P2), 16);
    }
}

fn ping(r: &mut GameRunner, source: ObjectId, player: PlayerId) {
    r.act(activation(source, 0)).unwrap();
    choose(r, TargetRef::Player(player));
    r.resolve_top();
}

#[test]
fn arm_with_aether_also_grants_the_trigger_to_a_noncombat_source() {
    let mut s = three();
    let arm = card(&mut s, P0, "Arm with Aether", Zone::Hand);
    let [first, second, third] =
        ["Prodigal Sorcerer"; 3].map(|name| card(&mut s, P0, name, Zone::Battlefield));
    let victim = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
    let other = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    let opposing = card(&mut s, P2, "Prodigal Sorcerer", Zone::Battlefield);
    let mut r = s.build();
    r.cast(arm).resolve();
    settled(&r);
    priority(&mut r, P2);
    ping(&mut r, opposing, P1);
    settled(&r);
    assert_eq!(r.life(P1), 19);
    priority(&mut r, P0);
    ping(&mut r, first, P0);
    settled(&r);
    assert_eq!(r.life(P0), 19);
    r.act(activation(second, 0)).unwrap();
    choose(&mut r, TargetRef::Object(other));
    r.resolve_top();
    settled(&r);
    assert_eq!(marked(&r, other), 1);
    ping(&mut r, third, P1);
    assert_eq!(r.life(P1), 18);
    bounce(&mut r, victim, other, true);
}

// CR 601.2c + CR 602.2b: lock the target before the reveal.
// CR 107.1c + CR 701.20b: zero is legal and the cards remain in hand.
#[test]
fn cinder_seer_counts_only_the_red_cards_actually_revealed() {
    for n in 0..=3 {
        let mut s = three();
        let seer = card(&mut s, P0, "Cinder Seer", Zone::Battlefield);
        let red = ["Shock", "Lightning Bolt", "Raging Goblin"]
            .map(|name| card(&mut s, P0, name, Zone::Hand));
        let blue = card(&mut s, P0, "Counterspell", Zone::Hand);
        let land = card(&mut s, P0, "Mountain", Zone::Hand);
        card(&mut s, P1, "Shock", Zone::Hand);
        let bear = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
        let mut r = s.build();
        r.act(activation(seer, 0)).unwrap();
        targets(
            &r,
            &[
                TargetRef::Object(seer),
                TargetRef::Object(bear),
                TargetRef::Player(P0),
                TargetRef::Player(P1),
                TargetRef::Player(P2),
            ],
            false,
        );
        choose(&mut r, TargetRef::Player(P2));
        r.resolve_top();
        let WaitingFor::RevealChoice {
            player: P0,
            cards,
            cardinality: ObjectSelectionCardinality::AnyNumber,
            ..
        } = &r.state().waiting_for
        else {
            panic!("{:?}", r.state().waiting_for)
        };
        exact(cards, &red);
        let selection = [red[2], red[0], red[1]];
        let selected = &selection[..n];
        let result = r
            .act(GameAction::SelectCards {
                cards: selected.to_vec(),
            })
            .unwrap();
        let reveals: Vec<_> = result
            .events
            .iter()
            .filter_map(|e| match e {
                GameEvent::CardsRevealed {
                    player, card_ids, ..
                } => Some((*player, card_ids.as_slice())),
                _ => None,
            })
            .collect();
        if n == 0 {
            assert!(reveals.is_empty());
        } else {
            assert_eq!(reveals, [(P0, selected)]);
        }
        settled(&r);
        assert!(r.state().objects[&seer].tapped);
        hand(&r, 0, &[red[0], red[1], red[2], blue, land]);
        assert_eq!(
            (r.life(P0), r.life(P1), r.life(P2)),
            (20, 20, 20 - n as i32)
        );
        assert_eq!(marked(&r, bear), 0);
    }
}

// CR 614.1a + CR 702.19b: double both directions of the block, with no trample spill.
// CR 514.2: the second combat is still covered, the next turn isn't.
#[test]
fn blind_fury_doubles_only_creature_combat_in_both_combats() {
    let mut s = table();
    let fury = card(&mut s, P0, "Blind Fury", Zone::Hand);
    let extra = card(&mut s, P0, "Relentless Assault", Zone::Hand);
    let lands = ["Mountain"; 4].map(|n| card(&mut s, P0, n, Zone::Battlefield));
    let big = card(&mut s, P0, "Colossal Dreadmaw", Zone::Battlefield);
    let free = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let sorcerer = card(&mut s, P0, "Prodigal Sorcerer", Zone::Battlefield);
    let guard = card(&mut s, P0, "Air Elemental", Zone::Battlefield);
    let opposing = card(&mut s, P1, "Colossal Dreadmaw", Zone::Battlefield);
    let [a, b, c] = ["Squire"; 3].map(|n| card(&mut s, P1, n, Zone::Battlefield));
    card(&mut s, P1, "Island", Zone::Library);
    let mut r = s.build();
    let turn = r.state().turn_number;
    r.cast(fury).resolve();
    settled(&r);
    for id in [big, opposing] {
        assert!(!r.state().objects[&id].has_keyword(&Keyword::Trample));
    }
    r.activate(sorcerer, 0).target_object(opposing).resolve();
    settled(&r);
    assert_eq!(marked(&r, opposing), 1);
    for (blocker, damage, life) in [(a, 2, 18), (b, 4, 16)] {
        if blocker == b {
            r.advance_to_phase(Phase::PostCombatMain);
            for land in lands {
                tap(&mut r, land);
            }
            r.cast(extra).resolve();
            settled(&r);
        }
        attack(&mut r, &[big, free], P1);
        assert_eq!(r.state().turn_number, turn);
        r.declare_blockers(&[(blocker, big)]).unwrap();
        let result = r.combat_damage();
        settled(&r);
        assert_eq!(r.state().phase, Phase::EndCombat);
        assert!(result.events().iter().any(|e| matches!(
            e,
            GameEvent::DamageDealt {
                source_id,
                target: TargetRef::Object(id),
                amount: 12,
                is_combat: true,
                ..
            } if *source_id == big && *id == blocker
        )));
        assert_eq!(zone(&r, blocker), Zone::Graveyard);
        assert_eq!(marked(&r, big), damage);
        assert_eq!(r.life(P1), life);
    }
    next_main(&mut r);
    for id in [big, opposing] {
        assert!(r.state().objects[&id].has_keyword(&Keyword::Trample));
    }
    attack(&mut r, &[c], P0);
    r.declare_blockers(&[(guard, c)]).unwrap();
    end_combat(&mut r);
    assert_eq!(marked(&r, guard), 1);
}

// CR 603.12: the reflexive trigger needs an actual exile.
// CR 607.2a + CR 603.10a: only linked lands return, while the last controller
// gets the dies trigger. CR 701.24a: observe the shuffle rather than guessing its order.
#[test]
fn caldera_breaker_returns_only_linked_mountains_to_their_owner() {
    for (n, owner) in [(0, P0), (3, P0), (3, P2)] {
        let mut s = three();
        let breaker = card(
            &mut s,
            owner,
            "Caldera Breaker",
            if owner == P0 {
                Zone::Hand
            } else {
                Zone::Graveyard
            },
        );
        let reanimate = (owner == P2).then(|| card(&mut s, P0, "Reanimate", Zone::Hand));
        let ray = card(&mut s, P1, "Ray of Command", Zone::Hand);
        let kill = card(&mut s, P0, "Murder", Zone::Hand);
        let mountains: Vec<_> = (0..n)
            .map(|_| card(&mut s, P0, "Mountain", Zone::Library))
            .collect();
        let forest = card(&mut s, P0, "Forest", Zone::Library);
        let unrelated = card(&mut s, P0, "Mountain", Zone::Exile);
        let theirs = card(&mut s, P1, "Mountain", Zone::Library);
        let decoy = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
        let victim = card(&mut s, P2, "Air Elemental", Zone::Battlefield);
        let mut r = s.build();
        engine::game::rehydrate_game_from_card_db(r.state_mut(), shared_card_db().unwrap());
        if let Some(spell) = reanimate {
            r.cast(spell).target_object(breaker).commit();
        } else {
            r.cast(breaker).commit();
        }
        round(&mut r);
        assert_eq!(zone(&r, breaker), Zone::Battlefield);
        let entered = &r.state().objects[&breaker];
        assert_eq!((entered.owner, entered.controller), (owner, P0));
        assert_eq!(r.state().stack.len(), 1);
        round(&mut r);
        for &id in &mountains {
            assert_eq!(zone(&r, id), Zone::Exile);
        }
        assert_eq!(zone(&r, forest), Zone::Library);
        assert_eq!(zone(&r, theirs), Zone::Library);
        if n == 0 {
            settled(&r);
            assert_eq!(marked(&r, victim), 0);
            continue;
        }
        targets(&r, &[decoy, victim].map(TargetRef::Object), false);
        choose(&mut r, TargetRef::Object(victim));
        finish(&mut r);
        assert_eq!(marked(&r, victim), 3);
        assert_eq!(marked(&r, decoy), 0);
        priority(&mut r, P1);
        r.cast(ray).target_object(breaker).resolve();
        settled(&r);
        let stolen = &r.state().objects[&breaker];
        assert_eq!((stolen.owner, stolen.controller), (owner, P1));
        priority(&mut r, P0);
        let result = r.cast(kill).target_object(breaker).resolve();
        settled(&r);
        assert_eq!(zone(&r, breaker), Zone::Graveyard);
        for id in mountains {
            let land = &r.state().objects[&id];
            assert_eq!(
                (land.zone, land.owner, land.controller),
                (Zone::Battlefield, P0, P0)
            );
        }
        assert_eq!(zone(&r, unrelated), Zone::Exile);
        assert_eq!(r.state().library_of(P0).len(), 1);
        assert_eq!(zone(&r, forest), Zone::Library);
        let mut library = vec![theirs];
        let mut shuffled = vec![];
        for e in result.events() {
            match e {
                GameEvent::ObjectConjured {
                    object_id, name, ..
                } => {
                    assert_eq!(name, "Volcanic Geyser");
                    let card = &r.state().objects[object_id];
                    assert_eq!(
                        (card.name.as_str(), card.owner, card.zone),
                        ("Volcanic Geyser", P1, Zone::Library)
                    );
                    assert!(!card.is_token);
                    library.push(*object_id);
                }
                GameEvent::PlayerPerformedAction {
                    player_id,
                    action: PlayerActionKind::ShuffledLibrary,
                    ..
                } => {
                    assert_eq!(library.len(), 5);
                    shuffled.push(*player_id);
                }
                _ => {}
            }
        }
        assert_eq!(shuffled, [P1]);
        exact(
            &r.state().library_of(P1).iter().copied().collect::<Vec<_>>(),
            &library,
        );
    }
}

// CR 603.2c + CR 603.3b: each opponent hit by the same event gets a distinct trigger.
#[test]
fn arm_with_aether_binds_each_arcbond_hit_to_its_own_opponent() {
    let mut s = three();
    let arm = card(&mut s, P0, "Arm with Aether", Zone::Hand);
    let bond = card(&mut s, P0, "Arcbond", Zone::Hand);
    let giant = card(&mut s, P0, "Hill Giant", Zone::Battlefield);
    let mage = card(&mut s, P0, "Prodigal Sorcerer", Zone::Battlefield);
    // A second legal target per opponent forces both target prompts.
    let boards = [P1, P2]
        .map(|p| ["Grizzly Bears", "Squire"].map(|name| card(&mut s, p, name, Zone::Battlefield)));
    let mut r = s.build();
    r.cast(arm).resolve();
    settled(&r);
    r.cast(bond).target_object(giant).resolve();
    settled(&r);
    r.act(activation(mage, 0)).unwrap();
    choose(&mut r, TargetRef::Object(giant));
    round(&mut r);
    assert_eq!(marked(&r, giant), 1);
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!([P0, P1, P2].map(|p| r.life(p)), [20; 3]);
    round(&mut r);
    assert_eq!([P0, P1, P2].map(|p| r.life(p)), [19; 3]);
    assert_eq!(zone(&r, mage), Zone::Graveyard);
    assert!(matches!(&r.state().waiting_for,
        WaitingFor::OrderTriggers { player: P0, triggers }
        if triggers.len() == 2 && triggers.iter().all(|t| t.source_id == giant)));
    r.act(GameAction::OrderTriggers { order: vec![1, 0] })
        .unwrap();
    let mut chosen = vec![];
    for _ in 0..2 {
        let WaitingFor::TriggerTargetSelection {
            trigger_event:
                Some(GameEvent::DamageDealt {
                    source_id,
                    target: TargetRef::Player(player),
                    amount: 1,
                    ..
                }),
            ..
        } = &r.state().waiting_for
        else {
            panic!("{:?}", r.state().waiting_for)
        };
        assert_eq!(*source_id, giant);
        let board = match *player {
            P1 => boards[0],
            P2 => boards[1],
            other => panic!("unexpected damaged player {other:?}"),
        };
        targets(&r, &board.map(TargetRef::Object), false);
        chosen.push(board[0]);
        choose(&mut r, TargetRef::Object(board[0]));
    }
    exact(&chosen, &[boards[0][0], boards[1][0]]);
    assert_eq!(r.state().stack.len(), 2);
    for bear in chosen.into_iter().rev() {
        assert_eq!(zone(&r, bear), Zone::Battlefield);
        r.resolve_top();
        decide(&mut r, true);
        assert_eq!(zone(&r, bear), Zone::Hand);
    }
    settled(&r);
    for (index, [bear, squire]) in boards.into_iter().enumerate() {
        hand(&r, index + 1, &[bear]);
        assert_eq!(marked(&r, squire), 1);
    }
}

// CR 400.7 + CR 607.2a: only the first incarnation exiled Mountains.
#[test]
fn caldera_breaker_loses_its_link_to_exiled_mountains_after_cloudshift() {
    let mut s = table();
    let breaker = card(&mut s, P0, "Caldera Breaker", Zone::Hand);
    let blink = card(&mut s, P0, "Cloudshift", Zone::Hand);
    let kill = card(&mut s, P0, "Murder", Zone::Hand);
    let mountains = ["Mountain"; 3].map(|name| card(&mut s, P0, name, Zone::Library));
    let forest = card(&mut s, P0, "Forest", Zone::Library);
    let victim = card(&mut s, P1, "Air Elemental", Zone::Battlefield);
    let other = card(&mut s, P1, "Squire", Zone::Battlefield);
    let mut r = s.build();
    engine::game::rehydrate_game_from_card_db(r.state_mut(), shared_card_db().unwrap());
    r.cast(breaker).commit();
    round(&mut r);
    assert_eq!(r.state().stack.len(), 1);
    let original = r.state().objects[&breaker].incarnation;
    round(&mut r);
    assert_eq!(mountains.map(|id| zone(&r, id)), [Zone::Exile; 3]);
    targets(&r, &[victim, other].map(TargetRef::Object), false);
    choose(&mut r, TargetRef::Object(victim));
    finish(&mut r);
    assert_eq!(marked(&r, victim), 3);
    r.cast(blink).target_object(breaker).commit();
    round(&mut r);
    assert_eq!(zone(&r, breaker), Zone::Battlefield);
    assert_ne!(r.state().objects[&breaker].incarnation, original);
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].source_id, breaker);
    round(&mut r);
    settled(&r);
    assert_eq!(marked(&r, victim), 3);
    assert_eq!(r.state().library_of(P0).len(), 1);
    assert_eq!(zone(&r, forest), Zone::Library);
    r.cast(kill).target_object(breaker).commit();
    round(&mut r);
    assert_eq!(zone(&r, breaker), Zone::Graveyard);
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].source_id, breaker);
    round(&mut r);
    settled(&r);
    assert_eq!(r.state().library_of(P0).len(), 5);
    assert_eq!(mountains.map(|id| zone(&r, id)), [Zone::Exile; 3]);
}

// CR 613.7 + CR 702.19b: later trample applies and lethal is assigned before doubling.
#[test]
fn blind_fury_doubles_only_the_blockers_share_of_a_later_trample_hit() {
    let mut s = table();
    let fury = card(&mut s, P0, "Blind Fury", Zone::Hand);
    let rancor = card(&mut s, P0, "Rancor", Zone::Hand);
    let bear = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let squire = card(&mut s, P1, "Squire", Zone::Battlefield);
    let mut r = s.build();
    r.cast(fury).resolve();
    settled(&r);
    assert!(!r.state().objects[&bear].has_keyword(&Keyword::Trample));
    r.cast(rancor).target_object(bear).resolve();
    settled(&r);
    assert!(r.state().objects[&bear].has_keyword(&Keyword::Trample));
    attack(&mut r, &[bear], P1);
    r.declare_blockers(&[(squire, bear)]).unwrap();
    round(&mut r);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::AssignCombatDamage {
        player: P0, attacker_id, total_damage: 4, trample: Some(_), defending_player: P1, ..
    } if attacker_id == bear)
    );
    let result = r
        .act(GameAction::AssignCombatDamage {
            mode: CombatDamageAssignmentMode::Normal,
            assignments: vec![(squire, 2)],
            trample_damage: 2,
            controller_damage: 0,
        })
        .unwrap();
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].source_id, rancor);
    finish(&mut r);
    assert_eq!(zone(&r, rancor), Zone::Hand);
    assert!(result
        .events
        .iter()
        .any(|e| matches!(e, GameEvent::DamageDealt {
        source_id, target: TargetRef::Object(id), amount: 4, is_combat: true, ..
    } if *source_id == bear && *id == squire)));
    assert_eq!(zone(&r, squire), Zone::Graveyard);
    assert_eq!(zone(&r, bear), Zone::Graveyard);
    assert_eq!(r.life(P1), 18);
}

// CR 121.2b: Narset restricts only her opponent's individual draws.
#[test]
fn black_widow_still_draws_for_narsets_controller_after_the_turn_draw() {
    let mut s = table();
    s.at_phase(Phase::Upkeep);
    let widow = card(&mut s, P0, "Black Widow, Intel Expert", Zone::Battlefield);
    let narset = card(&mut s, P1, "Narset, Parter of Veils", Zone::Battlefield);
    card(&mut s, P1, "Squire", Zone::Battlefield);
    let [ours, theirs] = [P0, P1]
        .map(|p| ["Forest", "Island", "Mountain"].map(|name| card(&mut s, p, name, Zone::Library)));
    let mut r = s.build();
    r.advance_to_phase(Phase::PreCombatMain);
    settled(&r);
    hand(&r, 0, &ours[..1]);
    hand(&r, 1, &[]);
    assert_eq!(zone(&r, narset), Zone::Battlefield);
    attack(&mut r, &[widow], P1);
    r.declare_blockers(&[]).unwrap();
    round(&mut r);
    assert_eq!(r.life(P1), 17);
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].source_id, widow);
    round(&mut r);
    settled(&r);
    hand(&r, 0, &ours[..1]);
    hand(&r, 1, &theirs[..2]);
    assert_eq!(r.state().library_of(P0).len(), 2);
    end_combat(&mut r);
}

// CR 709.4 + CR 712.8a: Fire // Ice combines both halves in hand, Valki excludes Tibalt.
#[test]
fn cinder_seer_reveals_the_split_card_but_not_the_red_back_face() {
    let mut s = table();
    let seer = card(&mut s, P0, "Cinder Seer", Zone::Battlefield);
    let fire = card(&mut s, P0, "Fire", Zone::Hand);
    let valki = card(&mut s, P0, "Valki, God of Lies", Zone::Hand);
    let land = card(&mut s, P0, "Mountain", Zone::Hand);
    let mut r = s.build();
    r.act(activation(seer, 0)).unwrap();
    targets(
        &r,
        &[
            TargetRef::Player(P0),
            TargetRef::Player(P1),
            TargetRef::Object(seer),
        ],
        false,
    );
    choose(&mut r, TargetRef::Player(P1));
    r.resolve_top();
    assert!(matches!(&r.state().waiting_for, WaitingFor::RevealChoice {
        player: P0, cards, cardinality: ObjectSelectionCardinality::AnyNumber, ..
    } if cards.as_slice() == [fire]));
    assert_eq!(r.life(P1), 20);
    let result = r
        .act(GameAction::SelectCards { cards: vec![fire] })
        .unwrap();
    assert!(result.events.iter().any(|e| matches!(e,
        GameEvent::CardsRevealed { player: P0, card_ids, .. } if card_ids.as_slice() == [fire])));
    settled(&r);
    hand(&r, 0, &[fire, valki, land]);
    assert_eq!(r.life(P1), 19);
}
