//! #3664 — CR 707.12 and 601.2i. Casting a Paradigm copy triggers
//! Ms. Bumbleflower once, after announcement and before the spell resolves.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastOfferKind, CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const TARGETED: &str = "Decorum Dissertation";
const UNTARGETED: &str = "Germination Practicum";

struct Table {
    r: GameRunner,
    ms: ObjectId,
    source: ObjectId,
    memnite: ObjectId,
}

fn counters(r: &GameRunner, id: ObjectId) -> u32 {
    r.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn settled(r: &GameRunner) {
    assert!(r.state().stack.is_empty(), "{:?}", r.state().stack);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { player: P0 }),
        "{:?}",
        r.state().waiting_for
    );
}

fn casts(events: &[GameEvent]) -> Vec<ObjectId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::SpellCast {
                controller,
                object_id,
                ..
            } => {
                assert_eq!(*controller, P0);
                Some(*object_id)
            }
            _ => None,
        })
        .collect()
}

fn choose(r: &mut GameRunner, target: TargetRef) -> Vec<GameEvent> {
    r.act(GameAction::ChooseTarget {
        target: Some(target),
    })
    .expect("choose a legal target")
    .events
}

// The cast builder answers trigger prompts too. Stop at each one explicitly.
fn cast_from_hand(r: &mut GameRunner, spell: ObjectId) -> Vec<GameEvent> {
    r.act(GameAction::CastSpell {
        object_id: spell,
        card_id: r.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("cast from hand")
    .events
}

fn resolve_bumbleflower(r: &mut GameRunner, ms: ObjectId, spell: ObjectId, bonus: usize) {
    let ours = r.state().players[0].hand.len();
    let theirs = r.state().players[1].hand.len();
    let before = counters(r, ms);

    // Her opponent slot has one legal target, so only the creature is a choice.
    while let WaitingFor::TriggerTargetSelection {
        player: P0,
        target_slots,
        selection,
        ..
    } = &r.state().waiting_for
    {
        let slot = selection.current_slot;
        let target = [TargetRef::Player(P1), TargetRef::Object(ms)][slot].clone();
        assert!(target_slots[slot].legal_targets.contains(&target));
        assert!(casts(&choose(r, target)).is_empty());
    }

    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(r.state().stack.len(), 2);
    assert_eq!(r.state().stack[0].source_id, spell);
    assert_eq!(r.state().stack[1].source_id, ms);
    assert_eq!(r.state().players[1].hand.len(), theirs);
    assert_eq!(counters(r, ms), before);

    r.resolve_top();
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].source_id, spell);
    assert_eq!(r.state().objects[&spell].zone, Zone::Stack);
    assert_eq!(r.state().players[1].hand.len(), theirs + 1);
    assert_eq!(r.state().players[0].hand.len(), ours + bonus);
    assert_eq!(counters(r, ms), before + 1);
    assert!(r.state().objects[&ms].has_keyword(&Keyword::Flying));
}

fn hard_cast(name: &str) -> Table {
    let db = shared_card_db().expect("printed fixture");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let ms = s.add_real_card(P0, "Ms. Bumbleflower", Zone::Battlefield, db);
    let source = s.add_real_card(P0, name, Zone::Hand, db);
    let memnite = s.add_real_card(P0, "Memnite", Zone::Hand, db);
    // A second legal creature target keeps that choice visible.
    s.add_real_card(P1, "Ornithopter", Zone::Battlefield, db);
    for player in [P0, P1] {
        for _ in 0..10 {
            s.add_real_card(player, "Island", Zone::Library, db);
        }
    }
    let color = if name == TARGETED {
        ManaType::Black
    } else {
        ManaType::Green
    };
    s.with_mana_pool(
        P0,
        (0..5)
            .map(|_| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut r = s.build();
    let mut events = cast_from_hand(&mut r, source);
    if name == TARGETED {
        assert!(matches!(
            &r.state().waiting_for,
            WaitingFor::TargetSelection { player: P0, target_slots, .. }
                if target_slots[0].legal_targets.contains(&TargetRef::Player(P1))
        ));
        events.extend(choose(&mut r, TargetRef::Player(P1)));
    }
    assert_eq!(casts(&events), [source]);
    resolve_bumbleflower(&mut r, ms, source, 0);
    r.resolve_top();
    settled(&r);
    assert_eq!(r.state().objects[&source].zone, Zone::Exile);
    if name == TARGETED {
        assert_eq!(r.state().players[1].hand.len(), 3);
        assert_eq!(r.state().players[1].life, 18);
        assert_eq!(counters(&r, ms), 1);
    } else {
        assert_eq!(counters(&r, ms), 3);
    }
    Table {
        r,
        ms,
        source,
        memnite,
    }
}

fn next_offer(name: &str) -> Table {
    let mut table = hard_cast(name);
    let r = &mut table.r;
    let turn = r.state().turn_number;
    for _ in 0..80 {
        match &r.state().waiting_for {
            WaitingFor::Priority { .. } => {
                r.pass_holding_team().expect("pass to the next window");
            }
            WaitingFor::DeclareAttackers { .. } => {
                r.act(GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                })
                .expect("attack with nothing");
            }
            WaitingFor::CastOffer {
                player: P0,
                kind: CastOfferKind::Paradigm { offers },
            } => {
                assert_eq!(offers.as_slice(), &[table.source]);
                assert_eq!(r.state().turn_number, turn + 2);
                assert_eq!(r.state().active_player, P0);
                assert_eq!(r.state().phase, Phase::PreCombatMain);
                assert!(r.state().stack.is_empty());
                assert!(!r.state().objects[&table.ms].has_keyword(&Keyword::Flying));
                return table;
            }
            other => panic!("unexpected prompt before Paradigm: {other:?}"),
        }
    }
    panic!("never reached the next Paradigm offer");
}

fn accept(table: &mut Table, targeted: bool) {
    let (r, source, ms) = (&mut table.r, table.source, table.ms);
    let ours = r.state().players[0].hand.len();
    let life = r.state().players[0].life;
    let before = counters(r, ms);
    let mut events = r
        .act(GameAction::CastParadigmCopy { source })
        .expect("accept Paradigm")
        .events;
    let copy = r.state().stack[0].source_id;
    assert_ne!(copy, source);
    assert_eq!(r.state().objects[&source].zone, Zone::Exile);
    if targeted {
        assert!(casts(&events).is_empty(), "announcement is incomplete");
        // Change the original's P1 target to P0. Bumbleflower must still target P1.
        assert!(
            matches!(
                &r.state().waiting_for,
                WaitingFor::CopyRetarget { player: P0, copy_id, target_slots, .. }
                    if *copy_id == copy && target_slots.len() == 1
                        && target_slots[0].legal_alternatives.contains(&TargetRef::Player(P0))
            ),
            "{:?}",
            r.state().waiting_for
        );
        events.extend(choose(r, TargetRef::Player(P0)));
    }
    assert_eq!(casts(&events), [copy]);
    resolve_bumbleflower(r, ms, copy, 0);
    assert_eq!(r.state().players[0].hand.len(), ours);
    assert_eq!(r.state().players[0].life, life);
    assert_eq!(counters(r, ms), before + 1);
    r.resolve_top();
    settled(r);
    assert_eq!(r.state().objects[&source].zone, Zone::Exile);
    if targeted {
        assert_eq!(r.state().players[0].hand.len(), ours + 2);
        assert_eq!(r.state().players[0].life, life - 2);
    } else {
        assert_eq!(counters(r, ms), before + 3);
        assert_eq!(r.state().players[0].hand.len(), ours);
    }
}

#[test]
fn hard_cast_paradigm_triggers_bumbleflower() {
    hard_cast(TARGETED);
}

#[test]
fn targeted_copy_triggers_once_after_announcement() {
    accept(&mut next_offer(TARGETED), true);
}

#[test]
fn untargeted_copy_triggers_once_on_acceptance() {
    accept(&mut next_offer(UNTARGETED), false);
}

#[test]
fn declining_paradigm_neither_casts_nor_triggers() {
    let Table {
        mut r, ms, source, ..
    } = next_offer(UNTARGETED);
    let theirs = r.state().players[1].hand.len();
    let result = r
        .act(GameAction::PassParadigmOffer)
        .expect("decline Paradigm");
    assert!(casts(&result.events).is_empty());
    settled(&r);
    assert_eq!(r.state().objects[&source].zone, Zone::Exile);
    assert_eq!(r.state().players[1].hand.len(), theirs);
    assert_eq!(counters(&r, ms), 3);
    assert!(!r.state().objects[&ms].has_keyword(&Keyword::Flying));
}

#[test]
fn copy_then_memnite_draws_two_only_on_second_resolution() {
    let mut table = next_offer(UNTARGETED);
    accept(&mut table, false);
    let Table {
        mut r, ms, memnite, ..
    } = table;
    let ours = r.state().players[0].hand.len();
    assert_eq!(casts(&cast_from_hand(&mut r, memnite)), [memnite]);
    assert_eq!(r.state().players[0].hand.len(), ours - 1);
    resolve_bumbleflower(&mut r, ms, memnite, 2);
    r.resolve_top();
    settled(&r);
    assert_eq!(r.state().objects[&memnite].zone, Zone::Battlefield);
    assert_eq!(r.state().players[0].hand.len(), ours - 1 + 2);
}
