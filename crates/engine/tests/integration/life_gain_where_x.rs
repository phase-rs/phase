//! CR 119.9 + CR 603.2c + CR 608.2c: distinguish a single triggering
//! gain from a turn total, including grants and reflexive payments.
use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::game_object::AttachTarget;
use engine::game::keywords::has_keyword;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::TargetRef;

fn scenario() -> GameScenario {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    for color in [ManaType::White, ManaType::Green] {
        s.with_mana_pool(
            P0,
            vec![ManaUnit::new(color, ObjectId(0), false, vec![]); 12],
        );
    }
    s
}

fn gains(s: &mut GameScenario) -> (ObjectId, ObjectId) {
    let db = shared_card_db().unwrap();
    (
        s.add_real_card(P0, "Arashin Cleric", Zone::Hand, db),
        s.add_real_card(P0, "Venerable Monk", Zone::Hand, db),
    )
}

fn priority(r: &GameRunner, depth: usize) {
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        r.state().waiting_for
    );
    assert_eq!(r.state().stack.len(), depth, "{:?}", r.stack_names());
}

fn pt(r: &GameRunner, id: ObjectId, p: i32, t: i32) {
    let object = &r.state().objects[&id];
    assert_eq!(
        (
            object.power(Reader::Outside),
            object.toughness(Reader::Outside)
        ),
        (Some(p), Some(t)),
        "{}",
        object.name
    );
}

fn pan() -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let mut s = scenario();
    let pan = s.add_real_card(
        P0,
        "Field-Tested Frying Pan",
        Zone::Hand,
        shared_card_db().unwrap(),
    );
    let (three, two) = gains(&mut s);
    let mut r = s.build();
    r.cast(pan).commit();
    r.pass_both_players();
    priority(&r, 1);
    r.pass_both_players();
    priority(&r, 0);
    let token = |kind: &str| {
        let ids: Vec<_> = r
            .state()
            .battlefield
            .iter()
            .copied()
            .filter(|id| {
                let obj = &r.state().objects[id];
                obj.is_token && obj.card_types.subtypes.iter().any(|s| s == kind)
            })
            .collect();
        assert_eq!(ids.len(), 1, "{kind}: {:?}", r.battlefield_names());
        ids[0]
    };
    let host = token("Halfling");
    let food = token("Food");
    assert_eq!(
        r.state().objects[&pan].attached_to,
        Some(AttachTarget::Object(host))
    );
    pt(&r, host, 1, 1);
    (r, host, food, three, two)
}

// CR 107.3j: the granted ability defines its own X.
#[test]
fn pan_granted_trigger_counts_each_gain() {
    let (mut r, host, _, three, two) = pan();
    r.cast(three).resolve();
    priority(&r, 0);
    pt(&r, host, 4, 4);
    r.cast(two).resolve();
    priority(&r, 0);
    pt(&r, host, 6, 6);
}

#[test]
fn pan_older_gain_survives_food_response() {
    let (mut r, host, food, _, two) = pan();
    r.cast(two).commit();
    r.pass_both_players();
    priority(&r, 1);
    r.pass_both_players();
    priority(&r, 1);
    assert_eq!(r.life(P0), 22);
    pt(&r, host, 1, 1);
    r.act(GameAction::ActivateAbility {
        source_id: food,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    priority(&r, 2);
    r.pass_both_players();
    priority(&r, 2);
    assert_eq!(r.life(P0), 25);
    r.pass_both_players();
    priority(&r, 1);
    pt(&r, host, 4, 4);
    r.pass_both_players();
    priority(&r, 0);
    pt(&r, host, 6, 6);
}

// CR 608.2h + CR 611.2d: each resolution freezes that gain once.
#[test]
fn archimandrite_snapshots_each_gain_on_a_fresh_pass() {
    let mut s = scenario();
    let db = shared_card_db().unwrap();
    s.add_real_card(P0, "The Archimandrite", Zone::Battlefield, db);
    let advisor = s.add_real_card(P0, "Persistent Petitioners", Zone::Battlefield, db);
    let (three, two) = gains(&mut s);
    let mut r = s.build();
    pt(&r, advisor, 1, 3);
    for (card, power) in [(three, 4), (two, 6)] {
        r.cast(card).commit();
        r.pass_both_players();
        r.pass_both_players();
        priority(&r, 1);
        r.pass_both_players();
        priority(&r, 0);
        pt(&r, advisor, power, 3);
        pt(&r, three, 1, 3);
        assert!(has_keyword(
            &r.state().objects[&advisor],
            &Keyword::Vigilance
        ));
        assert!(!has_keyword(
            &r.state().objects[&three],
            &Keyword::Vigilance
        ));
    }
}

// CR 603.12 + CR 603.3d: payment precedes targeting the separate child.
#[test]
fn hurska_decline_then_pay_and_target() {
    let mut s = scenario();
    let bear = s.add_real_card(
        P0,
        "Hurska Sweet-Tooth",
        Zone::Battlefield,
        shared_card_db().unwrap(),
    );
    let (three, two) = gains(&mut s);
    let mut r = s.build();
    for (card, accept) in [(three, false), (two, true)] {
        r.cast(card).commit();
        r.pass_both_players();
        priority(&r, 1);
        r.pass_both_players();
        priority(&r, 1);
        let parent = &r.state().stack[0];
        assert_eq!(parent.source_id, bear);
        assert!(parent.ability().unwrap().targets.is_empty());
        r.pass_both_players();
        assert!(
            matches!(
                r.state().waiting_for,
                WaitingFor::OptionalEffectChoice { player: P0, .. }
            ),
            "{:?}",
            r.state().waiting_for
        );
        let mana = r.state().players[0].mana_pool.total();
        r.act(GameAction::DecideOptionalEffect { accept }).unwrap();
        assert_eq!(
            r.state().players[0].mana_pool.total(),
            mana - usize::from(accept)
        );
        if !accept {
            priority(&r, 0);
        }
        pt(&r, three, 1, 3);
    }
    let WaitingFor::TriggerTargetSelection {
        player: P0,
        target_slots,
        ..
    } = &r.state().waiting_for
    else {
        panic!("{:?}", r.state().waiting_for)
    };
    assert_eq!(target_slots.len(), 1);
    for id in [bear, three, two] {
        assert!(target_slots[0]
            .legal_targets
            .contains(&TargetRef::Object(id)));
    }
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(three)),
    })
    .unwrap();
    priority(&r, 1);
    assert_eq!(
        r.state().stack[0].ability().unwrap().targets,
        vec![TargetRef::Object(three)]
    );
    pt(&r, three, 1, 3);
    r.pass_both_players();
    priority(&r, 0);
    pt(&r, three, 3, 5);
    pt(&r, bear, 3, 3);
    pt(&r, two, 2, 2);
}

// CR 605.3a + CR 605.3b + CR 603.12: the mana ability resolves during payment,
// but the reflexive trigger's X still refers to the original gain.
#[test]
fn hurska_uses_gain_even_when_payment_rolls_a_die() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let db = shared_card_db().unwrap();
    let plains = [(); 3].map(|_| s.add_basic_land(P0, ManaColor::White));
    let bear = s.add_real_card(P0, "Hurska Sweet-Tooth", Zone::Battlefield, db);
    let puzzlebox = s.add_real_card(P0, "Vexing Puzzlebox", Zone::Battlefield, db);
    let monk = s.add_real_card(P0, "Venerable Monk", Zone::Hand, db);
    let mut r = s.build();
    r.cast(monk).commit().stop_at_optional().resolve();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    assert_eq!(r.life(P0), 22);
    assert!(plains.iter().all(|id| r.state().objects[id].tapped));
    assert!(!r.state().objects[&puzzlebox].tapped);
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    let payment = r
        .act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    assert!(r.state().objects[&puzzlebox].tapped);
    let roll = payment
        .events
        .iter()
        .find_map(|event| match event {
            GameEvent::DieRolled {
                player_id: P0,
                sides: 20,
                result,
                ..
            } => *result,
            _ => None,
        })
        .expect("Puzzlebox rolled a d20 during payment");
    assert_ne!(roll, 2);
    if let WaitingFor::OrderTriggers { player, triggers } = &r.state().waiting_for {
        assert_eq!(*player, P0);
        assert_eq!(triggers.len(), 2);
        r.act(GameAction::OrderTriggers { order: vec![1, 0] })
            .unwrap();
    }
    let WaitingFor::TriggerTargetSelection {
        player: P0,
        target_slots,
        ..
    } = &r.state().waiting_for
    else {
        panic!("{:?}", r.state().waiting_for)
    };
    assert!(target_slots[0]
        .legal_targets
        .contains(&TargetRef::Object(monk)));
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(monk)),
    })
    .unwrap();
    priority(&r, 2);
    assert!(r.state().stack.iter().any(|item| item.source_id == bear));
    pt(&r, monk, 2, 2);
    r.pass_both_players();
    priority(&r, 1);
    r.pass_both_players();
    priority(&r, 0);
    assert_eq!(
        r.state().objects[&puzzlebox].counters(Reader::Outside)
            [&CounterType::Generic("charge".into())],
        u32::from(roll)
    );
    pt(&r, monk, 4, 4);
}

#[test]
fn draught_includes_its_own_gain_in_the_turn_total() {
    let mut s = scenario();
    let (three, _) = gains(&mut s);
    let spell = s.add_real_card(
        P0,
        "Fortifying Draught",
        Zone::Hand,
        shared_card_db().unwrap(),
    );
    let mut r = s.build();
    r.cast(three).resolve();
    r.cast(spell).target_object(three).resolve();
    priority(&r, 0);
    assert_eq!(r.life(P0), 25);
    pt(&r, three, 6, 8);
}

#[test]
fn bogbeast_attack_uses_turn_total() {
    let mut s = scenario();
    let (three, _) = gains(&mut s);
    let beast = s.add_real_card(
        P0,
        "Blossoming Bogbeast",
        Zone::Battlefield,
        shared_card_db().unwrap(),
    );
    let mut r = s.build();
    r.cast(three).resolve();
    r.pass_both_players();
    r.declare_attackers(&[(beast, AttackTarget::Player(P1))])
        .unwrap();
    priority(&r, 1);
    r.pass_both_players();
    priority(&r, 0);
    assert_eq!(r.life(P0), 25);
    pt(&r, three, 6, 8);
    pt(&r, beast, 8, 8);
}

// CR 603.5 + CR 107.3f + CR 121.1: the optional payment sets the draw count.
#[test]
fn well_caps_payment_at_gain_but_draws_the_chosen_amount() {
    let mut s = scenario();
    let (three, two) = gains(&mut s);
    let db = shared_card_db().unwrap();
    s.add_real_card(P0, "Well of Lost Dreams", Zone::Battlefield, db);
    s.with_library_top(P0, &["Plains", "Island", "Forest"]);
    let mut r = s.build();
    r.cast(three).commit().stop_at_optional().resolve();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    assert_eq!(r.life(P0), 23);
    r.act(GameAction::DecideOptionalEffect { accept: false })
        .unwrap();
    priority(&r, 0);
    r.cast(two).commit().stop_at_optional().resolve();
    assert_eq!(r.life(P0), 25);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    r.act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    let WaitingFor::PayAmountChoice {
        player: P0,
        min: 0,
        max,
        ..
    } = r.state().waiting_for
    else {
        panic!("{:?}", r.state().waiting_for)
    };
    assert_eq!(max, 2);
    let before = &r.state().players[0];
    let (mana, hand) = (before.mana_pool.total(), before.hand.len());
    assert!(mana > 2);
    r.act(GameAction::SubmitPayAmount { amount: 1 }).unwrap();
    priority(&r, 0);
    assert_eq!(r.state().players[0].mana_pool.total(), mana - 1);
    assert_eq!(r.state().players[0].hand.len(), hand + 1);
}
