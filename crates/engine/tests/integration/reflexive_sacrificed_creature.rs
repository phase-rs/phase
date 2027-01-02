//! CR 603.12 + CR 608.2i: A sacrifice reflexive reads its own event.

use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{EffectKind, ResolvedAbility, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const MINSC: &str = "Minsc & Boo, Timeless Heroes";

fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed fixture"),
    )
}

fn scenario() -> GameScenario {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    for _ in 0..10 {
        card(&mut s, P0, "Forest", Zone::Library);
    }
    s
}

fn fund(s: &mut GameScenario, colors: &[ManaType]) {
    s.with_mana_pool(
        P0,
        colors
            .iter()
            .map(|&c| ManaUnit::new(c, ObjectId(0), false, vec![]))
            .collect(),
    );
}

fn priority(r: &GameRunner, depth: usize) {
    assert_eq!(r.state().stack.len(), depth);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { player } if depth > 0 || player == P0),
        "{:?}",
        r.state().waiting_for
    );
}

fn top(r: &GameRunner) -> &ResolvedAbility {
    r.state().stack.back().unwrap().ability().unwrap()
}

fn pass(r: &mut GameRunner) {
    r.act(GameAction::PassPriority).unwrap();
    r.act(GameAction::PassPriority).unwrap();
}

fn reload(r: &mut GameRunner) {
    let save = serde_json::to_vec(r.state()).unwrap();
    *r = GameRunner::from_state(serde_json::from_slice(&save).unwrap());
}

fn minus_two(r: &mut GameRunner, walker: ObjectId) {
    r.act(GameAction::ActivateAbility {
        source_id: walker,
        ability_index: 1,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    priority(r, 1);
    assert!(top(r).targets.is_empty());
    pass(r);
}

fn select(r: &mut GameRunner, chooser: PlayerId, victim: ObjectId, other: ObjectId) {
    assert!(
        matches!(&r.state().waiting_for,
        WaitingFor::EffectZoneChoice { player, count: 1, effect_kind: EffectKind::Sacrifice, cards, .. }
        if *player == chooser && cards.len() == 2 && cards.contains(&victim) && cards.contains(&other)),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::SelectCards {
        cards: vec![victim],
    })
    .unwrap();
    assert!(r.state().battlefield.contains(&other));
}

fn target(r: &mut GameRunner, chooser: PlayerId, recipient: TargetRef) {
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        selection,
        ..
    } = &r.state().waiting_for
    else {
        panic!("expected reflexive target, got {:?}", r.state().waiting_for);
    };
    assert_eq!(*player, chooser);
    let slot = &target_slots[selection.current_slot];
    assert!(!slot.optional && slot.legal_targets.contains(&recipient));
    r.act(GameAction::ChooseTarget {
        target: Some(recipient),
    })
    .unwrap();
}

fn binding(r: &GameRunner, victim: ObjectId, incarnation: u64) {
    let body = top(r);
    assert!(body.cost_paid_object.is_none());
    let snapshot = body.sacrificed_object.as_ref().expect("sacrifice history");
    assert_eq!(
        (snapshot.object_id, snapshot.incarnation),
        (victim, incarnation)
    );
    if let Some(child) = body.sub_ability.as_deref() {
        assert_eq!(child.sacrificed_object.as_ref(), Some(snapshot));
    }
}

fn create_boo(mut s: GameScenario) -> (GameRunner, ObjectId, ObjectId) {
    let walker = card(&mut s, P0, MINSC, Zone::Hand);
    let growth = card(&mut s, P0, "Giant Growth", Zone::Hand);
    fund(
        &mut s,
        &[
            ManaType::Red,
            ManaType::Green,
            ManaType::Green,
            ManaType::Green,
            ManaType::Green,
        ],
    );
    let mut r = s.build();
    r.cast(walker).accept_optional().resolve();
    priority(&r, 0);
    let boo = *r
        .state()
        .battlefield
        .iter()
        .find(|id| {
            let obj = &r.state().objects[*id];
            obj.is_token && obj.name == "Boo"
        })
        .expect("Minsc created Boo");
    r.cast(growth).target_object(boo).resolve();
    priority(&r, 0);
    assert_eq!(r.state().objects[&boo].power(Reader::Outside), Some(4));
    (r, walker, boo)
}

// CR 704.5d + CR 107.3i: Boo is gone before either use of X.
#[test]
fn auto_and_selected_boo_draw_four_but_an_equal_power_beast_does_not() {
    for (choice, sacrifice_boo) in [(false, true), (true, true), (true, false)] {
        let mut s = scenario();
        let baloth = choice.then(|| card(&mut s, P0, "Rumbling Baloth", Zone::Battlefield));
        let (mut r, walker, boo) = create_boo(s);
        let victim = if sacrifice_boo { boo } else { baloth.unwrap() };
        let pin = r.state().objects[&victim].incarnation;
        let hand = r.state().players[0].hand.len();
        minus_two(&mut r, walker);
        if let Some(beast) = baloth {
            select(&mut r, P0, victim, if sacrifice_boo { beast } else { boo });
        }
        assert!(!r.state().battlefield.contains(&victim));
        target(&mut r, P0, TargetRef::Player(P1));
        priority(&r, 1);
        if sacrifice_boo {
            assert!(!r.state().objects.contains_key(&boo));
        } else {
            assert_eq!(r.state().objects[&victim].zone, Zone::Graveyard);
        }
        binding(&r, victim, pin);
        assert_eq!(r.life(P1), 20);
        pass(&mut r);
        priority(&r, 0);
        assert_eq!(r.life(P1), 16);
        assert_eq!(
            r.state().players[0].hand.len(),
            hand + if sacrifice_boo { 4 } else { 0 }
        );
    }
}

fn changeling_scenario(s: GameScenario) -> GameRunner {
    let mut r = s.build();
    r.state_mut().all_creature_types = shared_card_db()
        .unwrap()
        .creature_type_vocabulary()
        .to_vec();
    r
}

// CR 616.1: The first and only member pauses before it leaves.
#[test]
fn replacement_and_targeting_saves_keep_the_original_battlefield_identity() {
    for choice in [false, true] {
        let mut s = scenario();
        let walker = card(&mut s, P0, MINSC, Zone::Battlefield);
        let victim = card(&mut s, P0, "Chameleon Colossus", Zone::Battlefield);
        let other = choice.then(|| card(&mut s, P0, "Grizzly Bears", Zone::Battlefield));
        card(&mut s, P1, "Rest in Peace", Zone::Battlefield);
        card(&mut s, P1, "Leyline of the Void", Zone::Battlefield);
        let mut r = changeling_scenario(s);
        let pin = r.state().objects[&victim].incarnation;
        minus_two(&mut r, walker);
        if let Some(other) = other {
            select(&mut r, P0, victim, other);
        }
        assert!(
            matches!(&r.state().waiting_for, WaitingFor::ReplacementChoice { player: P0, candidates, .. } if candidates.len() == 2)
        );
        assert_eq!(r.state().objects[&victim].zone, Zone::Battlefield);
        reload(&mut r);
        r.act(GameAction::ChooseReplacement { index: 1 }).unwrap();
        assert_eq!(r.state().objects[&victim].zone, Zone::Exile);
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player: P0, .. }
        ));
        reload(&mut r);
        target(&mut r, P0, TargetRef::Player(P1));
        priority(&r, 1);
        reload(&mut r);
        binding(&r, victim, pin);
        pass(&mut r);
        priority(&r, 0);
        assert_eq!(r.life(P1), 16);
        assert_eq!(r.state().players[0].hand.len(), 4);
    }
}

// CR 400.7 + CR 608.2i: Neither the exiled card nor the 0/8 recipient supplies X.
#[test]
fn temporary_hamster_survives_a_second_move_and_damages_a_wall() {
    let mut s = scenario();
    let walker = card(&mut s, P0, MINSC, Zone::Battlefield);
    let victim = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let giver = card(&mut s, P0, "Amoeboid Changeling", Zone::Battlefield);
    let wall = card(&mut s, P1, "Wall of Stone", Zone::Battlefield);
    let crypt = card(&mut s, P0, "Tormod's Crypt", Zone::Battlefield);
    let growth = card(&mut s, P0, "Giant Growth", Zone::Hand);
    fund(&mut s, &[ManaType::Green]);
    let mut r = changeling_scenario(s);
    r.activate(giver, 0).target_object(victim).resolve();
    r.cast(growth).target_object(victim).resolve();
    priority(&r, 0);
    let hamsters = |r: &GameRunner| {
        r.state().objects[&victim]
            .card_types
            .subtypes
            .iter()
            .any(|t| t == "Hamster")
    };
    assert!(hamsters(&r));
    assert_eq!(r.state().objects[&victim].power(Reader::Outside), Some(5));
    let pin = r.state().objects[&victim].incarnation;
    minus_two(&mut r, walker);
    select(&mut r, P0, victim, giver);
    assert_eq!(r.state().objects[&victim].zone, Zone::Graveyard);
    assert!(!hamsters(&r));
    target(&mut r, P0, TargetRef::Object(wall));
    priority(&r, 1);
    r.act(GameAction::ActivateAbility {
        source_id: crypt,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::TargetSelection { player: P0, .. }
    ));
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Player(P0)),
    })
    .unwrap();
    priority(&r, 2);
    pass(&mut r);
    priority(&r, 1);
    assert_eq!(r.state().objects[&victim].zone, Zone::Exile);
    binding(&r, victim, pin);
    pass(&mut r);
    priority(&r, 0);
    assert_eq!(r.state().objects[&wall].damage_marked(Reader::Outside), 5);
    assert_eq!(r.state().players[0].hand.len(), 5);
}

// CR 603.3b: Order the Artist above the reflexive, then choose different targets.
#[test]
fn blood_artist_resolves_first_after_saving_the_trigger_order_prompt() {
    let mut s = scenario();
    let artist = card(&mut s, P0, "Blood Artist", Zone::Battlefield);
    let (mut r, walker, boo) = create_boo(s);
    let pin = r.state().objects[&boo].incarnation;
    minus_two(&mut r, walker);
    select(&mut r, P0, boo, artist);
    let WaitingFor::OrderTriggers {
        player: P0,
        triggers,
    } = &r.state().waiting_for
    else {
        panic!("expected trigger ordering, got {:?}", r.state().waiting_for);
    };
    assert_eq!(triggers.len(), 2);
    let order = [walker, artist].map(|id| triggers.iter().position(|t| t.source_id == id).unwrap());
    reload(&mut r);
    r.act(GameAction::OrderTriggers {
        order: order.to_vec(),
    })
    .unwrap();
    target(&mut r, P0, TargetRef::Player(P0));
    target(&mut r, P0, TargetRef::Player(P1));
    priority(&r, 2);
    assert_eq!(top(&r).source_id, artist);
    assert!(top(&r).sacrificed_object.is_none());
    pass(&mut r);
    priority(&r, 1);
    assert_eq!((r.life(P0), r.life(P1)), (21, 19));
    binding(&r, boo, pin);
    pass(&mut r);
    priority(&r, 0);
    assert_eq!((r.life(P0), r.life(P1)), (17, 19));
    assert_eq!(r.state().players[0].hand.len(), 4);
}

// CR 615.6: Prevention doesn't invalidate the target or change X.
#[test]
fn cho_manno_prevents_all_damage_and_the_hamster_still_draws_four() {
    let mut s = scenario();
    let recipient = card(&mut s, P1, "Cho-Manno, Revolutionary", Zone::Battlefield);
    let (mut r, walker, boo) = create_boo(s);
    minus_two(&mut r, walker);
    target(&mut r, P0, TargetRef::Object(recipient));
    priority(&r, 1);
    assert!(!r.state().objects.contains_key(&boo));
    pass(&mut r);
    priority(&r, 0);
    assert_eq!(r.state().objects[&recipient].zone, Zone::Battlefield);
    assert_eq!(
        r.state().objects[&recipient].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(r.state().players[0].hand.len(), 4);
}

// CR 603.3d: The last loyalty counter and the only creature are gone.
#[test]
fn no_target_at_stacking_leaves_the_sacrifice_paid_without_drawing() {
    let mut s = scenario();
    for player in [P0, P1] {
        card(&mut s, player, "Ivory Mask", Zone::Battlefield);
    }
    let walker = card(&mut s, P0, MINSC, Zone::Battlefield);
    let victim = card(&mut s, P0, "Chameleon Colossus", Zone::Battlefield);
    let dart = card(&mut s, P0, "Lava Dart", Zone::Hand);
    fund(&mut s, &[ManaType::Red]);
    let mut r = changeling_scenario(s);
    r.cast(dart).target_object(walker).resolve();
    priority(&r, 0);
    minus_two(&mut r, walker);
    priority(&r, 0);
    for id in [walker, victim] {
        assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
    }
    assert!(r.state().players[0].hand.is_empty());
    assert_eq!((r.life(P0), r.life(P1)), (20, 20));
}

// CR 608.2b: A sole target that leaves in response stops the entire body.
#[test]
fn bouncing_the_chosen_creature_stops_damage_and_draw() {
    let mut s = scenario();
    let walker = card(&mut s, P0, MINSC, Zone::Battlefield);
    let victim = card(&mut s, P0, "Chameleon Colossus", Zone::Battlefield);
    let recipient = card(&mut s, P1, "Wall of Stone", Zone::Battlefield);
    let bounce = card(&mut s, P0, "Unsummon", Zone::Hand);
    fund(&mut s, &[ManaType::Blue]);
    let mut r = changeling_scenario(s);
    minus_two(&mut r, walker);
    target(&mut r, P0, TargetRef::Object(recipient));
    priority(&r, 1);
    r.cast(bounce).target_object(recipient).commit();
    priority(&r, 2);
    pass(&mut r);
    priority(&r, 1);
    assert_eq!(r.state().objects[&recipient].zone, Zone::Hand);
    assert_eq!(r.state().objects[&victim].zone, Zone::Graveyard);
    pass(&mut r);
    priority(&r, 0);
    assert!(r.state().players[0].hand.is_empty());
    assert_eq!(r.state().objects[&victim].zone, Zone::Graveyard);
    assert_eq!((r.life(P0), r.life(P1)), (20, 20));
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

fn attack(r: &mut GameRunner, attackers: &[ObjectId]) {
    r.advance_to_combat();
    let attacks: Vec<_> = attackers
        .iter()
        .map(|&id| (id, AttackTarget::Player(P1)))
        .collect();
    r.declare_attackers(&attacks).unwrap();
    priority(r, 1);
    assert!(top(r).targets.is_empty());
    pass(r);
}

// CR 603.12 + CR 508.2: Choose a target only after accepting and sacrificing.
#[test]
fn flinger_doubles_only_a_giant_and_can_decline() {
    for (name, damage) in [
        ("Frost Giant", 8),
        ("Rumbling Baloth", 4),
        ("Frost Giant", 0),
    ] {
        let mut s = scenario();
        let flinger = card(&mut s, P0, "Surtland Flinger", Zone::Battlefield);
        let victim = card(&mut s, P0, name, Zone::Battlefield);
        let mut r = s.build();
        let pin = r.state().objects[&victim].incarnation;
        assert_eq!(r.state().objects[&victim].power(Reader::Outside), Some(4));
        attack(&mut r, &[flinger]);
        assert_eq!(r.state().objects[&victim].zone, Zone::Battlefield);
        decide(&mut r, damage != 0);
        if damage == 0 {
            assert_eq!(r.state().objects[&victim].zone, Zone::Battlefield);
        } else {
            assert_eq!(r.state().objects[&victim].zone, Zone::Graveyard);
            target(&mut r, P0, TargetRef::Player(P1));
            priority(&r, 1);
            binding(&r, victim, pin);
            assert_eq!(r.life(P1), 20);
            pass(&mut r);
        }
        priority(&r, 0);
        assert_eq!(r.state().phase, Phase::DeclareAttackers);
        assert_eq!(r.life(P1), 20 - damage);
    }
}

#[test]
fn pack_tactics_at_six_power_can_sacrifice_the_other_attacker() {
    let mut s = scenario();
    let hunter = card(&mut s, P0, "Tiger-Tribe Hunter", Zone::Battlefield);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let wall = card(&mut s, P1, "Wall of Stone", Zone::Battlefield);
    let mut r = s.build();
    attack(&mut r, &[hunter, bears]);
    decide(&mut r, true);
    assert_eq!(r.state().objects[&bears].zone, Zone::Graveyard);
    target(&mut r, P0, TargetRef::Object(wall));
    priority(&r, 1);
    pass(&mut r);
    priority(&r, 0);
    assert_eq!(r.state().phase, Phase::DeclareAttackers);
    assert_eq!(r.state().objects[&wall].damage_marked(Reader::Outside), 2);
}

#[test]
fn tip_the_scales_uses_boosted_toughness_on_a_separate_targetless_trigger() {
    let mut s = scenario();
    let spell = card(&mut s, P0, "Tip the Scales", Zone::Hand);
    let growth = card(&mut s, P0, "Giant Growth", Zone::Hand);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let wall = card(&mut s, P1, "Wall of Stone", Zone::Battlefield);
    fund(
        &mut s,
        &[
            ManaType::Green,
            ManaType::Black,
            ManaType::Green,
            ManaType::Green,
        ],
    );
    let mut r = s.build();
    r.cast(growth).target_object(bears).resolve();
    let pin = r.state().objects[&bears].incarnation;
    assert_eq!(
        r.state().objects[&bears].toughness(Reader::Outside),
        Some(5)
    );
    r.cast(spell).commit();
    priority(&r, 1);
    pass(&mut r);
    priority(&r, 1);
    assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
    assert_eq!(r.state().objects[&bears].zone, Zone::Graveyard);
    assert!(top(&r).targets.is_empty());
    binding(&r, bears, pin);
    assert_eq!(r.state().objects[&wall].toughness(Reader::Outside), Some(8));
    pass(&mut r);
    priority(&r, 0);
    assert_eq!(r.state().objects[&wall].toughness(Reader::Outside), Some(3));
    assert_eq!(r.state().objects[&wall].power(Reader::Outside), Some(-5));
}

#[test]
fn tip_the_scales_reads_the_resolution_sacrifice_over_casualty() {
    let mut s = scenario();
    let spell = card(&mut s, P0, "Tip the Scales", Zone::Hand);
    let anhelo = card(&mut s, P0, "Anhelo, the Painter", Zone::Battlefield);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let stifle = card(&mut s, P1, "Stifle", Zone::Hand);
    let wall = card(&mut s, P1, "Wall of Stone", Zone::Battlefield);
    fund(&mut s, &[ManaType::Black; 3]);
    s.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![])],
    );
    let mut r = s.build();

    // CR 702.153a: counter the copy trigger after paying casualty.
    r.cast(spell)
        .accept_optional()
        .sacrifice_with(&[bears])
        .commit();
    priority(&r, 2);
    assert_eq!(r.state().objects[&bears].zone, Zone::Graveyard);
    let casualty = r.state().stack.back().unwrap().id;
    r.act(GameAction::PassPriority).unwrap();
    r.cast(stifle).target_object(casualty).commit();
    priority(&r, 3);
    pass(&mut r);
    priority(&r, 1);
    assert_eq!(r.state().stack.back().unwrap().source_id, spell);
    pass(&mut r);
    priority(&r, 1);
    assert_eq!(r.state().objects[&anhelo].zone, Zone::Graveyard);
    assert_eq!(top(&r).cost_paid_object.as_ref().unwrap().object_id, bears);
    assert_eq!(
        top(&r).sacrificed_object.as_ref().unwrap().object_id,
        anhelo
    );

    // CR 603.12 + CR 608.2i: the reflexive uses Anhelo's toughness.
    pass(&mut r);
    priority(&r, 0);
    assert_eq!(r.state().objects[&wall].power(Reader::Outside), Some(-3));
    assert_eq!(r.state().objects[&wall].toughness(Reader::Outside), Some(5));
}

#[test]
fn deadly_brew_only_returns_a_card_when_its_controller_sacrifices() {
    for own in [false, true] {
        let mut s = scenario();
        let spell = card(&mut s, P0, "Deadly Brew", Zone::Hand);
        let forest = card(&mut s, P0, "Forest", Zone::Graveyard);
        let spare = card(&mut s, P0, "Wall of Stone", Zone::Graveyard);
        let ours = own.then(|| card(&mut s, P0, "Grizzly Bears", Zone::Battlefield));
        let theirs = card(&mut s, P1, "Rumbling Baloth", Zone::Battlefield);
        let choices = own.then(|| {
            let first = card(&mut s, P0, "Wall of Stone", Zone::Battlefield);
            let second = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
            (first, second)
        });
        fund(&mut s, &[ManaType::Black, ManaType::Green]);
        let mut r = s.build();
        r.cast(spell).commit();
        priority(&r, 1);
        pass(&mut r);
        // CR 101.4: Neither permanent moves before the second choice.
        if let (Some(victim), Some((first, second))) = (ours, choices) {
            select(&mut r, P0, victim, first);
            assert_eq!(r.state().objects[&victim].zone, Zone::Battlefield);
            assert_eq!(r.state().objects[&theirs].zone, Zone::Battlefield);
            select(&mut r, P1, theirs, second);
        }
        assert_eq!(r.state().objects[&theirs].zone, Zone::Graveyard);
        if let Some(victim) = ours {
            assert_eq!(r.state().objects[&victim].zone, Zone::Graveyard);
            decide(&mut r, true);
            assert!(
                matches!(&r.state().waiting_for, WaitingFor::EffectZoneChoice { player: P0, cards, .. }
                if cards.contains(&forest) && cards.contains(&spare)),
                "{:?}",
                r.state().waiting_for
            );
            r.act(GameAction::SelectCards {
                cards: vec![forest],
            })
            .unwrap();
            assert_eq!(r.state().objects[&victim].zone, Zone::Graveyard);
        }
        priority(&r, 0);
        assert_eq!(
            r.state().objects[&forest].zone,
            if own { Zone::Hand } else { Zone::Graveyard }
        );
        assert_eq!(r.state().objects[&spare].zone, Zone::Graveyard);
    }
}

#[test]
fn garruk_only_creates_a_beast_for_his_controllers_sacrifice() {
    for own in [false, true] {
        let mut s = scenario();
        let walker = card(&mut s, P0, "Garruk, Veiled Butcher", Zone::Battlefield);
        let ours = own.then(|| card(&mut s, P0, "Grizzly Bears", Zone::Battlefield));
        let theirs = card(&mut s, P1, "Rumbling Baloth", Zone::Battlefield);
        let mut r = s.build();
        minus_two(&mut r, walker);
        priority(&r, 0);
        assert_eq!(r.state().objects[&theirs].zone, Zone::Exile);
        if let Some(victim) = ours {
            assert_eq!(r.state().objects[&victim].zone, Zone::Graveyard);
        }
        let beasts = r
            .state()
            .battlefield
            .iter()
            .filter(|id| {
                let o = &r.state().objects[*id];
                o.is_token
                    && o.controller == P0
                    && o.name == "Beast Token"
                    && o.power(Reader::Outside) == Some(4)
            })
            .count();
        assert_eq!(beasts, usize::from(own));
    }
}

#[test]
fn fling_keeps_a_real_payment_in_the_cost_slot() {
    let mut s = scenario();
    let spell = card(&mut s, P0, "Fling", Zone::Hand);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    card(&mut s, P0, "Rumbling Baloth", Zone::Battlefield);
    fund(&mut s, &[ManaType::Red, ManaType::Red]);
    let mut r = s.build();
    r.cast(spell)
        .sacrifice_with(&[bears])
        .target_player(P1)
        .commit();
    priority(&r, 1);
    assert_eq!(top(&r).cost_paid_object.as_ref().unwrap().object_id, bears);
    assert!(top(&r).sacrificed_object.is_none());
    pass(&mut r);
    priority(&r, 0);
    assert_eq!(r.life(P1), 18);
}

// CR 707.10: Both stack entries refer to the one sacrifice.
#[test]
fn resonator_copies_the_targetless_reflexive_without_a_second_sacrifice() {
    let mut s = scenario();
    let spell = card(&mut s, P0, "Tip the Scales", Zone::Hand);
    let resonator = card(&mut s, P0, "Strionic Resonator", Zone::Battlefield);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let wall = card(&mut s, P1, "Wall of Stone", Zone::Battlefield);
    fund(&mut s, &[ManaType::Black; 5]);
    let mut r = s.build();
    let pin = r.state().objects[&bears].incarnation;
    r.cast(spell).commit();
    pass(&mut r);
    priority(&r, 1);
    let original = r.state().stack.back().unwrap().id;
    assert_eq!(r.state().objects[&bears].zone, Zone::Graveyard);
    r.act(GameAction::ActivateAbility {
        source_id: resonator,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    priority(&r, 2);
    assert_eq!(top(&r).targets, [TargetRef::Object(original)]);
    pass(&mut r);
    priority(&r, 2);
    assert_ne!(r.state().stack.back().unwrap().id, original);
    reload(&mut r);
    binding(&r, bears, pin);
    pass(&mut r);
    priority(&r, 1);
    assert_eq!(r.state().stack.back().unwrap().id, original);
    binding(&r, bears, pin);
    assert_eq!(r.state().objects[&wall].toughness(Reader::Outside), Some(6));
    pass(&mut r);
    priority(&r, 0);
    assert_eq!(r.state().objects[&wall].toughness(Reader::Outside), Some(4));
}

#[test]
fn empty_battlefield_does_not_create_a_reflexive() {
    let mut s = scenario();
    let walker = card(&mut s, P0, MINSC, Zone::Battlefield);
    let mut r = s.build();
    minus_two(&mut r, walker);
    priority(&r, 0);
    assert!(r.state().players[0].hand.is_empty());
    assert_eq!((r.life(P0), r.life(P1)), (20, 20));
}

#[test]
fn damaging_a_hamster_does_not_turn_a_beast_into_one() {
    let mut s = scenario();
    let baloth = card(&mut s, P0, "Rumbling Baloth", Zone::Battlefield);
    let (mut r, walker, boo) = create_boo(s);
    minus_two(&mut r, walker);
    select(&mut r, P0, baloth, boo);
    target(&mut r, P0, TargetRef::Object(boo));
    priority(&r, 1);
    pass(&mut r);
    priority(&r, 0);
    assert!(!r.state().objects.contains_key(&boo));
    assert_eq!(r.state().objects[&baloth].zone, Zone::Graveyard);
    assert!(r.state().players[0].hand.is_empty());
}
