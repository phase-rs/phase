//! CR 607.2a + CR 603.5: Lazav's optional copy reads only the cards linked
//! to this permanent when its sacrifice trigger resolves.
use crate::support::shared_card_db;
use engine::game::combat::{unblocked_attackers, AttackTarget};
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const LAZAV: &str = "Lazav, Wearer of Faces";
const RIDDLER: &str = "Quantum Riddler";

fn board(players: u8) -> GameScenario {
    let mut game = GameScenario::new_n_player(players, 7);
    game.at_phase(Phase::PreCombatMain);
    for seat in 0..players {
        game.with_library_top(PlayerId(seat), &["Island"; 6]);
    }
    // Keep Quantum Riddler's extra-draw replacement inactive.
    game.with_cards_in_hand(P0, &["Island", "Swamp"]);
    game.add_basic_land(P0, ManaColor::Blue);
    game.add_basic_land(P0, ManaColor::Blue);
    let db = shared_card_db().unwrap();
    game.add_real_card(P1, "Plains", Zone::Graveyard, db);
    game.add_real_card(P0, "Grizzly Bears", Zone::Exile, db);
    game
}

fn priority(r: &GameRunner, expected: PlayerId) {
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority {player} if player == expected),
        "expected priority for {expected:?}, got {:?}",
        r.state().waiting_for
    );
}

fn settled(r: &GameRunner) {
    priority(r, r.state().active_player);
    assert!(r.state().stack.is_empty());
    assert!(r.state().active_ability_continuation_frame().is_none());
}

fn next_upkeep(r: &mut GameRunner, expected: PlayerId) {
    let turn = r.state().turn_number;
    for _ in 0..48 {
        assert!(r.state().stack.is_empty());
        match r.state().waiting_for {
            WaitingFor::Priority { .. } => {
                r.act(GameAction::PassPriority).unwrap();
            }
            WaitingFor::DeclareAttackers { player, .. } if player == r.state().active_player => {
                r.declare_attackers(&[]).unwrap();
            }
            ref other => panic!("unexpected prompt on the way to upkeep: {other:?}"),
        }
        if r.state().turn_number != turn && r.state().phase == Phase::Upkeep {
            assert_eq!(r.state().active_player, expected);
            settled(r);
            return;
        }
    }
    panic!("did not reach upkeep");
}

fn attack(
    r: &mut GameRunner,
    attackers: &[ObjectId],
    defender: PlayerId,
    card: ObjectId,
) -> ObjectId {
    let active = r.state().active_player;
    r.advance_to_combat();
    let attacks: Vec<_> = attackers
        .iter()
        .map(|&id| (id, AttackTarget::Player(defender)))
        .collect();
    r.declare_attackers(&attacks).unwrap();
    assert!(
        matches!(r.state().waiting_for, WaitingFor::TriggerTargetSelection { player, .. } if player == active)
    );
    r.act(GameAction::SelectTargets {
        targets: vec![TargetRef::Object(card)],
    })
    .unwrap();
    let before = r.state().battlefield.clone();
    r.resolve_top();
    settled(r);
    assert_eq!(r.state().objects[&card].zone, Zone::Exile);
    let new: Vec<_> = r
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| !before.contains(id))
        .collect();
    let [clue] = new[..] else {
        panic!("expected one new Clue, got {new:?}")
    };
    let token = &r.state().objects[&clue];
    assert!(token.is_token);
    assert_eq!(token.controller, active);
    assert_eq!(token.name, "Clue Token");

    let seats = r
        .state()
        .players
        .iter()
        .filter(|p| !p.is_eliminated)
        .count();
    let mut seat = active;
    for _ in 0..seats {
        priority(r, seat);
        r.act(GameAction::PassPriority).unwrap();
        seat = engine::game::players::next_player(r.state(), seat);
    }
    if let WaitingFor::DeclareBlockers { player, .. } = r.state().waiting_for {
        assert_eq!(player, defender);
        r.declare_blockers(&[]).unwrap();
    }
    assert_eq!(r.state().phase, Phase::DeclareBlockers);
    settled(r);
    clue
}

fn activate(r: &mut GameRunner, lazav: ObjectId, clue: ObjectId) {
    priority(r, P0);
    r.act(GameAction::ActivateAbility {
        source_id: clue,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    assert!(!r.state().battlefield.contains(&clue));
    assert_eq!(r.state().stack.len(), 2);
    let draw = &r.state().stack[0];
    let trigger = &r.state().stack[1];
    assert!(matches!(draw.kind, StackEntryKind::ActivatedAbility { .. }));
    assert_eq!(draw.source_id, clue);
    assert!(matches!(
        trigger.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    assert_eq!((trigger.controller, trigger.source_id), (P0, lazav));
}

fn decide(r: &mut GameRunner, lazav: ObjectId, accept: bool) {
    assert!(
        matches!(r.state().waiting_for, WaitingFor::OptionalEffectChoice {player:P0, source_id, ..} if source_id == lazav),
        "expected Lazav's copy offer, got {:?}",
        r.state().waiting_for
    );
    r.act(GameAction::DecideOptionalEffect { accept }).unwrap();
}

fn draw(r: &mut GameRunner, clue: ObjectId, before: usize) {
    priority(r, r.state().active_player);
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].source_id, clue);
    assert_eq!(r.state().players[0].hand.len(), before);
    r.resolve_top();
    assert_eq!(r.state().players[0].hand.len(), before + 1);
    settled(r);
}

fn assert_form(r: &GameRunner, lazav: ObjectId, name: &str) {
    let obj = &r.state().objects[&lazav];
    assert_eq!(obj.zone, Zone::Battlefield);
    assert_eq!(obj.name, name);
    let (power, toughness, flying) = match name {
        RIDDLER => (4, 6, true),
        LAZAV => (2, 3, false),
        _ => panic!("unexpected form {name}"),
    };
    assert_eq!(obj.power(Reader::Outside), Some(power));
    assert_eq!(obj.toughness(Reader::Outside), Some(toughness));
    assert_eq!(obj.has_keyword(&Keyword::Flying), flying);
}

fn decline_first_attack(r: &mut GameRunner, lazav: ObjectId, defender: PlayerId, first: ObjectId) {
    let clue = attack(r, &[lazav], defender, first);
    let hand = r.state().players[0].hand.len();
    activate(r, lazav, clue);
    r.resolve_top();
    decide(r, lazav, false);
    assert_form(r, lazav, LAZAV);
    draw(r, clue, hand);
    next_upkeep(r, P1);
}

fn accept_pair(r: &mut GameRunner, lazav: ObjectId, first: ObjectId, second: ObjectId) -> ObjectId {
    decide(r, lazav, true);
    let WaitingFor::ChooseFromZoneChoice {
        player: P0,
        cards,
        count: 1,
        up_to: false,
        source_id,
        ..
    } = &r.state().waiting_for
    else {
        panic!(
            "expected a choice of linked creatures, got {:?}",
            r.state().waiting_for
        )
    };
    assert_eq!(*source_id, lazav);
    assert_eq!(cards.len(), 2);
    assert!(cards.contains(&first) && cards.contains(&second));
    cards[0]
}

fn choose_riddler(r: &mut GameRunner, lazav: ObjectId, riddler: ObjectId) {
    r.act(GameAction::SelectCards {
        cards: vec![riddler],
    })
    .unwrap();
    assert_form(r, lazav, RIDDLER);
    assert_eq!(r.state().objects[&riddler].zone, Zone::Exile);
}

// CR 510.1a + CR 510.1b: the two unblocked attackers deal four and two.
#[test]
fn accepted_copy_deals_lethal_before_the_turn_ends() {
    let db = shared_card_db().unwrap();
    let mut game = board(2);
    let lazav = game.add_real_card(P0, "Lazav, Wearer of Faces", Zone::Battlefield, db);
    let pilferer = game.add_real_card(P0, "Ghostly Pilferer", Zone::Battlefield, db);
    let riddler = game.add_real_card(P1, "Quantum Riddler", Zone::Graveyard, db);
    game.with_life(P1, 6).with_cards_in_hand(P0, &["Island"]);
    let mut r = game.build();
    let clue = attack(&mut r, &[lazav, pilferer], P1, riddler);
    activate(&mut r, lazav, clue);
    r.resolve_top();

    // Declining is the control for the same attack.
    let mut decline = GameRunner::from_state(r.state().clone());
    decide(&mut decline, lazav, false);
    assert_form(&decline, lazav, LAZAV);
    draw(&mut decline, clue, 3);
    decline.combat_damage();
    assert_eq!(decline.state().players[1].life, 2);
    settled(&decline);

    let incarnation = r.state().objects[&lazav].incarnation;
    decide(&mut r, lazav, true);
    assert_form(&r, lazav, RIDDLER);
    assert_eq!(r.state().objects[&lazav].incarnation, incarnation);
    assert!(unblocked_attackers(r.state()).contains(&lazav));
    assert_eq!(r.state().objects[&riddler].zone, Zone::Exile);
    draw(&mut r, clue, 3);
    r.combat_damage();
    assert_eq!(r.state().players[1].life, 0);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    ));
}

// CR 608.2d + CR 514.2: select one linked card on resolution. The copy
// lasts through the end step and expires during cleanup.
#[test]
fn choose_the_second_creature_exiled_by_this_source_only() {
    let db = shared_card_db().unwrap();
    let mut game = board(2);
    let lazav = game.add_real_card(P0, LAZAV, Zone::Battlefield, db);
    let opposite = game.add_real_card(P1, LAZAV, Zone::Battlefield, db);
    let first = game.add_real_card(P0, "Hill Giant", Zone::Graveyard, db);
    let foreign = game.add_real_card(P0, "Savannah Lions", Zone::Graveyard, db);
    let riddler = game.add_real_card(P1, RIDDLER, Zone::Graveyard, db);
    let mut r = game.build();
    decline_first_attack(&mut r, lazav, P1, first);
    let theirs = attack(&mut r, &[opposite], P0, foreign);
    next_upkeep(&mut r, P0);
    let clue = attack(&mut r, &[lazav], P1, riddler);
    activate(&mut r, lazav, clue);
    r.resolve_top();
    let offered_first = accept_pair(&mut r, lazav, first, riddler);
    assert_ne!(offered_first, riddler, "exercise a non-first choice");
    let legal = engine::ai_support::legal_actions(r.state());
    for id in [first, riddler] {
        assert!(legal.contains(&GameAction::SelectCards { cards: vec![id] }));
    }
    for cards in [vec![], vec![first, riddler], vec![foreign]] {
        let mut invalid = GameRunner::from_state(r.state().clone());
        assert!(invalid.act(GameAction::SelectCards { cards }).is_err());
    }
    choose_riddler(&mut r, lazav, riddler);
    for id in [first, foreign] {
        assert_eq!(r.state().objects[&id].zone, Zone::Exile);
    }
    assert!(r.state().battlefield.contains(&theirs));
    draw(&mut r, clue, 4);
    for _ in 0..16 {
        if r.state().phase == Phase::End {
            break;
        }
        assert!(r.state().stack.is_empty());
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        r.act(GameAction::PassPriority).unwrap();
    }
    assert_eq!(r.state().phase, Phase::End);
    settled(&r);
    assert_form(&r, lazav, RIDDLER);
    next_upkeep(&mut r, P1);
    assert_form(&r, lazav, LAZAV);
}

// CR 608.2d: no impossible copy. CR 400.7: Cloudshift returns a new Lazav.
#[test]
fn no_copy_when_the_linked_card_is_a_land() {
    let db = shared_card_db().unwrap();
    let mut game = board(2);
    for _ in 0..3 {
        game.add_basic_land(P0, ManaColor::White);
    }
    let lazav = game.add_real_card(P0, LAZAV, Zone::Battlefield, db);
    let land = game.add_real_card(P0, "Island", Zone::Graveyard, db);
    let riddler = game.add_real_card(P1, RIDDLER, Zone::Graveyard, db);
    let blink = game.add_real_card(P0, "Cloudshift", Zone::Hand, db);
    let mut r = game.build();

    let mut no_copy = GameRunner::from_state(r.state().clone());
    let clue = attack(&mut no_copy, &[lazav], P1, land);
    activate(&mut no_copy, lazav, clue);
    no_copy.resolve_top();
    assert_form(&no_copy, lazav, LAZAV);
    draw(&mut no_copy, clue, 3);

    let clue = attack(&mut r, &[lazav], P1, riddler);
    activate(&mut r, lazav, clue);
    let mut stale = GameRunner::from_state(r.state().clone());
    let incarnation = stale.state().objects[&lazav].incarnation;
    stale.cast(blink).target_object(lazav).commit();
    stale.resolve_top();
    assert_eq!(stale.state().objects[&blink].zone, Zone::Graveyard);
    assert_ne!(stale.state().objects[&lazav].incarnation, incarnation);
    assert_eq!(stale.state().stack.len(), 2);
    stale.resolve_top();
    assert_form(&stale, lazav, LAZAV);
    draw(&mut stale, clue, 2);

    r.resolve_top();
    decide(&mut r, lazav, true);
    assert_form(&r, lazav, RIDDLER);
    draw(&mut r, clue, 3);
}

// CR 702.26b: a phased-out Lazav is treated as though it doesn't exist, so it
// can't become the copy. Slip Out the Back keeps the same Lazav and the same
// linked card, so only the phasing differs from the accepting control.
#[test]
fn no_copy_while_lazav_is_phased_out() {
    let db = shared_card_db().unwrap();
    let mut game = board(2);
    game.add_basic_land(P0, ManaColor::Blue);
    let lazav = game.add_real_card(P0, LAZAV, Zone::Battlefield, db);
    let riddler = game.add_real_card(P1, RIDDLER, Zone::Graveyard, db);
    let slip = game.add_real_card(P0, "Slip Out the Back", Zone::Hand, db);
    let mut r = game.build();

    let clue = attack(&mut r, &[lazav], P1, riddler);
    activate(&mut r, lazav, clue);
    let mut phased = GameRunner::from_state(r.state().clone());
    let incarnation = phased.state().objects[&lazav].incarnation;
    phased.cast(slip).target_object(lazav).commit();
    phased.resolve_top();
    assert_eq!(phased.state().objects[&slip].zone, Zone::Graveyard);
    assert!(phased.state().objects[&lazav].is_phased_out());
    assert_eq!(phased.state().objects[&lazav].incarnation, incarnation);
    assert_eq!(phased.state().objects[&riddler].zone, Zone::Exile);
    assert_eq!(phased.state().stack.len(), 2);
    phased.resolve_top();
    assert_eq!(phased.state().objects[&lazav].name, LAZAV);
    draw(&mut phased, clue, 2);

    r.resolve_top();
    decide(&mut r, lazav, true);
    assert_form(&r, lazav, RIDDLER);
    draw(&mut r, clue, 3);
}

// CR 800.4a: the departing player's cards leave the game. A live chooser
// gets the sole remaining option, or none if both cards left.
#[test]
fn linked_donor_owner_concedes() {
    let db = shared_card_db().unwrap();
    for owner in [P2, P0] {
        let mut game = board(3);
        let lazav = game.add_real_card(P0, LAZAV, Zone::Battlefield, db);
        let first = game.add_real_card(P2, "Hill Giant", Zone::Graveyard, db);
        let riddler = game.add_real_card(owner, RIDDLER, Zone::Graveyard, db);
        let mut r = game.build();
        decline_first_attack(&mut r, lazav, P1, first);
        next_upkeep(&mut r, P2);
        next_upkeep(&mut r, P0);
        let clue = attack(&mut r, &[lazav], P1, riddler);
        activate(&mut r, lazav, clue);
        r.resolve_top();

        assert_eq!(r.state().objects[&first].owner, P2);
        assert_eq!(r.state().objects[&riddler].owner, owner);
        if owner == P2 {
            let mut at_offer = GameRunner::from_state(r.state().clone());
            at_offer.act(GameAction::Concede { player_id: P2 }).unwrap();
            assert!(at_offer.state().players[2].is_eliminated);
            if matches!(
                at_offer.state().waiting_for,
                WaitingFor::OptionalEffectChoice { .. }
            ) {
                decide(&mut at_offer, lazav, true);
            }
            assert_form(&at_offer, lazav, LAZAV);
            draw(&mut at_offer, clue, 4);
        }

        accept_pair(&mut r, lazav, first, riddler);
        r.act(GameAction::Concede { player_id: P2 }).unwrap();
        assert!(r.state().players[2].is_eliminated);
        assert_form(&r, lazav, if owner == P0 { RIDDLER } else { LAZAV });
        draw(&mut r, clue, 4);
    }
}

// CR 113.8 + CR 800.4a: when the trigger controller leaves, the creature
// goes back to its owner. That player doesn't inherit the copy choice.
#[test]
fn copy_chooser_concedes_while_lazav_and_a_donor_remain() {
    let db = shared_card_db().unwrap();
    for owner in [P2, P0] {
        let mut game = board(3);
        game.add_basic_land(P0, ManaColor::Blue);
        game.add_basic_land(P0, ManaColor::Blue);
        let lazav = game.add_real_card(P1, LAZAV, Zone::Battlefield, db);
        let control = game.add_real_card(P0, "Control Magic", Zone::Hand, db);
        let first = game.add_real_card(owner, "Hill Giant", Zone::Graveyard, db);
        let riddler = game.add_real_card(P1, RIDDLER, Zone::Graveyard, db);
        let mut r = game.build();
        let incarnation = r.state().objects[&lazav].incarnation;
        r.cast(control).target_object(lazav).commit();
        r.resolve_top();
        settled(&r);
        assert_eq!(
            r.state().objects[&control].attached_to,
            Some(AttachTarget::Object(lazav))
        );
        assert_eq!(r.state().objects[&lazav].controller, P0);
        assert_eq!(r.state().objects[&lazav].incarnation, incarnation);

        // CR 302.6: wait until P0 has controlled Lazav since the turn began.
        next_upkeep(&mut r, P1);
        next_upkeep(&mut r, P2);
        next_upkeep(&mut r, P0);
        decline_first_attack(&mut r, lazav, P2, first);
        next_upkeep(&mut r, P2);
        next_upkeep(&mut r, P0);
        let clue = attack(&mut r, &[lazav], P2, riddler);
        next_upkeep(&mut r, P1);
        r.act(GameAction::PassPriority).unwrap();
        priority(&r, P2);
        r.act(GameAction::PassPriority).unwrap();
        activate(&mut r, lazav, clue);
        r.resolve_top();
        accept_pair(&mut r, lazav, first, riddler);

        assert_eq!(r.state().objects[&first].owner, owner);
        assert_eq!(r.state().objects[&riddler].owner, P1);
        let mut live = GameRunner::from_state(r.state().clone());
        choose_riddler(&mut live, lazav, riddler);
        draw(&mut live, clue, 5);

        r.act(GameAction::Concede { player_id: P0 }).unwrap();
        assert!(r.state().players[0].is_eliminated);
        assert!(!r.state().players[1].is_eliminated);
        assert!(!r.state().players[2].is_eliminated);
        assert!(!r.state().battlefield.contains(&control));
        assert_eq!(r.state().objects[&riddler].zone, Zone::Exile);
        if owner == P2 {
            assert_eq!(r.state().objects[&first].zone, Zone::Exile);
        }
        assert_eq!(r.state().objects[&lazav].controller, P1);
        assert_eq!(r.state().objects[&lazav].incarnation, incarnation);
        assert_form(&r, lazav, LAZAV);
        assert_eq!(r.state().active_player, P1);
        settled(&r);
    }
}
