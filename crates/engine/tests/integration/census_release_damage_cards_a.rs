//! Printed damage census witnesses. Akki Lavarunner and Black Widow separate
//! opponent damage from creature damage and distinguish combat from a ping.
//! Arm with Aether follows the damaged opponent and the original grant.
//! Angel of Suffering mills for incoming damage, Beacon of Destiny redirects
//! one hit, Blind Fury changes combat for the turn and Boros Fury-Shield
//! prevents one combatant's damage. Caldera Breaker separates the lands'
//! owner from its last controller. Cinder Seer counts the chosen red cards.
//! Dragonstalker checks blocking, targeting and prevention independently.
//! Efreet Flamepainter's free spell goes to exile even when countered.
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

// CR 702.10b + CR 710.1b: attack on the turn of entry and use the flipped face.
#[test]
fn akki_lavarunner_flips_on_a_hasty_hit() {
    let mut s = three();
    let akki = card(&mut s, P0, "Akki Lavarunner", Zone::Hand);
    let other = card(&mut s, P0, "Prodigal Sorcerer", Zone::Battlefield);
    card(&mut s, P2, "Squire", Zone::Battlefield);
    let mut r = s.build();
    r.cast(akki).resolve();
    settled(&r);
    ping(&mut r, other, P1);
    settled(&r);
    assert_eq!(r.life(P1), 19);
    assert!(!r.state().objects[&akki].flipped);
    attack(&mut r, &[akki], P2);
    r.declare_blockers(&[]).unwrap();
    end_combat(&mut r);
    assert_eq!(r.life(P2), 19);
    assert!(r.state().objects[&akki].flipped);
    assert_eq!(r.state().objects[&akki].name, "Tok-Tok, Volcano Born");
}

// CR 603.2: the same noncombat damage event has different trigger predicates.
#[test]
fn akki_lavarunner_but_not_black_widow_or_flamepainter_triggers_on_a_ping() {
    for name in [
        "Akki Lavarunner",
        "Black Widow, Intel Expert",
        "Efreet Flamepainter",
    ] {
        for hit in 0..3 {
            let mut s = three();
            let source = card(&mut s, P0, name, Zone::Battlefield);
            let gift = card(&mut s, P0, "Psionic Gift", Zone::Hand);
            let bear = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
            card(&mut s, P0, "Shock", Zone::Graveyard);
            for p in [P0, P1, P2] {
                for _ in 0..3 {
                    card(&mut s, p, "Island", Zone::Library);
                }
            }
            let mut r = s.build();
            r.cast(gift).target_object(source).resolve();
            settled(&r);
            let target = [
                TargetRef::Player(P0),
                TargetRef::Object(bear),
                TargetRef::Player(P2),
            ];
            r.act(activation(source, 0)).unwrap();
            choose(&mut r, target[hit].clone());
            round(&mut r);
            assert_eq!(
                (r.life(P0), marked(&r, bear), r.life(P2)),
                [(19, 0, 20), (20, 1, 20), (20, 0, 19)][hit]
            );
            let flips = name == "Akki Lavarunner" && hit == 2;
            assert_eq!(r.state().stack.len(), usize::from(flips));
            finish(&mut r);
            assert_eq!(r.state().objects[&source].flipped, flips);
            for seat in 0..3 {
                hand(&r, seat, &[]);
            }
        }
    }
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

// CR 614.9 + CR 514.2: only the next matching damage this turn is redirected.
#[test]
fn beacon_of_destiny_redirects_one_hit_or_expires_unused() {
    for expire in [false, true] {
        let mut s = table();
        let beacon = card(&mut s, P0, "Beacon of Destiny", Zone::Battlefield);
        let chosen = card(&mut s, P1, "Kumano, Master Yamabushi", Zone::Battlefield);
        let other = card(&mut s, P1, "Prodigal Sorcerer", Zone::Battlefield);
        let lands = ["Mountain"; 2].map(|n| card(&mut s, P1, n, Zone::Battlefield));
        card(&mut s, P1, "Island", Zone::Library);
        let mut r = s.build();
        r.activate(beacon, 0).resolve();
        let WaitingFor::DamageSourceChoice {
            player: P0,
            options,
            ..
        } = &r.state().waiting_for
        else {
            panic!("{:?}", r.state().waiting_for)
        };
        exact(options, &[beacon, chosen, other, lands[0], lands[1]]);
        r.act(GameAction::ChooseDamageSource { source: chosen })
            .unwrap();
        finish(&mut r);
        assert!(r.state().objects[&beacon].tapped);
        priority(&mut r, P1);
        ping(&mut r, other, P0);
        settled(&r);
        assert_eq!(r.life(P0), 19);
        priority(&mut r, P1);
        r.activate(chosen, 0).target_player(P1).resolve();
        settled(&r);
        assert_eq!((r.life(P1), marked(&r, beacon)), (19, 0));
        if expire {
            next_main(&mut r);
            for land in lands {
                tap(&mut r, land);
            }
        }
        priority(&mut r, P1);
        r.activate(chosen, 0).target_player(P0).resolve();
        settled(&r);
        if expire {
            assert_eq!((r.life(P0), marked(&r, beacon)), (18, 0));
        } else {
            assert_eq!((r.life(P0), marked(&r, beacon)), (19, 1));
            priority(&mut r, P1);
            r.activate(chosen, 0).target_player(P0).resolve();
            settled(&r);
            assert_eq!((r.life(P0), marked(&r, beacon)), (18, 1));
        }
    }
}

// CR 614.9: redirect the entire event, including its second point.
#[test]
fn beacon_of_destiny_redirects_the_whole_unblocked_hit() {
    let mut s = table();
    let bear = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let beacon = card(&mut s, P1, "Beacon of Destiny", Zone::Battlefield);
    card(&mut s, P1, "Squire", Zone::Battlefield);
    let mut r = s.build();
    attack(&mut r, &[bear], P1);
    r.declare_blockers(&[]).unwrap();
    priority(&mut r, P1);
    r.activate(beacon, 0).resolve();
    assert!(matches!(&r.state().waiting_for,
        WaitingFor::DamageSourceChoice { player: P1, options, .. } if options.contains(&bear)));
    r.act(GameAction::ChooseDamageSource { source: bear })
        .unwrap();
    finish(&mut r);
    end_combat(&mut r);
    assert_eq!((r.life(P1), marked(&r, beacon)), (20, 2));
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

// CR 615.1a + CR 608.2c: prevent the selected combatant's combat damage only.
// CR 702.20b: vigilance leaves the attacker able to use Psionic Gift after attacking.
#[test]
fn boros_fury_shield_prevents_either_combatant_and_burns_only_with_red() {
    for on_attacker in [true, false] {
        for red in [true, false] {
            let mut s = table();
            let shield = card(&mut s, P0, "Boros Fury-Shield", Zone::Hand);
            let gift = card(&mut s, P0, "Psionic Gift", Zone::Hand);
            let lands = ["Plains", "Plains", if red { "Mountain" } else { "Plains" }]
                .map(|name| card(&mut s, P0, name, Zone::Battlefield));
            let angel = card(&mut s, P0, "Serra Angel", Zone::Battlefield);
            let free = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
            let blocker = card(&mut s, P1, "Wind Drake", Zone::Battlefield);
            let idle = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
            let (source, controller) = if on_attacker {
                (angel, P0)
            } else {
                (blocker, P1)
            };
            let mut r = s.build();
            r.cast(gift).target_object(source).resolve();
            settled(&r);
            attack(&mut r, &[angel, free], P1);
            r.declare_blockers(&[(blocker, angel)]).unwrap();
            for land in lands {
                tap(&mut r, land);
            }
            start(&mut r, shield);
            targets(&r, &[angel, blocker, free].map(TargetRef::Object), false);
            choose(&mut r, TargetRef::Object(source));
            finish(&mut r);
            assert_eq!(zone(&r, shield), Zone::Graveyard);
            assert_eq!(r.life(P0), if red && on_attacker { 16 } else { 20 });
            let defending_life = if red && !on_attacker { 18 } else { 20 };
            assert_eq!(r.life(P1), defending_life);
            priority(&mut r, controller);
            r.activate(source, 0).target_object(idle).resolve();
            settled(&r);
            assert_eq!(marked(&r, idle), 1);
            end_combat(&mut r);
            assert_eq!(r.life(P1), defending_life - 2);
            assert_eq!(zone(&r, angel), Zone::Battlefield);
            assert_eq!(marked(&r, angel), if on_attacker { 2 } else { 0 });
            assert_eq!(
                zone(&r, blocker),
                if on_attacker {
                    Zone::Battlefield
                } else {
                    Zone::Graveyard
                }
            );
            if on_attacker {
                assert_eq!(marked(&r, blocker), 0);
            }
        }
    }
}

// CR 109.5 + CR 702.4b + CR 514.2: the borrowed 1/2 burns its current
// controller for one. Both strikes are prevented only through cleanup.
#[test]
fn boros_fury_shield_covers_both_strikes_until_cleanup() {
    let mut s = table();
    let blade = card(&mut s, P1, "Boros Swiftblade", Zone::Battlefield);
    let ray = card(&mut s, P0, "Ray of Command", Zone::Hand);
    let shield = card(&mut s, P0, "Boros Fury-Shield", Zone::Hand);
    let lands =
        ["Plains", "Plains", "Mountain"].map(|name| card(&mut s, P0, name, Zone::Battlefield));
    for player in [P0, P1] {
        card(&mut s, player, "Squire", Zone::Battlefield);
    }
    card(&mut s, P1, "Island", Zone::Library);
    let mut r = s.build();
    r.cast(ray).target_object(blade).resolve();
    settled(&r);
    let stolen = &r.state().objects[&blade];
    assert_eq!((stolen.owner, stolen.controller), (P1, P0));
    attack(&mut r, &[blade], P1);
    r.declare_blockers(&[]).unwrap();
    for land in lands {
        tap(&mut r, land);
    }
    r.cast(shield).target_object(blade).resolve();
    settled(&r);
    assert_eq!((r.life(P0), r.life(P1)), (19, 20));
    round(&mut r);
    assert!(r.between_combat_damage_steps());
    assert_eq!(r.life(P1), 20);
    r.pass_combat_damage_window();
    end_combat(&mut r);
    assert_eq!(r.life(P1), 20);

    next_main(&mut r);
    assert_eq!(r.state().objects[&blade].controller, P1);
    attack(&mut r, &[blade], P0);
    r.declare_blockers(&[]).unwrap();
    round(&mut r);
    assert!(r.between_combat_damage_steps());
    assert_eq!(r.life(P0), 18);
    r.pass_combat_damage_window();
    end_combat(&mut r);
    assert_eq!((r.life(P0), r.life(P1)), (17, 20));
}

// CR 702.9b + CR 702.16f: both non-Dragons can block either flyer.
#[test]
fn dragonstalker_excludes_only_the_dragon_from_blocking() {
    for name in ["Wind Drake", "Chandra's Phoenix"] {
        let mut s = table();
        let protected = card(&mut s, P0, "Dragonstalker", Zone::Battlefield);
        let ordinary = card(&mut s, P0, "Wind Drake", Zone::Battlefield);
        let dragon = card(&mut s, P1, "Dragon Whelp", Zone::Battlefield);
        let flyer = card(&mut s, P1, name, Zone::Battlefield);
        let mut r = s.build();
        attack(&mut r, &[protected, ordinary], P1);
        let WaitingFor::DeclareBlockers {
            valid_block_targets,
            ..
        } = &r.state().waiting_for
        else {
            unreachable!()
        };
        exact(&valid_block_targets[&dragon], &[ordinary]);
        exact(&valid_block_targets[&flyer], &[protected, ordinary]);
        r.declare_blockers(&[(flyer, protected), (dragon, ordinary)])
            .unwrap();
        end_combat(&mut r);
        assert_eq!(marked(&r, protected), 2);
        assert_eq!(zone(&r, ordinary), Zone::Graveyard);
    }
}

// CR 702.16b + CR 702.16e: the ability's source matters, and prevention
// applies independently when the Dragon is attacking and never targets.
#[test]
fn dragonstalker_checks_the_source_of_targeting_and_damage() {
    for (name, index) in [
        ("Dragon Whelp", 1),
        ("Wind Drake", 0),
        ("Chandra's Phoenix", 0),
    ] {
        let mut s = table();
        let attacker = card(&mut s, P0, name, Zone::Battlefield);
        let pinger = card(&mut s, P0, name, Zone::Battlefield);
        let gift = card(&mut s, P0, "Psionic Gift", Zone::Hand);
        let protected = card(&mut s, P1, "Dragonstalker", Zone::Battlefield);
        let other = card(&mut s, P1, "Air Elemental", Zone::Battlefield);
        let mut r = s.build();
        r.cast(gift).target_object(pinger).resolve();
        settled(&r);
        r.act(activation(pinger, index)).unwrap();
        let dragon = name == "Dragon Whelp";
        let mut expected = vec![
            TargetRef::Player(P0),
            TargetRef::Player(P1),
            TargetRef::Object(attacker),
            TargetRef::Object(pinger),
            TargetRef::Object(other),
        ];
        if !dragon {
            expected.push(TargetRef::Object(protected));
        }
        targets(&r, &expected, false);
        choose(
            &mut r,
            TargetRef::Object(if dragon { other } else { protected }),
        );
        finish(&mut r);
        assert_eq!(
            (marked(&r, other), marked(&r, protected)),
            if dragon { (1, 0) } else { (0, 1) }
        );
        attack(&mut r, &[attacker], P1);
        r.declare_blockers(&[(protected, attacker)]).unwrap();
        end_combat(&mut r);
        assert_eq!(zone(&r, attacker), Zone::Graveyard);
        assert_eq!(
            zone(&r, protected),
            if dragon {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            }
        );
        if dragon {
            assert_eq!(marked(&r, protected), 0);
        }
    }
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

// CR 702.4b + CR 603.5: both hits trigger, with a separate decision each time.
// CR 614.1a + CR 701.6a: the graveyard replacement also applies on a counter.
#[test]
fn efreet_flamepainter_exiles_the_free_sorcery_only_on_graveyard_exits() {
    for (accept, response, destination, after) in [
        (true, None, Zone::Exile, 14),
        (true, Some("Counterspell"), Zone::Exile, 19),
        (true, Some("Unsubstantiate"), Zone::Hand, 19),
        (false, None, Zone::Graveyard, 19),
    ] {
        let mut s = table();
        let efreet = card(&mut s, P0, "Efreet Flamepainter", Zone::Battlefield);
        let axe = card(&mut s, P0, "Lava Axe", Zone::Graveyard);
        let instant = card(&mut s, P0, "Shock", Zone::Graveyard);
        let spare = card(&mut s, P0, "Lightning Bolt", Zone::Graveyard);
        let creature = card(&mut s, P0, "Grizzly Bears", Zone::Graveyard);
        let foreign = card(&mut s, P1, "Lightning Bolt", Zone::Graveyard);
        let answer = response.map(|name| card(&mut s, P1, name, Zone::Hand));
        let islands = ["Island"; 2].map(|n| card(&mut s, P1, n, Zone::Battlefield));
        card(&mut s, P1, "Hill Giant", Zone::Battlefield);
        let mut r = s.build();
        attack(&mut r, &[efreet], P1);
        r.declare_blockers(&[]).unwrap();
        r.combat_damage();
        assert_eq!(r.life(P1), 19);
        targets(&r, &[instant, spare, axe].map(TargetRef::Object), false);
        choose(&mut r, TargetRef::Object(axe));
        r.resolve_top();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice {
                player: P0, source_id, decision_subject_id: Some(id), ..
            } if source_id == efreet && id == axe
        ));
        assert!(r.state().players[0].mana_pool.is_empty());
        decide(&mut r, accept);
        if accept {
            targets(&r, &[TargetRef::Player(P0), TargetRef::Player(P1)], false);
            choose(&mut r, TargetRef::Player(P1));
            assert_eq!(zone(&r, axe), Zone::Stack);
            assert_eq!(r.state().stack.len(), 1);
            assert_eq!(r.state().stack[0].source_id, axe);
            assert!(r.state().players[0].mana_pool.is_empty());
            if let Some(answer) = answer {
                priority(&mut r, P1);
                for id in islands {
                    tap(&mut r, id);
                }
                r.cast(answer).target_object(axe).resolve();
                assert_eq!(zone(&r, answer), Zone::Graveyard);
            }
            finish(&mut r);
        }
        settled(&r);
        assert_eq!(zone(&r, axe), destination);
        assert_eq!(r.life(P1), after);
        r.combat_damage();
        assert_eq!(r.life(P1), after - 1);
        let mut legal = vec![TargetRef::Object(instant), TargetRef::Object(spare)];
        if !accept {
            legal.push(TargetRef::Object(axe));
        }
        targets(&r, &legal, false);
        choose(&mut r, TargetRef::Object(instant));
        r.resolve_top();
        decide(&mut r, false);
        finish(&mut r);
        end_combat(&mut r);
        assert_eq!(zone(&r, axe), destination);
        if destination == Zone::Hand {
            hand(&r, 0, &[axe]);
        }
        for id in [instant, spare, creature, foreign] {
            assert_eq!(zone(&r, id), Zone::Graveyard);
        }
    }
}
