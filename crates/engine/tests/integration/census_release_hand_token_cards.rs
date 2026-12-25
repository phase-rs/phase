//! Printed hand and token census witnesses.
//!
//! Bandit's Talent separates opponents' payments, Borrowed Knowledge separates
//! modes, Dinrova Horror follows ownership and Gerrard counts the chosen hand.
//! Eruth replaces individual draws, Kami pays to channel and Krang draws the
//! difference. Flamehold Grappler and Kurkesh distinguish which casts and
//! activations to copy. Roving Actuator offers the exiled card's free copy.
//! Not Dead After All, Peel Out and Spyglass Siren exercise the Role, Banana
//! and Map themselves.
//!
//! All cards come from the shared printed fixture. Only starting zones and
//! mana are staged. Every subsequent action goes through GameRunner.

use engine::game::combat::AttackTarget;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::parser::oracle::{parse_oracle_text, ParsedAbilities};
use engine::types::ability::{
    AbilityCost, AbilityDefinition, AbilityKind, ContinuousModification, Effect, ManaContribution,
    ManaProduction, PreventionAmount, PreventionScope, QuantityExpr, SacrificeCost,
    StaticDefinition, TargetFilter, TargetRef,
};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, ManaChoice, ManaChoicePrompt, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::{EtbTapState, Zone};
use engine::types::TriggerMode;

use crate::support::shared_card_db;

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

fn stats(r: &GameRunner, id: ObjectId) -> (i32, i32) {
    let o = &r.state().objects[&id];
    (
        o.power(Reader::Outside).unwrap(),
        o.toughness(Reader::Outside).unwrap(),
    )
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

fn select(r: &mut GameRunner, cards: &[ObjectId]) {
    r.act(GameAction::SelectCards {
        cards: cards.to_vec(),
    })
    .expect("choose offered cards");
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

fn tokens(r: &GameRunner) -> Vec<ObjectId> {
    r.state()
        .objects
        .values()
        .filter(|o| o.is_token && o.zone == Zone::Battlefield)
        .map(|o| o.id)
        .collect()
}

fn one_token(r: &GameRunner) -> ObjectId {
    let ids = tokens(r);
    assert_eq!(ids.len(), 1);
    let id = ids[0];
    assert_eq!(r.state().objects[&id].controller, P0);
    id
}

// CR 601.2h + CR 602.2b: both parts of the cost must be paid by the same token.
fn tapped_and_sacrificed(events: &[GameEvent], token: ObjectId) {
    assert!(events.iter().any(|e| matches!(e,
        GameEvent::PermanentTapped { object_id, .. } if *object_id == token
    )));
    assert!(events.iter().any(|e| matches!(e,
        GameEvent::PermanentSacrificed { object_id, .. } if *object_id == token
    )));
}

fn finish(r: &mut GameRunner) {
    r.advance_until_stack_empty();
    settled(r);
}

fn pool(s: &mut GameScenario, mana: &[ManaType]) {
    s.with_mana_pool(
        P0,
        mana.iter()
            .map(|&kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
            .collect(),
    );
}

// CR 118.12a + CR 101.4: each opponent makes their own payment decision in turn order.
#[test]
fn bandits_talent_only_the_opponent_who_declines_discards_two() {
    let mut s = three();
    let class = card(&mut s, P0, "Bandit's Talent", Zone::Hand);
    let mine = card(&mut s, P0, "Shock", Zone::Hand);
    let land = card(&mut s, P1, "Forest", Zone::Hand);
    let keep = card(&mut s, P1, "Grizzly Bears", Zone::Hand);
    let pay = card(&mut s, P1, "Shock", Zone::Hand);
    let first = card(&mut s, P2, "Plains", Zone::Hand);
    let other = card(&mut s, P2, "Shock", Zone::Hand);
    let second = card(&mut s, P2, "Island", Zone::Hand);
    let mut r = s.build();
    r.cast(class).resolve();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::UnlessPayment { player: P1, .. }
    ));
    r.act(GameAction::PayUnlessCost { pay: true }).unwrap();
    let WaitingFor::WardDiscardChoice {
        player: P1,
        cards,
        remaining: 1,
        ..
    } = &r.state().waiting_for
    else {
        panic!("nonland payment")
    };
    exact(cards, &[keep, pay]);
    r.act(GameAction::SelectCards { cards: vec![land] })
        .expect_err("one land cannot pay");
    select(&mut r, &[pay]);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::UnlessPayment { player: P2, .. }
    ));
    r.act(GameAction::PayUnlessCost { pay: false }).unwrap();
    let WaitingFor::DiscardChoice {
        player: P2,
        cards,
        count: 2,
        up_to: false,
        ..
    } = &r.state().waiting_for
    else {
        panic!("P2 owes two cards: {:?}", r.state().waiting_for)
    };
    exact(cards, &[first, other, second]);
    select(&mut r, &[first, second]);
    finish(&mut r);
    for id in [pay, first, second] {
        assert_eq!(zone(&r, id), Zone::Graveyard);
    }
    for id in [mine, land, keep, other] {
        assert_eq!(zone(&r, id), Zone::Hand);
    }
}

// CR 601.2c + CR 701.9a: only the first mode targets, both discard the caster's hand.
#[test]
fn borrowed_knowledge_counts_the_chosen_opponent_or_the_actual_discard() {
    for (mode, who, size, n) in [
        (0, P2, 2, 3),
        (0, P1, 2, 1),
        (0, P2, 0, 3),
        (0, P1, 3, 1),
        (1, P0, 0, 0),
        (1, P0, 2, 2),
        (1, P0, 3, 3),
    ] {
        let mut s = three();
        let spell = card(&mut s, P0, "Borrowed Knowledge", Zone::Hand);
        let old: Vec<_> = ["Plains", "Island", "Forest"]
            .into_iter()
            .take(size)
            .map(|name| card(&mut s, P0, name, Zone::Hand))
            .collect();
        let p1 = card(&mut s, P1, "Shock", Zone::Hand);
        let p2 = ["Island", "Mountain", "Forest"].map(|name| card(&mut s, P2, name, Zone::Hand));
        for _ in 0..4 {
            card(&mut s, P0, "Swamp", Zone::Library);
        }
        let mut r = s.build();
        start(&mut r, spell);
        let WaitingFor::ModeChoice {
            player: P0,
            modal,
            unavailable_modes,
            ..
        } = &r.state().waiting_for
        else {
            panic!("choose one")
        };
        assert_eq!(
            (modal.min_choices, modal.max_choices, modal.mode_count),
            (1, 1, 2)
        );
        assert!(unavailable_modes.is_empty());
        r.act(GameAction::SelectModes {
            indices: vec![mode],
        })
        .unwrap();
        if mode == 0 {
            targets(&r, &[TargetRef::Player(P1), TargetRef::Player(P2)], false);
            r.act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P0)),
            })
            .expect_err("opponent only");
            choose(&mut r, TargetRef::Player(who));
        }
        finish(&mut r);
        for id in old {
            assert_eq!(zone(&r, id), Zone::Graveyard);
        }
        assert_eq!(r.state().players[0].hand.len(), n);
        assert_eq!(r.state().players[0].library.len(), 4 - n);
        hand(&r, 1, &[p1]);
        hand(&r, 2, &p2);
    }
}

// CR 608.2c: the owner may discard the card that just returned.
#[test]
fn dinrova_horror_only_the_owner_discards_after_the_bounce() {
    for bounce_land in [false, true] {
        let mut s = three();
        let horror = card(&mut s, P0, "Dinrova Horror", Zone::Hand);
        let mine = card(&mut s, P0, "Island", Zone::Hand);
        let bear = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
        let land = card(&mut s, P1, "Mountain", Zone::Battlefield);
        let old = card(&mut s, P1, "Forest", Zone::Hand);
        let ray = card(&mut s, P2, "Ray of Command", Zone::Hand);
        let theirs = card(&mut s, P2, "Plains", Zone::Hand);
        let mut r = s.build();
        priority(&mut r, P2);
        r.cast(ray).target_object(bear).resolve();
        settled(&r);
        assert_eq!(r.state().objects[&bear].controller, P2);
        priority(&mut r, P0);
        r.cast(horror).commit();
        round(&mut r);
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ));
        targets(&r, &[horror, bear, land].map(TargetRef::Object), false);
        let (bounced, remaining) = if bounce_land {
            (land, bear)
        } else {
            (bear, land)
        };
        choose(&mut r, TargetRef::Object(bounced));
        r.advance_until_stack_empty();
        let WaitingFor::DiscardChoice {
            player: P1,
            cards,
            count: 1,
            up_to: false,
            ..
        } = &r.state().waiting_for
        else {
            panic!("owner discards")
        };
        exact(cards, &[old, bounced]);
        hand(&r, 1, &[old, bounced]);
        select(&mut r, &[old]);
        finish(&mut r);
        assert_eq!(zone(&r, old), Zone::Graveyard);
        assert_eq!(zone(&r, remaining), Zone::Battlefield);
        for (seat, id) in [mine, bounced, theirs].into_iter().enumerate() {
            hand(&r, seat, &[id]);
        }
    }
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

fn offered(r: &GameRunner, id: ObjectId) -> bool {
    engine::ai_support::legal_actions(r.state())
        .iter()
        .any(|a| matches!(a, GameAction::CastSpell { object_id, .. } if *object_id == id))
}

// CR 121.2 + CR 614.1a: two draws produce two replacements, even with no cards left.
#[test]
fn eruth_replaces_only_her_controllers_draws_and_permissions_expire() {
    let mut s = table();
    card(&mut s, P1, "Eruth, Tormented Prophet", Zone::Battlefield);
    let mine = card(&mut s, P0, "Inspiration", Zone::Hand);
    let theirs = card(&mut s, P0, "Inspiration", Zone::Hand);
    let draws = ["Island", "Forest"].map(|n| card(&mut s, P0, n, Zone::Library));
    let exiled = ["Shock", "Lightning Bolt", "Shock", "Lightning Bolt"]
        .map(|n| card(&mut s, P1, n, Zone::Library));
    let unrelated = card(&mut s, P1, "Shock", Zone::Exile);
    let land = card(&mut s, P1, "Mountain", Zone::Battlefield);
    let mut r = s.build();
    r.cast(mine).target_player(P0).resolve();
    settled(&r);
    hand(&r, 0, &[theirs, draws[0], draws[1]]);
    r.cast(theirs).target_player(P1).resolve();
    settled(&r);
    hand(&r, 1, &[]);
    priority(&mut r, P0);
    for id in exiled {
        assert_eq!(zone(&r, id), Zone::Exile);
        assert!(!offered(&r, id));
    }
    priority(&mut r, P1);
    for id in exiled {
        assert!(offered(&r, id));
    }
    assert!(!offered(&r, unrelated));
    r.cast(exiled[0])
        .target_player(P0)
        .resolve()
        .assert_life_delta(P0, -2);
    settled(&r);
    // CR 121.6a + CR 514.2: the empty-library draw is still replaced, but the
    // previous turn's permissions have ended.
    assert!(r.state().players[1].library.is_empty());
    next_main(&mut r);
    assert_eq!(r.state().active_player, P1);
    tap(&mut r, land);
    for &id in &exiled[1..] {
        assert_eq!(zone(&r, id), Zone::Exile);
        assert!(!offered(&r, id));
    }
}

// CR 701.18b: "play" also permits a land drop. A third card stays in the library.
#[test]
fn eruth_allows_only_the_top_pair_to_be_played() {
    let mut s = table();
    card(&mut s, P0, "Eruth, Tormented Prophet", Zone::Battlefield);
    let spell = card(&mut s, P0, "Revitalize", Zone::Hand);
    let first = card(&mut s, P0, "Shock", Zone::Library);
    let land = card(&mut s, P0, "Forest", Zone::Library);
    let third = card(&mut s, P0, "Island", Zone::Library);
    let unrelated = card(&mut s, P0, "Plains", Zone::Exile);
    let mut r = s.build();
    r.cast(spell).resolve();
    settled(&r);
    hand(&r, 0, &[]);
    assert_eq!(zone(&r, first), Zone::Exile);
    assert!(offered(&r, first));
    assert_eq!(zone(&r, land), Zone::Exile);
    assert_eq!(r.state().players[0].library.front(), Some(&third));
    let lands: Vec<_> = engine::ai_support::legal_actions(r.state())
        .into_iter()
        .filter_map(|action| match action {
            GameAction::PlayLand { object_id, .. } => Some(object_id),
            _ => None,
        })
        .collect();
    assert_eq!(lands, [land]);
    r.act(GameAction::PlayLand {
        object_id: land,
        card_id: r.state().objects[&land].card_id,
    })
    .expect("play the second card from exile");
    settled(&r);
    assert_eq!(zone(&r, land), Zone::Battlefield);
    assert_eq!(zone(&r, unrelated), Zone::Exile);
}

fn retarget(r: &mut GameRunner) {
    let WaitingFor::CopyRetarget {
        player: P0,
        target_slots,
        ..
    } = &r.state().waiting_for
    else {
        panic!("copy targets: {:?}", r.state().waiting_for)
    };
    assert_eq!(target_slots.len(), 1);
    assert_eq!(target_slots[0].current, Some(TargetRef::Player(P1)));
    assert!(target_slots[0]
        .legal_alternatives
        .contains(&TargetRef::Player(P0)));
    choose(r, TargetRef::Player(P0));
    finish(r);
}

// CR 707.10f: only the copy of the next permanent spell becomes a token.
#[test]
fn flamehold_grappler_skips_opponents_and_copies_just_one_creature() {
    let mut s = table();
    let grappler = card(&mut s, P0, "Flamehold Grappler", Zone::Hand);
    let shock = card(&mut s, P1, "Shock", Zone::Hand);
    let bear = card(&mut s, P0, "Grizzly Bears", Zone::Hand);
    let wurm = card(&mut s, P0, "Craw Wurm", Zone::Hand);
    let forests: [_; 8] = std::array::from_fn(|_| card(&mut s, P0, "Forest", Zone::Battlefield));
    let mut r = s.build();
    r.cast(grappler).resolve();
    settled(&r);
    assert!(r.state().objects[&grappler].has_keyword(&Keyword::FirstStrike));
    priority(&mut r, P1);
    r.cast(shock)
        .target_player(P0)
        .resolve()
        .assert_life_delta(P0, -2);
    settled(&r);
    let turn = r.state().turn_number;
    r.advance_to_phase(Phase::PostCombatMain);
    if matches!(r.state().waiting_for, WaitingFor::DeclareAttackers { .. }) {
        r.declare_attackers(&[]).unwrap();
        r.advance_to_phase(Phase::PostCombatMain);
    }
    assert_eq!(r.state().turn_number, turn);
    assert_eq!(r.state().phase, Phase::PostCombatMain);
    for land in forests {
        tap(&mut r, land);
    }
    r.cast(bear).resolve();
    settled(&r);
    let token = one_token(&r);
    assert_eq!(r.state().objects[&token].name, "Grizzly Bears");
    assert_eq!(stats(&r, token), (2, 2));
    r.cast(wurm).resolve();
    settled(&r);
    assert_eq!(tokens(&r), [token]);
    for id in [bear, wurm] {
        assert_eq!(zone(&r, id), Zone::Battlefield);
    }
}

// CR 707.10c + CR 514.2: the new targets are optional and the unused trigger expires.
#[test]
fn flamehold_grappler_retargets_this_turn_only() {
    for expire in [false, true] {
        let mut s = table();
        let grappler = card(&mut s, P0, "Flamehold Grappler", Zone::Hand);
        let shock = card(&mut s, P0, "Shock", Zone::Hand);
        let land = card(&mut s, P0, "Mountain", Zone::Battlefield);
        card(&mut s, P1, "Island", Zone::Library);
        let mut r = s.build();
        r.cast(grappler).resolve();
        settled(&r);
        if expire {
            next_main(&mut r);
            priority(&mut r, P0);
            tap(&mut r, land);
        }
        r.cast(shock).target_player(P1).resolve();
        if !expire {
            retarget(&mut r);
        }
        settled(&r);
        assert_eq!((r.life(P0), r.life(P1)), (if expire { 20 } else { 18 }, 18));
    }
}

// CR 603.3d + CR 608.2h: lock in the opponent first and count their hand on resolution.
#[test]
fn gerrard_counts_only_the_targeted_opponents_current_hand() {
    for (target, gain) in [(P1, 1), (P2, 2)] {
        let mut s = three();
        s.at_phase(Phase::Untap);
        card(&mut s, P0, "Gerrard Capashen", Zone::Battlefield);
        card(&mut s, P1, "Forest", Zone::Hand);
        let shock = card(&mut s, P2, "Shock", Zone::Hand);
        let land = card(&mut s, P2, "Mountain", Zone::Battlefield);
        for _ in 0..2 {
            card(&mut s, P2, "Island", Zone::Hand);
        }
        let mut r = s.build();
        r.advance_to_upkeep();
        targets(&r, &[TargetRef::Player(P1), TargetRef::Player(P2)], false);
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect_err("Gerrard cannot target his controller");
        choose(&mut r, TargetRef::Player(target));
        priority(&mut r, P2);
        tap(&mut r, land);
        r.cast(shock).target_player(P1).resolve();
        settled(&r);
        assert_eq!((r.life(P0), r.life(P1), r.life(P2)), (20 + gain, 18, 20));
    }
}

#[test]
fn gerrard_does_not_trigger_during_an_opponents_upkeep() {
    let mut s = three();
    s.at_phase(Phase::Untap);
    card(&mut s, P1, "Gerrard Capashen", Zone::Battlefield);
    card(&mut s, P0, "Forest", Zone::Hand);
    let mut r = s.build();
    r.advance_to_upkeep();
    assert_eq!(r.state().active_player, P0);
    assert_eq!(r.state().phase, Phase::Upkeep);
    settled(&r);
    assert_eq!(r.life(P1), 20);
}

#[test]
fn gerrard_can_tap_a_creature_only_while_attacking() {
    let mut s = table();
    let g = card(&mut s, P0, "Gerrard Capashen", Zone::Battlefield);
    let bear = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    let other = card(&mut s, P1, "Craw Wurm", Zone::Battlefield);
    let lands: [_; 8] = std::array::from_fn(|_| card(&mut s, P0, "Plains", Zone::Battlefield));
    let mut r = s.build();
    r.act(activation(g, 0)).expect_err("before attack");
    r.advance_to_combat();
    r.declare_attackers(&[(g, AttackTarget::Player(P1))])
        .unwrap();
    for &id in &lands[..4] {
        tap(&mut r, id);
    }
    r.activate(g, 0).target_object(bear).resolve();
    settled(&r);
    assert!(r.state().objects[&bear].tapped);
    assert!(!r.state().objects[&other].tapped);
    round(&mut r);
    r.declare_blockers(&[]).unwrap();
    r.combat_damage();
    r.advance_to_phase(Phase::PostCombatMain);
    assert_eq!(r.state().phase, Phase::PostCombatMain);
    for &id in &lands[4..] {
        tap(&mut r, id);
    }
    r.act(activation(g, 0)).expect_err("after combat");
    settled(&r);
}

// CR 113.6j + CR 602.2b: discard the source from hand and pay the full mana cost.
#[test]
fn kami_of_bamboo_groves_channel_costs_two_and_green_and_kami_itself() {
    use ManaType::{Colorless as C, Green as G};
    for mana in [&[G, C][..], &[C, C, C], &[G, C, C]] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        pool(&mut s, mana);
        let kami = card(&mut s, P0, "Kami of Bamboo Groves", Zone::Hand);
        let keep = card(&mut s, P0, "Grizzly Bears", Zone::Hand);
        let mut r = s.build();
        if mana != [G, C, C] {
            r.act(activation(kami, 0)).expect_err("insufficient mana");
            settled(&r);
            hand(&r, 0, &[kami, keep]);
            continue;
        }
        r.act(activation(kami, 0)).unwrap();
        assert_eq!(zone(&r, kami), Zone::Graveyard);
        assert_eq!(r.state().players[0].mana_pool.total(), 0);
        hand(&r, 0, &[keep]);
        finish(&mut r);
        let hand = &r.state().players[0].hand;
        assert_eq!(hand.len(), 3);
        assert!(hand.contains(&keep));
        for &id in hand.iter().filter(|&&id| id != keep) {
            let o = &r.state().objects[&id];
            assert_eq!(o.name, "Forest");
            assert!(!o.is_token);
            assert_eq!(o.owner, P0);
        }
    }
}

#[test]
fn kami_of_bamboo_groves_optional_land_enters_tapped() {
    for accept in [true, false] {
        let mut s = table();
        let kami = card(&mut s, P0, "Kami of Bamboo Groves", Zone::Hand);
        let land = card(&mut s, P0, "Island", Zone::Hand);
        let keep = card(&mut s, P0, "Forest", Zone::Hand);
        let bear = card(&mut s, P0, "Grizzly Bears", Zone::Hand);
        let mut r = s.build();
        r.cast(kami).commit().stop_at_optional().resolve();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ));
        r.act(GameAction::DecideOptionalEffect { accept }).unwrap();
        if accept {
            let WaitingFor::EffectZoneChoice {
                player: P0,
                cards,
                count: 1,
                ..
            } = &r.state().waiting_for
            else {
                panic!("land selection: {:?}", r.state().waiting_for)
            };
            exact(cards, &[land, keep]);
            select(&mut r, &[land]);
        }
        finish(&mut r);
        assert_eq!(
            zone(&r, land),
            if accept {
                Zone::Battlefield
            } else {
                Zone::Hand
            }
        );
        assert_eq!(r.state().objects[&land].tapped, accept);
        for id in [keep, bear] {
            assert_eq!(zone(&r, id), Zone::Hand);
        }
        r.act(activation(kami, 0))
            .expect_err("no channel on battlefield");
        settled(&r);
    }
}

// CR 603.4 + CR 702.41a: check the hand on entry and again on resolution.
// Only controlled artifacts reduce the cost. Krang itself never adds power.
#[test]
fn krang_draws_the_difference_only_below_four() {
    for (size, respond) in [
        (0, false),
        (1, false),
        (3, false),
        (4, false),
        (5, false),
        (1, true),
        (2, true),
        (3, true),
    ] {
        let mut s = table();
        let krang = card(&mut s, P0, "Krang, Master Mind", Zone::Hand);
        card(&mut s, P0, "Memnite", Zone::Battlefield);
        card(&mut s, P0, "Ornithopter", Zone::Battlefield);
        card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        card(&mut s, P1, "Mind Stone", Zone::Battlefield);
        let recall = respond.then(|| card(&mut s, P0, "Ancestral Recall", Zone::Hand));
        for _ in usize::from(respond)..size {
            card(&mut s, P0, "Forest", Zone::Hand);
        }
        for _ in 0..6 {
            card(&mut s, P0, "Island", Zone::Library);
        }
        let mut r = s.build();
        let before = r.state().players[0].mana_pool.total();
        r.cast(krang).commit();
        assert_eq!(before - r.state().players[0].mana_pool.total(), 6);
        round(&mut r);
        assert_eq!(stats(&r, krang), (3, 4));
        assert_eq!(r.state().players[0].hand.len(), size);
        assert_eq!(r.state().stack.len(), usize::from(size < 4));
        if let Some(spell) = recall {
            r.cast(spell).target_player(P0).commit();
            round(&mut r);
            // At five, an unchecked absolute difference would draw one more.
            assert_eq!(r.state().players[0].hand.len(), size + 2);
            assert_eq!(r.state().stack.len(), 1);
        }
        finish(&mut r);
        let recall_draws = if respond { 3 } else { 0 };
        let before_trigger = size + recall_draws - usize::from(respond);
        let krang_draws = 4usize.saturating_sub(before_trigger);
        assert_eq!(
            r.state().players[0].hand.len(),
            before_trigger + krang_draws
        );
        assert_eq!(
            r.state().players[0].library.len(),
            6 - recall_draws - krang_draws
        );
    }
}

// CR 118.12 + CR 707.10c: pay once for the copy and choose a different recipient.
#[test]
fn kurkesh_can_copy_a_live_or_sacrificed_artifacts_ability() {
    for (name, damage) in [("Rod of Ruin", 1), ("Pyrite Spellbomb", 2)] {
        for pay in [true, false] {
            let mut s = table();
            card(&mut s, P0, "Kurkesh, Onakke Ancient", Zone::Battlefield);
            let source = card(&mut s, P0, name, Zone::Battlefield);
            let mut r = s.build();
            r.activate(source, 0)
                .target_player(P1)
                .stop_at_optional()
                .resolve();
            assert!(
                matches!(
                    r.state().waiting_for,
                    WaitingFor::OptionalEffectChoice { player: P0, .. }
                ),
                "{:?}",
                r.state().waiting_for
            );
            assert_eq!(
                zone(&r, source),
                if damage == 2 {
                    Zone::Graveyard
                } else {
                    Zone::Battlefield
                }
            );
            let total = r.state().players[0].mana_pool.total();
            let red = r.state().players[0].mana_pool.count_color(ManaType::Red);
            r.act(GameAction::DecideOptionalEffect { accept: pay })
                .unwrap();
            r.advance_until_stack_empty();
            if pay {
                retarget(&mut r);
            }
            settled(&r);
            assert_eq!(
                red - r.state().players[0].mana_pool.count_color(ManaType::Red),
                if pay { 1 } else { 0 }
            );
            assert_eq!(
                total - r.state().players[0].mana_pool.total(),
                if pay { 1 } else { 0 }
            );
            assert_eq!(r.life(P1), 20 - damage);
            assert_eq!(r.life(P0), if pay { 20 - damage } else { 20 });
        }
    }
}

#[test]
fn kurkesh_cannot_pay_for_the_copy_with_nonred_mana() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    pool(&mut s, &[ManaType::Blue; 6]);
    card(&mut s, P0, "Kurkesh, Onakke Ancient", Zone::Battlefield);
    let rod = card(&mut s, P0, "Rod of Ruin", Zone::Battlefield);
    let mut r = s.build();
    r.activate(rod, 0)
        .target_player(P1)
        .stop_at_optional()
        .resolve();
    settled(&r);
    assert_eq!(
        r.state().players[0].mana_pool.count_color(ManaType::Blue),
        3
    );
    assert_eq!((r.life(P0), r.life(P1)), (20, 19));
}

// CR 109.2: an artifact card activated from hand or graveyard isn't an artifact permanent.
#[test]
fn kurkesh_excludes_other_zones_mana_nonartifacts_and_opponents() {
    let mut s = table();
    card(&mut s, P0, "Kurkesh, Onakke Ancient", Zone::Battlefield);
    let hulk = card(&mut s, P0, "Glassdust Hulk", Zone::Hand);
    let draw = card(&mut s, P0, "Forest", Zone::Library);
    let scrap = card(&mut s, P0, "Scrapheap Scrounger", Zone::Graveyard);
    let fuel = card(&mut s, P0, "Grizzly Bears", Zone::Graveyard);
    let stone = card(&mut s, P0, "Mind Stone", Zone::Battlefield);
    let healer = card(&mut s, P0, "Soulmender", Zone::Battlefield);
    let rod = card(&mut s, P1, "Rod of Ruin", Zone::Battlefield);
    let mut r = s.build();
    r.activate(hulk, 0).stop_at_optional().resolve();
    settled(&r);
    hand(&r, 0, &[draw]);
    assert_eq!(zone(&r, hulk), Zone::Graveyard);
    r.activate(scrap, 0)
        .pay_with(&[fuel])
        .stop_at_optional()
        .resolve();
    settled(&r);
    assert_eq!(zone(&r, scrap), Zone::Battlefield);
    assert_eq!(zone(&r, fuel), Zone::Exile);
    let before = r.state().players[0].mana_pool.total();
    r.act(activation(stone, 0)).unwrap();
    settled(&r);
    assert_eq!(r.state().players[0].mana_pool.total(), before + 1);
    r.activate(healer, 0).stop_at_optional().resolve();
    settled(&r);
    assert_eq!(r.life(P0), 21);
    priority(&mut r, P1);
    r.activate(rod, 0)
        .target_player(P0)
        .stop_at_optional()
        .resolve();
    settled(&r);
    assert_eq!(r.life(P0), 20);
}

// CR 111.3: check the creating instruction before the token catalog can supply abilities.
fn only_spell(parsed: &ParsedAbilities) -> &AbilityDefinition {
    assert!(
        parsed.triggers.is_empty() && parsed.statics.is_empty() && parsed.replacements.is_empty()
    );
    let [spell] = parsed.abilities.as_slice() else {
        panic!("expected a single spell")
    };
    assert_eq!(spell.kind, AbilityKind::Spell);
    assert!(spell.else_ability.is_none() && spell.condition.is_none() && !spell.optional);
    spell
}

fn single_token<'a>(
    ability: &'a AbilityDefinition,
    expected_name: &str,
    expected_types: &[&str],
    attachment: Option<TargetFilter>,
) -> &'a [StaticDefinition] {
    assert!(ability.sub_ability.is_none() && ability.else_ability.is_none());
    assert!(ability.condition.is_none() && !ability.optional);
    let Effect::Token {
        name,
        types,
        count: QuantityExpr::Fixed { value: 1 },
        owner: TargetFilter::Controller,
        attach_to,
        colors,
        keywords,
        static_abilities,
        additional_members,
        tapped: false,
        enters_attacking: false,
        enters_blocking: None,
        enter_with_counters,
        supertypes,
        ..
    } = ability.effect.as_ref()
    else {
        panic!(
            "expected one {expected_name} for the controller, got {:?}",
            ability.effect
        )
    };
    assert_eq!(name, expected_name);
    assert_eq!(types.as_slice(), expected_types);
    assert_eq!(attach_to, &attachment);
    assert!(colors.is_empty() && keywords.is_empty() && supertypes.is_empty());
    assert!(additional_members.is_empty() && enter_with_counters.is_empty());
    static_abilities
}

#[test]
fn not_dead_after_all_parses_one_wicked_role_attached_to_the_returned_creature() {
    let parsed = parse_oracle_text(
        r#"Until end of turn, target creature you control gains "When this creature dies, return it to the battlefield tapped under its owner's control, then create a Wicked Role token attached to it." (Enchanted creature gets +1/+1. When this token is put into a graveyard, each opponent loses 1 life.)"#,
        "Not Dead After All",
        &[],
        &["Instant".into()],
        &[],
    );
    let spell = only_spell(&parsed);
    assert!(spell.sub_ability.is_none());
    let Effect::GenericEffect {
        static_abilities, ..
    } = spell.effect.as_ref()
    else {
        panic!("expected a grant")
    };
    let [grant] = static_abilities.as_slice() else {
        panic!("expected one grant")
    };
    assert_eq!(grant.affected, Some(TargetFilter::ParentTarget));
    let [ContinuousModification::GrantTrigger { trigger }] = grant.modifications.as_slice() else {
        panic!("expected a single dies trigger")
    };
    assert_eq!(trigger.mode, TriggerMode::ChangesZone);
    assert_eq!(trigger.valid_card, Some(TargetFilter::SelfRef));
    assert_eq!(trigger.origin, Some(Zone::Battlefield));
    assert_eq!(trigger.destination, Some(Zone::Graveyard));
    let returned = trigger.execute.as_deref().expect("return on death");
    assert!(returned.else_ability.is_none());
    assert!(matches!(
        returned.effect.as_ref(),
        Effect::ChangeZone {
            origin: Some(Zone::Graveyard),
            destination: Zone::Battlefield,
            target: TargetFilter::SelfRef,
            enter_tapped: EtbTapState::Tapped,
            ..
        }
    ));
    let role = returned
        .sub_ability
        .as_deref()
        .expect("create the attached Role");
    assert!(single_token(
        role,
        "Wicked Role",
        &["Enchantment", "Aura", "Role"],
        Some(TargetFilter::ParentTarget)
    )
    .is_empty());
}

#[test]
fn peel_out_parses_prevention_then_one_banana_with_its_mana_ability() {
    let parsed = parse_oracle_text(
        r#"Prevent all combat damage that would be dealt this turn. Create a colorless artifact token named Banana with "{T}, Sacrifice this token: Add {R} or {G}. You gain 2 life.""#,
        "Peel Out",
        &[],
        &["Instant".into()],
        &[],
    );
    let spell = only_spell(&parsed);
    assert!(matches!(
        spell.effect.as_ref(),
        Effect::PreventDamage {
            amount: PreventionAmount::All,
            scope: PreventionScope::CombatDamage,
            ..
        }
    ));
    let banana = spell.sub_ability.as_deref().expect("create Banana");
    let [grant] = single_token(banana, "Banana", &["Artifact"], None) else {
        panic!("expected one Banana ability")
    };
    assert_eq!(grant.affected, Some(TargetFilter::SelfRef));
    assert!(grant.condition.is_none());
    let [ContinuousModification::GrantAbility { definition }] = grant.modifications.as_slice()
    else {
        panic!("expected an activated ability")
    };
    assert_eq!(definition.kind, AbilityKind::Activated);
    assert!(
        definition.condition.is_none() && definition.else_ability.is_none() && !definition.optional
    );
    assert_eq!(
        definition.cost,
        Some(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Tap,
                AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1))
            ]
        })
    );
    assert_eq!(
        definition.effect.as_ref(),
        &Effect::Mana {
            produced: ManaProduction::AnyOneColor {
                count: QuantityExpr::Fixed { value: 1 },
                color_options: vec![ManaColor::Red, ManaColor::Green],
                contribution: ManaContribution::Base
            },
            restrictions: vec![],
            grants: vec![],
            expiry: None,
            target: None,
        }
    );
    let gain = definition
        .sub_ability
        .as_deref()
        .expect("gain life after mana");
    assert_eq!(
        gain.effect.as_ref(),
        &Effect::GainLife {
            amount: QuantityExpr::Fixed { value: 2 },
            player: TargetFilter::Controller
        }
    );
    assert!(
        gain.sub_ability.is_none()
            && gain.else_ability.is_none()
            && gain.condition.is_none()
            && !gain.optional
    );
}

#[test]
fn spyglass_siren_parses_only_one_map_on_entry() {
    let parsed = parse_oracle_text(
        r#"Flying
When this creature enters, create a Map token. (It's an artifact with "{1}, {T}, Sacrifice this token: Target creature you control explores. Activate only as a sorcery.")"#,
        "Spyglass Siren",
        &["Explore".into(), "Flying".into()],
        &["Creature".into()],
        &["Siren".into(), "Pirate".into()],
    );
    assert!(
        parsed.abilities.is_empty() && parsed.statics.is_empty() && parsed.replacements.is_empty()
    );
    let [trigger] = parsed.triggers.as_slice() else {
        panic!("expected just the entry trigger")
    };
    assert_eq!(trigger.mode, TriggerMode::ChangesZone);
    assert_eq!(trigger.valid_card, Some(TargetFilter::SelfRef));
    assert_eq!(trigger.origin, None);
    assert_eq!(trigger.destination, Some(Zone::Battlefield));
    assert!(!trigger.optional && trigger.condition.is_none());
    let map = trigger.execute.as_deref().expect("create Map");
    assert!(single_token(map, "Map", &["Artifact", "Map"], None).is_empty());
}

// CR 111.10q: the Role's controller, not its host's controller, determines its opponents.
#[test]
fn not_dead_after_all_returns_to_owner_but_the_borrower_controls_the_role() {
    let mut s = three();
    let bear = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    let other = card(&mut s, P0, "Memnite", Zone::Battlefield);
    card(&mut s, P2, "Craw Wurm", Zone::Battlefield);
    let steal = card(&mut s, P0, "Act of Treason", Zone::Hand);
    let protect = card(&mut s, P0, "Not Dead After All", Zone::Hand);
    let kill = card(&mut s, P0, "Murder", Zone::Hand);
    let destroy = card(&mut s, P0, "Disenchant", Zone::Hand);
    let mut r = s.build();
    r.cast(steal).target_object(bear).resolve();
    settled(&r);
    assert_eq!(r.state().objects[&bear].controller, P0);
    start(&mut r, protect);
    targets(
        &r,
        &[TargetRef::Object(bear), TargetRef::Object(other)],
        false,
    );
    choose(&mut r, TargetRef::Object(bear));
    finish(&mut r);
    r.cast(kill).target_object(bear).resolve();
    settled(&r);
    let host = &r.state().objects[&bear];
    assert_eq!(
        (host.zone, host.controller, host.tapped),
        (Zone::Battlefield, P1, true)
    );
    let role = one_token(&r);
    assert_eq!(
        r.state().objects[&role].attached_to,
        Some(AttachTarget::Object(bear))
    );
    assert_eq!(stats(&r, bear), (3, 3));
    assert_eq!(stats(&r, other), (1, 1));
    r.cast(destroy).target_object(role).resolve();
    settled(&r);
    assert!(tokens(&r).is_empty());
    assert_eq!(stats(&r, bear), (2, 2));
    assert_eq!((r.life(P0), r.life(P1), r.life(P2)), (20, 19, 19));
}

// CR 514.2: the granted ability ends in cleanup.
#[test]
fn not_dead_after_all_does_not_return_a_creature_next_turn() {
    let mut s = table();
    let bear = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let protect = card(&mut s, P0, "Not Dead After All", Zone::Hand);
    let shock = card(&mut s, P1, "Shock", Zone::Hand);
    let land = card(&mut s, P1, "Mountain", Zone::Battlefield);
    card(&mut s, P1, "Island", Zone::Library);
    let mut r = s.build();
    r.cast(protect).target_object(bear).resolve();
    settled(&r);
    next_main(&mut r);
    tap(&mut r, land);
    r.cast(shock).target_object(bear).resolve();
    settled(&r);
    assert_eq!(zone(&r, bear), Zone::Graveyard);
    assert!(tokens(&r).is_empty());
}

// CR 120.2a + CR 120.2b: prevent combat damage in both directions, but let Shock through.
#[test]
fn peel_out_prevents_only_this_turns_combat_and_banana_makes_either_color() {
    for color in [ManaType::Red, ManaType::Green] {
        let mut s = table();
        let peel = card(&mut s, P0, "Peel Out", Zone::Hand);
        let shock = card(&mut s, P0, "Shock", Zone::Hand);
        let a = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let b = card(&mut s, P0, "Craw Wurm", Zone::Battlefield);
        let blocker = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
        card(&mut s, P1, "Forest", Zone::Library);
        let mut r = s.build();
        start(&mut r, peel);
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(r.state().stack.len(), 1);
        assert_eq!(r.state().stack[0].source_id, peel);
        finish(&mut r);
        let banana = one_token(&r);
        let token = &r.state().objects[&banana];
        assert_eq!(token.name, "Banana");
        assert!(token.card_types.core_types.contains(&CoreType::Artifact));
        assert!(token.color.is_empty());
        let before = r.state().players[0].mana_pool.count_color(color);
        let mut events = r.act(activation(banana, 0)).unwrap().events;
        let WaitingFor::ChooseManaColor {
            player: P0,
            choice: ManaChoicePrompt::SingleColor { options },
            ..
        } = &r.state().waiting_for
        else {
            panic!("Banana mana choice")
        };
        exact(options, &[ManaType::Red, ManaType::Green]);
        events.extend(
            r.act(GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(color),
                count: 1,
            })
            .unwrap()
            .events,
        );
        tapped_and_sacrificed(&events, banana);
        settled(&r);
        assert!(tokens(&r).is_empty());
        assert_eq!(r.life(P0), 22);
        assert_eq!(
            r.state().players[0].mana_pool.count_color(color),
            before + 1
        );
        r.cast(shock).target_player(P1).resolve();
        settled(&r);
        assert_eq!(r.life(P1), 18);
        r.advance_to_combat();
        r.declare_attackers(&[(a, AttackTarget::Player(P1)), (b, AttackTarget::Player(P1))])
            .unwrap();
        round(&mut r);
        r.declare_blockers(&[(blocker, a)]).unwrap();
        r.combat_damage();
        settled(&r);
        assert_eq!(r.state().phase, Phase::EndCombat);
        assert_eq!(r.life(P1), 18);
        for id in [a, b, blocker] {
            assert_eq!(zone(&r, id), Zone::Battlefield);
            assert_eq!(r.state().objects[&id].damage_marked(Reader::Outside), 0);
        }
        r.advance_to_end_step();
        round(&mut r);
        r.advance_to_combat();
        r.declare_attackers(&[(blocker, AttackTarget::Player(P0))])
            .unwrap();
        round(&mut r);
        // Both potential blockers tapped to attack last turn. The engine
        // submits the only legal declaration and gives P1 priority.
        assert_eq!(r.state().phase, Phase::DeclareBlockers);
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ));
        r.combat_damage();
        settled(&r);
        assert_eq!(r.life(P0), 20);
    }
}

// CR 603.4 + CR 702.185a: either a nonland departure or a warped spell enables Void.
// CR 707.12: casting the copy is a separate decision after choosing the target.
#[test]
fn roving_actuator_offers_only_the_selected_card_for_free() {
    for (warp, pick, cast) in [
        (false, true, true),
        (true, true, true),
        (false, true, false),
        (false, false, false),
    ] {
        let mut s = table();
        let actuator = card(&mut s, P0, "Roving Actuator", Zone::Hand);
        let cheap = card(&mut s, P0, "Lava Spike", Zone::Graveyard);
        let two = card(&mut s, P0, "Revitalize", Zone::Graveyard);
        let costly = card(&mut s, P0, "Murder", Zone::Graveyard);
        let creature = card(&mut s, P0, "Memnite", Zone::Graveyard);
        let foreign = card(&mut s, P1, "Shock", Zone::Graveyard);
        let draw = card(&mut s, P0, "Island", Zone::Library);
        let bear = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
        let swords = card(&mut s, P1, "Swords to Plowshares", Zone::Hand);
        let devotee = card(&mut s, P0, "Voidcalled Devotee", Zone::Hand);
        let mut r = s.build();
        if warp {
            r.cast(devotee)
                .alternative_cast(AlternativeCastDecision::Alternative)
                .resolve();
            settled(&r);
            assert_eq!(zone(&r, devotee), Zone::Battlefield);
        } else {
            priority(&mut r, P1);
            r.cast(swords).target_object(bear).resolve();
            settled(&r);
            assert_eq!(zone(&r, bear), Zone::Exile);
            priority(&mut r, P0);
        }
        r.cast(actuator).commit();
        round(&mut r);
        targets(
            &r,
            &[TargetRef::Object(cheap), TargetRef::Object(two)],
            true,
        );
        r.act(GameAction::ChooseTarget {
            target: pick.then_some(TargetRef::Object(two)),
        })
        .unwrap();
        r.advance_until_stack_empty();
        let before = r.state().players[0].mana_pool.total();
        if pick {
            assert_eq!(zone(&r, two), Zone::Exile);
            let WaitingFor::ChooseFromZoneChoice {
                player: P0,
                cards,
                count: 1,
                up_to: true,
                ..
            } = &r.state().waiting_for
            else {
                panic!("free cast offer: {:?}", r.state().waiting_for)
            };
            exact(cards, &[two]);
            select(
                &mut r,
                if cast {
                    std::slice::from_ref(&two)
                } else {
                    &[]
                },
            );
            if cast {
                assert_eq!(r.state().stack.len(), 1);
                let copy = &r.state().objects[&r.state().stack[0].source_id];
                assert!(copy.is_copy);
                assert_eq!(copy.name, "Revitalize");
            }
        }
        finish(&mut r);
        assert_eq!(r.state().players[0].mana_pool.total(), before);
        assert_eq!(r.life(P0), if cast { 23 } else { 20 });
        assert_eq!(
            zone(&r, draw),
            if cast { Zone::Hand } else { Zone::Library }
        );
        assert_eq!(
            zone(&r, two),
            if pick { Zone::Exile } else { Zone::Graveyard }
        );
        for id in [cheap, costly, creature, foreign] {
            assert_eq!(zone(&r, id), Zone::Graveyard);
        }
    }
}

#[test]
fn roving_actuator_ignores_land_departure_and_normal_cast() {
    let mut s = table();
    let actuator = card(&mut s, P0, "Roving Actuator", Zone::Hand);
    let spell = card(&mut s, P0, "Revitalize", Zone::Graveyard);
    let rain = card(&mut s, P0, "Stone Rain", Zone::Hand);
    let land = card(&mut s, P1, "Forest", Zone::Battlefield);
    let devotee = card(&mut s, P0, "Voidcalled Devotee", Zone::Hand);
    let mut r = s.build();
    r.cast(rain).target_object(land).resolve();
    settled(&r);
    assert_eq!(zone(&r, land), Zone::Graveyard);
    r.cast(devotee)
        .alternative_cast(AlternativeCastDecision::Normal)
        .resolve();
    settled(&r);
    assert_eq!(zone(&r, devotee), Zone::Battlefield);
    r.cast(actuator).commit();
    round(&mut r);
    settled(&r);
    assert_eq!(zone(&r, actuator), Zone::Battlefield);
    assert_eq!(zone(&r, spell), Zone::Graveyard);
}

// CR 111.10s + CR 701.44a: only the paid, sorcery-speed Map activation explores.
#[test]
fn spyglass_siren_creates_one_map_and_waits_for_activation() {
    for keep in [false, true] {
        let mut s = table();
        let siren = card(&mut s, P0, "Spyglass Siren", Zone::Hand);
        let bear = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        card(&mut s, P1, "Craw Wurm", Zone::Battlefield);
        let top = card(&mut s, P0, "Shock", Zone::Library);
        let payment = card(&mut s, P0, "Island", Zone::Hand);
        let next = card(&mut s, P0, "Forest", Zone::Library);
        let land = card(&mut s, P0, "Plains", Zone::Battlefield);
        let mut r = s.build();
        r.cast(siren).resolve();
        settled(&r);
        let map = one_token(&r);
        let o = &r.state().objects[&map];
        assert!(o.card_types.core_types.contains(&CoreType::Artifact));
        assert!(o.card_types.subtypes.iter().any(|t| t == "Map"));
        assert!(o.color.is_empty());
        assert_eq!(stats(&r, siren), (1, 1));
        hand(&r, 0, &[payment]);
        assert_eq!(r.state().players[0].library.front(), Some(&top));
        r.advance_to_phase(Phase::BeginCombat);
        tap(&mut r, land);
        r.act(activation(map, 0)).expect_err("not sorcery timing");
        assert_eq!(zone(&r, map), Zone::Battlefield);
        r.advance_to_combat();
        r.declare_attackers(&[]).unwrap();
        r.advance_to_phase(Phase::PostCombatMain);
        assert_eq!(r.state().players[0].mana_pool.total(), 0);
        let legal = [TargetRef::Object(siren), TargetRef::Object(bear)];
        r.act(activation(map, 0)).unwrap();
        targets(&r, &legal, false);
        choose(&mut r, TargetRef::Object(bear));
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ManaPayment { player: P0, .. }
        ));
        r.act(GameAction::PassPriority).expect_err("cannot pay one");
        r.act(GameAction::CancelCast)
            .expect("cancel unpaid activation");
        assert_eq!(stats(&r, bear), (2, 2));
        assert_eq!(r.state().players[0].library.front(), Some(&top));
        assert_eq!(zone(&r, map), Zone::Battlefield);
        assert!(!r.state().objects[&map].tapped);
        assert_eq!(zone(&r, next), Zone::Library);
        settled(&r);
        r.act(GameAction::PlayLand {
            object_id: payment,
            card_id: r.state().objects[&payment].card_id,
        })
        .unwrap();
        tap(&mut r, payment);
        let mut events = r.act(activation(map, 0)).unwrap().events;
        targets(&r, &legal, false);
        events.extend(
            r.act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bear)),
            })
            .unwrap()
            .events,
        );
        tapped_and_sacrificed(&events, map);
        assert_eq!(r.state().players[0].mana_pool.total(), 0);
        assert!(tokens(&r).is_empty());
        assert_eq!(stats(&r, bear), (2, 2));
        r.advance_until_stack_empty();
        let WaitingFor::DigChoice {
            player: P0,
            cards,
            keep_count: 1,
            up_to: true,
            ..
        } = &r.state().waiting_for
        else {
            panic!("explore the top nonland: {:?}", r.state().waiting_for)
        };
        exact(cards, &[top]);
        select(
            &mut r,
            if keep {
                std::slice::from_ref(&top)
            } else {
                &[]
            },
        );
        finish(&mut r);
        assert_eq!(
            zone(&r, top),
            if keep { Zone::Library } else { Zone::Graveyard }
        );
        assert_eq!(stats(&r, bear), (3, 3));
        assert_eq!(stats(&r, siren), (1, 1));
        assert_eq!(
            r.state().players[0].library.front(),
            Some(if keep { &top } else { &next })
        );
        hand(&r, 0, &[]);
    }
}
