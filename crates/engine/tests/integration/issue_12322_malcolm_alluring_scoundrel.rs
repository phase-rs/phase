//! #12322 — Malcolm's fourth chorus counter lets the player cast the very
//! card discarded during the combat damage trigger.

use super::{rules::run_combat_and_collect_events, support::shared_card_db};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{ReplacementChoiceKind, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const FEED: &str = "Feed the Swarm";

fn opposing_targets(s: &mut GameScenario) -> [ObjectId; 2] {
    let db = shared_card_db().unwrap();
    [
        s.add_real_card(P1, "Hill Giant", Zone::Battlefield, db),
        s.add_real_card(P1, "Glorious Anthem", Zone::Battlefield, db),
    ]
}

// CR 608.2c + CR 701.9b: choose the original card after drawing a second
// card. With an empty hand the newly drawn card is the only possible discard.
fn combat_discard(
    mut s: GameScenario,
    counters: u32,
    discard: &str,
    other_draw: Option<&str>,
) -> (GameRunner, ObjectId, ObjectId) {
    let db = shared_card_db().unwrap();
    s.at_phase(Phase::PreCombatMain);
    let malcolm = s.add_real_card(P0, "Malcolm, Alluring Scoundrel", Zone::Battlefield, db);
    let chorus = CounterType::Generic("chorus".into());
    s.with_counter(malcolm, chorus.clone(), counters);
    let drawn = s.add_real_card(P0, other_draw.unwrap_or(discard), Zone::Library, db);
    let chosen = other_draw.map(|_| s.add_real_card(P0, discard, Zone::Hand, db));
    let mut r = s.build();
    engine::game::rehydrate_game_from_card_db(r.state_mut(), db);
    let events = run_combat_and_collect_events(&mut r, vec![malcolm], vec![]);
    assert!(events.iter().any(|e| matches!(e, GameEvent::DamageDealt {
        source_id, target: TargetRef::Player(P1), amount: 2, is_combat: true, ..
    } if *source_id == malcolm)));
    assert_eq!(r.state().stack.len(), 1);
    let trigger = &r.state().stack[0];
    assert_eq!(trigger.source_id, malcolm);
    assert!(matches!(
        trigger.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    r.resolve_top();
    assert_eq!(
        r.state().objects[&malcolm]
            .counters(Reader::Outside)
            .get(&chorus),
        Some(&(counters + 1))
    );
    if let Some(card) = chosen {
        assert_eq!(r.state().objects[&drawn].zone, Zone::Hand);
        let WaitingFor::DiscardChoice {
            player: P0,
            source_id,
            count: 1,
            up_to: false,
            cards,
            ..
        } = &r.state().waiting_for
        else {
            panic!(
                "expected Malcolm's discard, got {:?}",
                r.state().waiting_for
            );
        };
        assert_eq!(*source_id, malcolm);
        assert_eq!(cards.len(), 2);
        assert!(cards.contains(&card) && cards.contains(&drawn));
        r.act(GameAction::SelectCards { cards: vec![card] })
            .unwrap();
        assert_eq!(r.state().objects[&drawn].zone, Zone::Hand);
    }
    (r, malcolm, chosen.unwrap_or(drawn))
}

fn answer_cast(r: &mut GameRunner, malcolm: ObjectId, accept: bool) {
    assert!(
        matches!(r.state().waiting_for, WaitingFor::OptionalEffectChoice {
        player: P0, source_id, ..
    } if source_id == malcolm),
        "expected Malcolm's offer, got {:?}",
        r.state().waiting_for
    );
    r.act(GameAction::DecideOptionalEffect { accept }).unwrap();
}

fn assert_finished(r: &GameRunner, life: i32) {
    let state = r.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "unexpected prompt: {:?}",
        state.waiting_for
    );
    assert!(state.stack.is_empty());
    assert!(state.resolution_stack.is_empty());
    assert!(state
        .objects
        .values()
        .all(|obj| obj.casting_permissions.is_empty()));
    assert_eq!(r.life(P0), life);
    assert_eq!(r.life(P1), 18);
}

// CR 608.2g + CR 601.2c: choose Feed's target as part of the free cast,
// before priority returns with the actual spell on the stack.
fn cast_feed(
    r: &mut GameRunner,
    malcolm: ObjectId,
    feed: ObjectId,
    origin: Zone,
    [victim, survivor]: [ObjectId; 2],
    mana_value: i32,
) {
    assert_eq!(r.state().objects[&feed].zone, origin);
    assert!(r.state().players[0].mana_pool.is_empty());
    answer_cast(r, malcolm, true);
    let WaitingFor::TargetSelection {
        player: P0,
        pending_cast,
        target_slots,
        ..
    } = &r.state().waiting_for
    else {
        panic!(
            "expected Feed the Swarm target selection, got {:?}",
            r.state().waiting_for
        );
    };
    assert_eq!(pending_cast.object_id, feed);
    assert_eq!(target_slots.len(), 1);
    let legal = &target_slots[0].legal_targets;
    assert_eq!(legal.len(), 2);
    let target = TargetRef::Object(victim);
    assert!(legal.contains(&target) && legal.contains(&TargetRef::Object(survivor)));
    r.act(GameAction::ChooseTarget {
        target: Some(target.clone()),
    })
    .unwrap();
    let state = r.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.stack.len(), 1);
    let spell = &state.stack[0];
    assert_eq!((spell.id, spell.controller), (feed, P0));
    let StackEntryKind::Spell {
        ability: Some(ability),
        actual_mana_spent: 0,
        ..
    } = &spell.kind
    else {
        panic!("expected a free spell, got {:?}", spell.kind);
    };
    assert_eq!(ability.targets, [target]);
    assert_eq!(state.objects[&feed].zone, Zone::Stack);
    assert_eq!(state.objects[&feed].cast_from_zone, Some(origin));
    assert_eq!(state.objects[&victim].zone, Zone::Battlefield);
    assert_eq!(r.life(P0), 20);
    // CR 608.2h: read the destroyed permanent's last mana value. With
    // Rest in Peace both the spell and the permanent go to exile (CR 614.6).
    r.resolve_top();
    assert_eq!(r.state().objects[&feed].zone, origin);
    assert_eq!(r.state().objects[&victim].zone, origin);
    assert_eq!(r.state().objects[&survivor].zone, Zone::Battlefield);
    assert_finished(r, 20 - mana_value);
}

#[test]
fn fourth_counter_casts_the_selected_feed_against_either_target() {
    for (index, mana_value) in [(0, 4), (1, 3)] {
        let mut s = GameScenario::new();
        let mut targets = opposing_targets(&mut s);
        targets.swap(0, index);
        let decoy = s.add_real_card(P0, FEED, Zone::Graveyard, shared_card_db().unwrap());
        let (mut r, malcolm, feed) = combat_discard(s, 3, FEED, Some("Grizzly Bears"));
        let drawn = r.state().players[0].hand[0];
        cast_feed(&mut r, malcolm, feed, Zone::Graveyard, targets, mana_value);
        assert_eq!(r.state().objects[&decoy].zone, Zone::Graveyard);
        assert_eq!(r.state().objects[&drawn].zone, Zone::Hand);
    }
}

#[test]
fn declining_leaves_the_discard_in_the_graveyard() {
    let mut s = GameScenario::new();
    let targets = opposing_targets(&mut s);
    let (mut r, malcolm, feed) = combat_discard(s, 3, FEED, Some("Grizzly Bears"));
    assert_eq!(r.state().objects[&feed].zone, Zone::Graveyard);
    answer_cast(&mut r, malcolm, false);
    assert_finished(&r, 20);
    assert_eq!(r.state().objects[&feed].zone, Zone::Graveyard);
    for id in targets {
        assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
    }
}

#[test]
fn third_counter_still_draws_and_discards_without_an_offer() {
    let mut s = GameScenario::new();
    opposing_targets(&mut s);
    let (r, _, feed) = combat_discard(s, 2, FEED, Some("Grizzly Bears"));
    assert_eq!(r.state().objects[&feed].zone, Zone::Graveyard);
    assert_finished(&r, 20);
}

#[test]
fn discarded_land_cannot_be_cast_or_replaced_with_feed() {
    let mut s = GameScenario::new();
    opposing_targets(&mut s);
    let decoy = s.add_real_card(P0, FEED, Zone::Graveyard, shared_card_db().unwrap());
    let (r, _, island) = combat_discard(s, 3, "Island", Some(FEED));
    assert_eq!(r.state().objects[&island].zone, Zone::Graveyard);
    assert_eq!(r.state().objects[&decoy].zone, Zone::Graveyard);
    assert_finished(&r, 20);
}

#[test]
fn feed_without_an_opposing_target_is_not_offered() {
    let (r, _, feed) = combat_discard(GameScenario::new(), 3, FEED, Some("Grizzly Bears"));
    assert_eq!(r.state().objects[&feed].zone, Zone::Graveyard);
    assert_finished(&r, 20);
}

#[test]
fn forced_discard_can_be_cast_from_the_graveyard() {
    let mut s = GameScenario::new();
    let targets = opposing_targets(&mut s);
    let (mut r, malcolm, feed) = combat_discard(s, 3, FEED, None);
    cast_feed(&mut r, malcolm, feed, Zone::Graveyard, targets, 4);
}

#[test]
fn forced_discard_can_be_cast_from_public_exile() {
    let mut s = GameScenario::new();
    let targets = opposing_targets(&mut s);
    s.add_real_card(
        P0,
        "Rest in Peace",
        Zone::Battlefield,
        shared_card_db().unwrap(),
    );
    let (mut r, malcolm, feed) = combat_discard(s, 3, FEED, None);
    cast_feed(&mut r, malcolm, feed, Zone::Exile, targets, 4);
}

#[test]
fn discard_redirected_to_a_hidden_library_is_not_offered() {
    let mut s = GameScenario::new();
    opposing_targets(&mut s);
    let db = shared_card_db().unwrap();
    let leng = s.add_real_card(P0, "Library of Leng", Zone::Battlefield, db);
    let decoy = s.add_real_card(P0, FEED, Zone::Graveyard, db);
    let (mut r, _, feed) = combat_discard(s, 3, FEED, Some("Grizzly Bears"));
    let WaitingFor::ReplacementChoice {
        player: P0,
        candidates,
        kind: ReplacementChoiceKind::OptionalBranch,
        ..
    } = &r.state().waiting_for
    else {
        panic!("expected Library of Leng, got {:?}", r.state().waiting_for);
    };
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0].source_id, leng);
    r.act(GameAction::ChooseReplacement { index: 0 }).unwrap();
    assert_eq!(r.state().objects[&feed].zone, Zone::Library);
    assert_eq!(r.state().players[0].library.front(), Some(&feed));
    assert_eq!(r.state().objects[&decoy].zone, Zone::Graveyard);
    assert_finished(&r, 20);
}
