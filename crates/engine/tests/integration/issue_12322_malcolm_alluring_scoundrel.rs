//! #12322 — Malcolm's fourth chorus counter lets the player cast the very
//! card discarded during the combat damage trigger.

use super::{rules::run_combat_and_collect_events, support::shared_card_db};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{TapCreaturesSelectionMode, TapStateChange, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    ActionResult, CastPaymentMode, CostResume, ManaChoice, ManaChoicePrompt, PayCostKind,
    ReplacementChoiceKind, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const FEED: &str = "Feed the Swarm";
const THALIA: &str = "Thalia, Guardian of Thraben";
const GUIDE: &str = "Simian Spirit Guide";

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
    s.with_counter(malcolm, CounterType::Generic("chorus".into()), counters);
    let drawn = s.add_real_card(P0, other_draw.unwrap_or(discard), Zone::Library, db);
    let chosen = other_draw.map(|_| s.add_real_card(P0, discard, Zone::Hand, db));
    let mut r = s.build();
    engine::game::rehydrate_game_from_card_db(r.state_mut(), db);
    attack(&mut r, malcolm);
    resolve_discard(&mut r, malcolm, counters, drawn, chosen);
    (r, malcolm, chosen.unwrap_or(drawn))
}

fn attack(r: &mut GameRunner, malcolm: ObjectId) {
    let events = run_combat_and_collect_events(r, vec![malcolm], vec![]);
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
}

fn resolve_discard(
    r: &mut GameRunner,
    malcolm: ObjectId,
    counters: u32,
    drawn: ObjectId,
    chosen: Option<ObjectId>,
) {
    r.resolve_top();
    assert_eq!(
        r.state().objects[&malcolm]
            .counters(Reader::Outside)
            .get(&CounterType::Generic("chorus".into())),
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
}

fn answer_cast(r: &mut GameRunner, malcolm: ObjectId, accept: bool) -> ActionResult {
    assert!(
        matches!(r.state().waiting_for, WaitingFor::OptionalEffectChoice {
        player: P0, source_id, ..
    } if source_id == malcolm),
        "expected Malcolm's offer, got {:?}",
        r.state().waiting_for
    );
    r.act(GameAction::DecideOptionalEffect { accept }).unwrap()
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

// CR 605.3a: activate the Guide while holding priority.
fn exile_guide(r: &mut GameRunner, guide: ObjectId) {
    let action = GameAction::ActivateAbility {
        source_id: guide,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    };
    assert!(engine::ai_support::legal_actions(r.state()).contains(&action));
    r.act(action).unwrap();
    assert_eq!(r.state().objects[&guide].zone, Zone::Exile);
    assert_eq!(r.state().players[0].mana_pool.count_color(ManaType::Red), 1);
}

// CR 118.9d + CR 601.2f: Thalia's increase applies to the alternative cost.
fn target_thalia(r: &GameRunner, feed: ObjectId, thalia: ObjectId, other: ObjectId) -> GameAction {
    let WaitingFor::TargetSelection {
        player: P0,
        pending_cast,
        target_slots,
        ..
    } = &r.state().waiting_for
    else {
        panic!(
            "expected Feed target selection, got {:?}",
            r.state().waiting_for
        );
    };
    assert_eq!(pending_cast.object_id, feed);
    assert_eq!(pending_cast.cost, ManaCost::generic(1));
    assert_eq!(target_slots.len(), 1);
    let target = TargetRef::Object(thalia);
    let legal = &target_slots[0].legal_targets;
    assert_eq!(legal.len(), 2);
    assert!(legal.contains(&target) && legal.contains(&TargetRef::Object(other)));
    GameAction::ChooseTarget {
        target: Some(target),
    }
}

fn resolve_taxed_feed(
    r: &mut GameRunner,
    malcolm: ObjectId,
    feed: ObjectId,
    thalia: ObjectId,
    other: Option<ObjectId>,
    manual_payment: Option<(ObjectId, ObjectId)>,
) {
    assert_eq!(r.state().objects[&feed].zone, Zone::Graveyard);
    let mut result = answer_cast(r, malcolm, true);
    if let Some(other) = other {
        result = r.act(target_thalia(r, feed, thalia, other)).unwrap();
    }
    if let Some((altar, bears)) = manual_payment {
        // CR 601.2g: choose the sacrifice and mana color during payment.
        assert!(
            matches!(
                result.waiting_for,
                WaitingFor::ManaPayment {
                    player: P0,
                    convoke_mode: None
                }
            ),
            "expected manual payment, got {:?}, events {:?}",
            result.waiting_for,
            result.events
        );
        let pending = r.state().pending_cast.as_ref().unwrap();
        assert_eq!(pending.object_id, feed);
        assert_eq!(pending.cost, ManaCost::generic(1));
        let activate = GameAction::ActivateAbility {
            source_id: altar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        };
        assert!(engine::ai_support::legal_actions(r.state()).contains(&activate));
        r.act(activate).unwrap();
        let WaitingFor::PayCost {
            player: P0,
            kind: PayCostKind::Sacrifice,
            count: 1,
            choices,
            ..
        } = &r.state().waiting_for
        else {
            panic!("expected Altar sacrifice, got {:?}", r.state().waiting_for);
        };
        assert_eq!(choices.len(), 2);
        assert!(choices.contains(&bears) && choices.contains(&malcolm));
        r.act(GameAction::SelectCards { cards: vec![bears] })
            .unwrap();
        assert_eq!(r.state().objects[&bears].zone, Zone::Graveyard);
        assert!(matches!(
            &r.state().waiting_for,
            WaitingFor::ChooseManaColor {
                player: P0,
                choice: ManaChoicePrompt::SingleColor { options },
                ..
            } if options.contains(&ManaType::Red)
        ));
        r.act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Red),
            count: 1,
        })
        .unwrap();
        assert_eq!(r.state().players[0].mana_pool.count_color(ManaType::Red), 1);
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ManaPayment {
                player: P0,
                convoke_mode: None
            }
        ));
        result = r.act(GameAction::PassPriority).unwrap();
    }
    assert!(
        result
            .events
            .iter()
            .any(|e| matches!(e, GameEvent::SpellCast {
        controller: P0, object_id, cast_mana_spent: Some(1), ..
    } if *object_id == feed)),
        "expected taxed Feed, got {:?}, events {:?}",
        result.waiting_for,
        result.events
    );
    let state = r.state();
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(state.stack.len(), 1);
    let spell = &state.stack[0];
    assert_eq!((spell.id, spell.controller), (feed, P0));
    let StackEntryKind::Spell {
        ability: Some(ability),
        actual_mana_spent: 1,
        ..
    } = &spell.kind
    else {
        panic!("expected Feed cast for one mana, got {:?}", spell.kind);
    };
    assert_eq!(ability.targets, [TargetRef::Object(thalia)]);
    assert!(state.players[0].mana_pool.is_empty());
    assert_eq!(state.objects[&feed].zone, Zone::Stack);
    assert_eq!(state.objects[&feed].cast_from_zone, Some(Zone::Graveyard));
    assert_eq!(state.objects[&thalia].zone, Zone::Battlefield);
    assert_eq!(r.life(P0), 20);
    r.resolve_top();
    assert_eq!(r.state().objects[&feed].zone, Zone::Graveyard);
    assert_eq!(r.state().objects[&thalia].zone, Zone::Graveyard);
    if let Some(other) = other {
        assert_eq!(r.state().objects[&other].zone, Zone::Battlefield);
    }
    assert!(r.state().pending_cast.is_none());
    assert_finished(r, 18);
}

// CR 107.3a + CR 118.9d: X is in the additional cost. Choosing it
// does not remove Thalia's fixed increase, even at X=0.
#[test]
fn soul_immolation_requires_thalias_tax_even_with_a_legal_blight_range() {
    let db = shared_card_db().unwrap();
    for (funded, large_range) in [(true, false), (false, false), (false, true)] {
        let mut s = GameScenario::new();
        let thalia = s.add_real_card(P1, THALIA, Zone::Battlefield, db);
        let island = funded.then(|| s.add_real_card(P0, "Island", Zone::Battlefield, db));
        let giant = large_range.then(|| {
            let id = s.add_real_card(P0, "Hill Giant", Zone::Battlefield, db);
            s.with_counter(id, CounterType::Plus1Plus1, 1_000);
            id
        });
        let (mut r, malcolm, soul) = combat_discard(s, 3, "Soul Immolation", Some(FEED));
        assert_eq!(r.state().objects[&soul].zone, Zone::Graveyard);
        assert_eq!(r.state().objects[&thalia].zone, Zone::Battlefield);
        assert_eq!(
            r.state().objects[&malcolm].toughness(Reader::Outside),
            Some(1)
        );
        assert!(r.state().players[0].mana_pool.is_empty());
        if let Some(giant) = giant {
            assert_eq!(
                r.state().objects[&giant].toughness(Reader::Outside),
                Some(1_003)
            );
        }
        let Some(island) = island else {
            // CR 601.2h: neither range admits payment without a mana source.
            assert_finished(&r, 20);
            assert!(r.state().pending_cast.is_none());
            continue;
        };

        assert!(!r.state().objects[&island].tapped);
        answer_cast(&mut r, malcolm, true);
        assert!(
            matches!(
                &r.state().waiting_for,
                WaitingFor::ChooseXValue { player: P0, min: 0, max: 1, pending_cast, .. }
                    if pending_cast.object_id == soul && pending_cast.cost == ManaCost::generic(1)
            ),
            "expected Soul's blight range, got {:?}",
            r.state().waiting_for
        );
        r.act(GameAction::ChooseX { value: 1 }).unwrap();
        // CR 701.68a: put one -1/-1 counter on the only controlled creature.
        assert!(
            matches!(
                &r.state().waiting_for,
                WaitingFor::BlightChoice { player: P0, counters: 1, creatures, pending_cast }
                    if creatures == &[malcolm] && pending_cast.object_id == soul
            ),
            "expected blight 1, got {:?}",
            r.state().waiting_for
        );
        let result = r
            .act(GameAction::SelectCards {
                cards: vec![malcolm],
            })
            .unwrap();
        assert_eq!(
            result
                .events
                .iter()
                .filter(|e| matches!(e,
                    GameEvent::CounterAdded {
                        object_id, actor: P0, counter_type: CounterType::Minus1Minus1, count: 1, ..
                    } if *object_id == malcolm
                ))
                .count(),
            1
        );
        let state = r.state();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert!(state.objects[&island].tapped);
        assert!(state.players[0].mana_pool.is_empty());
        assert_eq!(state.stack.len(), 1);
        let spell = &state.stack[0];
        assert_eq!((spell.id, spell.controller), (soul, P0));
        assert!(matches!(
            &spell.kind,
            StackEntryKind::Spell { actual_mana_spent: 1, ability: Some(ability), .. }
                if ability.chosen_x == Some(1)
        ));
        assert_eq!(state.objects[&soul].cast_from_zone, Some(Zone::Graveyard));
        // CR 704.5f: Malcolm has zero toughness before the spell resolves.
        assert_eq!(state.objects[&malcolm].zone, Zone::Graveyard);
        assert_eq!(state.objects[&thalia].zone, Zone::Battlefield);
        assert_eq!(r.life(P1), 18);
        r.resolve_top();
        assert_eq!(r.state().objects[&soul].zone, Zone::Graveyard);
        assert_eq!(r.state().objects[&thalia].zone, Zone::Graveyard);
        assert_eq!((r.life(P0), r.life(P1)), (20, 17));
        assert!(r.state().pending_cast.is_none());
        assert!(r.state().stack.is_empty());
        assert!(r.state().resolution_stack.is_empty());
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
    }
}

// CR 107.3b + CR 608.2d: March has X in its mana cost. Malcolm can
// offer it only if the required target exists at X=0.
#[test]
fn march_requires_a_zero_mana_value_target_for_malcolm() {
    let db = shared_card_db().unwrap();
    for with_target in [true, false] {
        let mut s = GameScenario::new();
        let giant = s.add_real_card(P1, "Hill Giant", Zone::Battlefield, db);
        let thopter =
            with_target.then(|| s.add_real_card(P1, "Ornithopter", Zone::Battlefield, db));
        let (mut r, malcolm, march) =
            combat_discard(s, 3, "March of Otherworldly Light", Some(FEED));
        assert_eq!(r.state().objects[&march].zone, Zone::Graveyard);
        assert!(r.state().players[0].mana_pool.is_empty());
        if let Some(thopter) = thopter {
            assert_eq!(r.state().objects[&thopter].zone, Zone::Battlefield);
            answer_cast(&mut r, malcolm, true);
            // CR 601.2c: the sole legal target is selected automatically
            // before the optional exile prompt.
            let WaitingFor::OptionalCostChoice {
                player: P0,
                pending_cast,
                ..
            } = &r.state().waiting_for
            else {
                panic!(
                    "expected March's optional exile, got {:?}",
                    r.state().waiting_for
                );
            };
            assert_eq!(pending_cast.object_id, march);
            assert_eq!(pending_cast.ability.targets, [TargetRef::Object(thopter)]);
            r.act(GameAction::DecideOptionalCost { index: 1 }).unwrap();
            let state = r.state();
            assert!(matches!(
                state.waiting_for,
                WaitingFor::Priority { player: P0 }
            ));
            assert_eq!(state.stack.len(), 1);
            let spell = &state.stack[0];
            assert_eq!((spell.id, spell.controller), (march, P0));
            assert!(matches!(
                &spell.kind,
                StackEntryKind::Spell { actual_mana_spent: 0, ability: Some(ability), .. }
                    if ability.chosen_x == Some(0) && ability.targets == [TargetRef::Object(thopter)]
            ));
            assert_eq!(state.objects[&march].cast_from_zone, Some(Zone::Graveyard));
            assert_eq!(state.objects[&thopter].zone, Zone::Battlefield);
            r.resolve_top();
            assert_eq!(r.state().objects[&thopter].zone, Zone::Exile);
        }
        assert_finished(&r, 20);
        assert!(r.state().pending_cast.is_none());
        assert_eq!(r.state().objects[&march].zone, Zone::Graveyard);
        assert_eq!(r.state().objects[&malcolm].zone, Zone::Battlefield);
        assert_eq!(r.state().objects[&giant].zone, Zone::Battlefield);
    }
}

#[test]
fn thalia_requires_the_mana_to_still_be_available_at_discard() {
    check_thalia_payment(false);
}

#[test]
fn thalia_tax_is_checked_before_offering_a_choice_of_targets() {
    check_thalia_payment(true);
}

fn check_thalia_payment(with_other_target: bool) {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let thalia = s.add_real_card(P1, THALIA, Zone::Battlefield, db);
    let other = with_other_target.then(|| s.add_real_card(P1, "Hill Giant", Zone::Battlefield, db));
    let malcolm = s.add_real_card(P0, "Malcolm, Alluring Scoundrel", Zone::Battlefield, db);
    s.with_counter(malcolm, CounterType::Generic("chorus".into()), 3);
    let feed = s.add_real_card(P0, FEED, Zone::Hand, db);
    let guide = s.add_real_card(P0, GUIDE, Zone::Hand, db);
    let drawn = s.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    let mut r = s.build();
    engine::game::rehydrate_game_from_card_db(r.state_mut(), db);

    // CR 106.4: mana floated in response to the trigger lasts through its
    // resolution. Mana floated before combat has already emptied.
    let mut funded = GameRunner::from_state(r.state().clone());
    attack(&mut funded, malcolm);
    exile_guide(&mut funded, guide);
    resolve_discard(&mut funded, malcolm, 3, drawn, Some(feed));
    assert_eq!(funded.state().players[0].mana_pool.total(), 1);
    resolve_taxed_feed(&mut funded, malcolm, feed, thalia, other, None);

    exile_guide(&mut r, guide);
    attack(&mut r, malcolm);
    resolve_discard(&mut r, malcolm, 3, drawn, Some(feed));
    assert!(r.state().players[0].mana_pool.is_empty());
    assert_eq!(r.state().objects[&guide].zone, Zone::Exile);
    assert_eq!(r.state().objects[&feed].zone, Zone::Graveyard);
    assert_eq!(r.state().objects[&thalia].zone, Zone::Battlefield);
    // CR 608.2d + CR 118.3: without a way to pay, no cast can be offered.
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { player: P0 }),
        "unpayable Feed must not be offered, got {:?}",
        r.state().waiting_for
    );
    assert!(r.state().pending_cast.is_none());
    assert_finished(&r, 20);
}

#[test]
fn thalia_tax_can_be_paid_by_auto_tapping_an_island() {
    let mut s = GameScenario::new();
    let db = shared_card_db().unwrap();
    let thalia = s.add_real_card(P1, THALIA, Zone::Battlefield, db);
    let island = s.add_real_card(P0, "Island", Zone::Battlefield, db);
    let (mut r, malcolm, feed) = combat_discard(s, 3, FEED, Some("Grizzly Bears"));
    assert!(r.state().players[0].mana_pool.is_empty());
    assert!(!r.state().objects[&island].tapped);
    resolve_taxed_feed(&mut r, malcolm, feed, thalia, None, None);
    assert!(r.state().objects[&island].tapped);
}

#[test]
fn thalia_tax_can_be_paid_manually_with_phyrexian_altar() {
    let mut s = GameScenario::new();
    let db = shared_card_db().unwrap();
    let thalia = s.add_real_card(P1, THALIA, Zone::Battlefield, db);
    let other = s.add_real_card(P1, "Hill Giant", Zone::Battlefield, db);
    let altar = s.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let (mut r, malcolm, feed) = combat_discard(s, 3, FEED, Some("Island"));
    assert!(r.state().players[0].mana_pool.is_empty());
    resolve_taxed_feed(
        &mut r,
        malcolm,
        feed,
        thalia,
        Some(other),
        Some((altar, bears)),
    );
    assert_eq!(r.state().objects[&malcolm].zone, Zone::Battlefield);
}

#[test]
fn village_rites_cannot_share_malcolm_with_ashnods_altar() {
    check_sacrifice_draw("Village Rites", 1, 2, Funding::None);
}

#[test]
fn village_rites_with_another_creature_pays_through_ashnods_altar() {
    check_sacrifice_draw("Village Rites", 1, 2, Funding::ExtraCreature);
}

#[test]
fn village_rites_with_an_island_pays_without_ashnods_altar() {
    check_sacrifice_draw("Village Rites", 1, 2, Funding::Island);
}

#[test]
fn bankrupt_in_blood_cannot_share_either_creature_with_ashnods_altar() {
    check_sacrifice_draw("Bankrupt in Blood", 2, 3, Funding::None);
}

// Controls: the two funded Bankrupt in Blood cases below and
// gaeas_balance_can_tap_one_of_the_five_lands_it_must_sacrifice already passed
// on bdd92a4218, before a forced set was reserved. Only the unfunded
// two-creature case above failed there.
#[test]
fn bankrupt_in_blood_with_an_island_pays_without_ashnods_altar() {
    check_sacrifice_draw("Bankrupt in Blood", 2, 3, Funding::Island);
}

#[test]
fn bankrupt_in_blood_with_a_third_creature_pays_through_ashnods_altar() {
    check_sacrifice_draw("Bankrupt in Blood", 2, 3, Funding::ExtraCreature);
}

enum Funding {
    None,
    ExtraCreature,
    Island,
}

// CR 118.9d + CR 601.2f: the spell still needs its sacrifices and Thalia's {1}.
// CR 118.10: a single creature cannot pay both the spell and the mana ability.
fn check_sacrifice_draw(name: &str, sacrifices: usize, draw_count: usize, funding: Funding) {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let malcolm = s.add_real_card(P0, "Malcolm, Alluring Scoundrel", Zone::Battlefield, db);
    s.with_counter(malcolm, CounterType::Generic("chorus".into()), 3);
    let altar = s.add_real_card(P0, "Ashnod's Altar", Zone::Battlefield, db);
    let thalia = s.add_real_card(P1, THALIA, Zone::Battlefield, db);
    let mut selected = vec![malcolm];
    selected.extend(
        (1..sacrifices).map(|_| s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db)),
    );
    let spare = matches!(funding, Funding::ExtraCreature)
        .then(|| s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db));
    let island = matches!(funding, Funding::Island)
        .then(|| s.add_real_card(P0, "Island", Zone::Battlefield, db));
    let card = s.add_real_card(P0, name, Zone::Hand, db);
    let drawn = s.add_real_card(P0, FEED, Zone::Library, db);
    let draws: Vec<_> = (0..draw_count)
        .map(|_| s.add_real_card(P0, "Swamp", Zone::Library, db))
        .collect();
    let mut r = s.build();
    engine::game::rehydrate_game_from_card_db(r.state_mut(), db);
    attack(&mut r, malcolm);
    resolve_discard(&mut r, malcolm, 3, drawn, Some(card));
    let state = r.state();
    assert_eq!(state.objects[&card].zone, Zone::Graveyard);
    for id in selected.iter().copied().chain([altar, thalia]) {
        assert_eq!(state.objects[&id].zone, Zone::Battlefield);
    }
    assert!(state.players[0].mana_pool.is_empty());
    assert_eq!(state.players[0].hand.len(), 1);
    assert_eq!(state.players[0].library.len(), draw_count);

    // CR 608.2d: the impossible cast should not be offered.
    if matches!(funding, Funding::None) {
        assert!(
            !matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. }),
            "no creature left to pay for the Altar alongside {name}"
        );
        assert!(state.pending_cast.is_none());
        assert_finished(&r, 20);
        return;
    }
    answer_cast(&mut r, malcolm, true);
    let WaitingFor::PayCost {
        player: P0,
        kind: PayCostKind::Sacrifice,
        choices,
        count,
        min_count,
        resume: CostResume::SpellCost { spell, .. },
    } = &r.state().waiting_for
    else {
        panic!("expected {name} sacrifice, got {:?}", r.state().waiting_for);
    };
    assert_eq!(spell.object_id, card);
    assert_eq!(spell.cost, ManaCost::generic(1));
    assert_eq!((*count, *min_count), (sacrifices, sacrifices));
    assert!(selected.iter().all(|id| choices.contains(id)));
    assert_eq!(choices.len(), sacrifices + usize::from(spare.is_some()));
    if let Some(id) = spare {
        assert!(choices.contains(&id));
    }
    r.act(GameAction::SelectCards {
        cards: selected.clone(),
    })
    .unwrap();
    if let Some(extra) = spare {
        // CR 601.2g + CR 605.3a: the Altar must use the other creature.
        let state = r.state();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ManaPayment {
                player: P0,
                convoke_mode: None
            }
        ));
        let pending = state.pending_cast.as_ref().unwrap();
        assert_eq!(pending.object_id, card);
        let reserved = &pending.deferred_sacrificed_permanents;
        assert_eq!(reserved.len(), sacrifices);
        for id in &selected {
            assert!(reserved
                .iter()
                .any(|entry| entry.selected_object() == Some(*id)));
        }
        for id in &selected {
            assert_eq!(state.objects[id].zone, Zone::Battlefield);
        }
        let activate = GameAction::ActivateAbility {
            source_id: altar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        };
        assert!(engine::ai_support::legal_actions(state).contains(&activate));
        r.act(activate).unwrap();
        assert!(matches!(&r.state().waiting_for, WaitingFor::PayCost {
            player: P0, kind: PayCostKind::Sacrifice, count: 1, choices,
            resume: CostResume::ManaAbility { .. }, ..
        } if choices.as_slice() == [extra]));
        r.act(GameAction::SelectCards { cards: vec![extra] })
            .unwrap();
        let state = r.state();
        assert_eq!(state.objects[&extra].zone, Zone::Graveyard);
        for id in &selected {
            assert_eq!(state.objects[id].zone, Zone::Battlefield);
        }
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ManaPayment {
                player: P0,
                convoke_mode: None
            }
        ));
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Colorless),
            2
        );
        r.act(GameAction::PassPriority).unwrap();
        assert_eq!(
            r.state().players[0]
                .mana_pool
                .count_color(ManaType::Colorless),
            1
        );
    }
    let state = r.state();
    if let Some(island) = island {
        assert!(state.objects[&island].tapped);
        assert!(state.players[0].mana_pool.is_empty());
    }
    // CR 601.2h + CR 701.21a: the spell's own sacrifice has now been paid.
    for id in &selected {
        assert_eq!(state.objects[id].zone, Zone::Graveyard);
    }
    assert_eq!(state.objects[&card].cast_from_zone, Some(Zone::Graveyard));
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(state.stack.len(), 1);
    let spell = &state.stack[0];
    assert_eq!((spell.id, spell.controller), (card, P0));
    assert!(matches!(
        spell.kind,
        StackEntryKind::Spell {
            actual_mana_spent: 1,
            ..
        }
    ));
    assert_eq!(state.players[0].hand.len(), 1);
    r.resolve_top();

    // CR 121.2: all remaining library cards are drawn on resolution.
    let state = r.state();
    assert_eq!(state.objects[&card].zone, Zone::Graveyard);
    assert_eq!(state.players[0].hand.len(), draw_count + 1);
    assert!(state.players[0].library.is_empty());
    for id in draws.into_iter().chain([drawn]) {
        assert!(state.players[0].hand.contains(&id));
    }
    assert_finished(&r, 20);
}

// CR 601.2g + CR 601.2h: an Island can tap for Thalia before it is sacrificed.
// Control: this already passed on bdd92a4218, before a forced set was reserved.
#[test]
fn gaeas_balance_can_tap_one_of_the_five_lands_it_must_sacrifice() {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let malcolm = s.add_real_card(P0, "Malcolm, Alluring Scoundrel", Zone::Battlefield, db);
    s.with_counter(malcolm, CounterType::Generic("chorus".into()), 3);
    s.add_real_card(P1, THALIA, Zone::Battlefield, db);
    let lands: Vec<_> = (0..5)
        .map(|_| s.add_real_card(P0, "Island", Zone::Battlefield, db))
        .collect();
    let balance = s.add_real_card(P0, "Gaea's Balance", Zone::Hand, db);
    let drawn = s.add_real_card(P0, FEED, Zone::Library, db);
    let forest = s.add_real_card(P0, "Forest", Zone::Library, db);
    let mut r = s.build();
    engine::game::rehydrate_game_from_card_db(r.state_mut(), db);
    attack(&mut r, malcolm);
    resolve_discard(&mut r, malcolm, 3, drawn, Some(balance));
    assert!(lands.iter().all(|id| !r.state().objects[id].tapped));
    assert!(r.state().players[0].mana_pool.is_empty());
    answer_cast(&mut r, malcolm, true);
    assert!(matches!(&r.state().waiting_for, WaitingFor::PayCost {
        player: P0, kind: PayCostKind::Sacrifice, choices, count: 5, min_count: 5, ..
    } if choices.len() == 5 && lands.iter().all(|id| choices.contains(id))));
    let result = r
        .act(GameAction::SelectCards {
            cards: lands.clone(),
        })
        .unwrap();
    let taps: Vec<_> = result
        .events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            GameEvent::TappedForMana { source_id, .. } if lands.contains(source_id) => {
                Some((index, *source_id))
            }
            _ => None,
        })
        .collect();
    assert_eq!(taps.len(), 1, "{:?}", result.events);
    let (index, tapped) = taps[0];
    assert!(result.events[index + 1..]
        .iter()
        .any(|event| matches!(event,
        GameEvent::PermanentSacrificed { object_id, .. } if *object_id == tapped)));
    assert!(lands
        .iter()
        .all(|id| r.state().objects[id].zone == Zone::Graveyard));
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].id, balance);
    assert!(matches!(
        r.state().stack[0].kind,
        StackEntryKind::Spell {
            actual_mana_spent: 1,
            ..
        }
    ));
    r.resolve_top();
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::SearchChoice { cards, .. } if cards.contains(&forest))
    );
    r.act(GameAction::SelectCards {
        cards: vec![forest],
    })
    .unwrap();
    assert_eq!(r.state().objects[&forest].zone, Zone::Battlefield);
    assert_eq!(r.state().objects[&balance].zone, Zone::Graveyard);
    assert_finished(&r, 20);
}

const BANKRUPT: &str = "Bankrupt in Blood";
const FUMES: &str = "Necrotic Fumes";
const CHIEFTAIN: &str = "Goblin Chieftain";

struct TaxedDiscard {
    r: GameRunner,
    malcolm: ObjectId,
    spell: ObjectId,
    kept: ObjectId,
}

impl TaxedDiscard {
    // CR 118.9d + CR 601.2f: Malcolm waives the mana cost of `spell`, but P1's
    // taxes in `s` still apply. The other card is Feed or, `with_guide`, the
    // Guide, so the player's hand can make mana.
    fn new(mut s: GameScenario, spell: &str, with_guide: bool) -> Self {
        let db = shared_card_db().unwrap();
        s.at_phase(Phase::PreCombatMain);
        let malcolm = s.add_real_card(P0, "Malcolm, Alluring Scoundrel", Zone::Battlefield, db);
        s.with_counter(malcolm, CounterType::Generic("chorus".into()), 3);
        let (kept, kept_zone, spell_zone) = if with_guide {
            (GUIDE, Zone::Hand, Zone::Library)
        } else {
            (FEED, Zone::Library, Zone::Hand)
        };
        let kept = s.add_real_card(P0, kept, kept_zone, db);
        let spell = s.add_real_card(P0, spell, spell_zone, db);
        for _ in 0..3 {
            s.add_real_card(P0, "Swamp", Zone::Library, db);
        }
        let mut r = s.build();
        engine::game::rehydrate_game_from_card_db(r.state_mut(), db);
        attack(&mut r, malcolm);
        let board = r.state().battlefield.clone();
        resolve_discard(&mut r, malcolm, 3, kept, Some(spell));
        let state = r.state();
        assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
        assert_eq!(state.battlefield, board);
        assert!(state.players[0].mana_pool.is_empty());
        assert_eq!(state.players[0].hand.len(), 1);
        assert_eq!(state.players[0].library.len(), 3);
        Self {
            r,
            malcolm,
            spell,
            kept,
        }
    }

    // CR 608.2d: the impossible cast should not be offered.
    fn assert_not_offered(&self) {
        let state = self.r.state();
        assert!(
            !matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. }),
            "the additional cost and the tax can't both be paid"
        );
        assert!(state.pending_cast.is_none());
        assert_finished(&self.r, 20);
    }

    // CR 118.10: Malcolm and the last of `others` pay for the spell, so only
    // the rest can still be sacrificed for mana.
    fn sacrifice_malcolm_and_last(&mut self, others: &[ObjectId], tax: u32) {
        answer_cast(&mut self.r, self.malcolm, true);
        let WaitingFor::PayCost {
            player: P0,
            kind: PayCostKind::Sacrifice,
            choices,
            count: 2,
            min_count: 2,
            resume: CostResume::SpellCost { spell, .. },
        } = &self.r.state().waiting_for
        else {
            panic!(
                "expected two sacrifices, got {:?}",
                self.r.state().waiting_for
            );
        };
        assert_eq!(spell.object_id, self.spell);
        assert_eq!(spell.cost, ManaCost::generic(tax));
        assert_eq!(choices.len(), others.len() + 1);
        assert!(choices.contains(&self.malcolm) && others.iter().all(|id| choices.contains(id)));
        self.r
            .act(GameAction::SelectCards {
                cards: vec![self.malcolm, others[others.len() - 1]],
            })
            .unwrap();
    }

    // CR 601.2g: activate a mana ability during the payment.
    fn activate(&mut self, source_id: ObjectId, ability_index: usize) {
        assert!(
            matches!(
                self.r.state().waiting_for,
                WaitingFor::ManaPayment {
                    player: P0,
                    convoke_mode: None
                }
            ),
            "expected the mana payment, got {:?}",
            self.r.state().waiting_for
        );
        self.r
            .act(GameAction::ActivateAbility {
                source_id,
                ability_index,
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap();
    }

    fn finish_payment(&mut self) {
        self.r.act(GameAction::PassPriority).unwrap();
    }

    fn assert_zones(&self, ids: &[ObjectId], zone: Zone) {
        for id in ids {
            let object = &self.r.state().objects[id];
            assert_eq!(object.zone, zone, "{}", object.name);
        }
    }

    fn assert_cast_for(&self, spent: u32) {
        let state = self.r.state();
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
            "unexpected prompt: {:?}",
            state.waiting_for
        );
        assert_eq!(state.stack.len(), 1);
        assert_eq!(state.stack[0].id, self.spell);
        assert!(
            matches!(&state.stack[0].kind, StackEntryKind::Spell { actual_mana_spent, .. }
                if *actual_mana_spent == spent)
        );
        assert!(state.players[0].mana_pool.is_empty());
    }

    fn assert_draws_three(&mut self, hand_size: usize) {
        self.r.resolve_top();
        let player = &self.r.state().players[0];
        assert_eq!(player.hand.len(), hand_size);
        assert!(player.library.is_empty());
        self.assert_zones(&[self.spell], Zone::Graveyard);
        assert_finished(&self.r, 20);
    }

    // CR 601.2c: Thalia is chosen before the cost, whose only candidate is Malcolm.
    fn target_thalia_before_exiling_malcolm(&mut self, thalia: ObjectId) {
        answer_cast(&mut self.r, self.malcolm, true);
        let choose = target_thalia(&self.r, self.spell, thalia, self.malcolm);
        self.r.act(choose).unwrap();
    }

    fn exile_malcolm_and_resolve(&mut self, thalia: ObjectId) {
        assert!(
            matches!(&self.r.state().waiting_for, WaitingFor::PayCost {
                player: P0, kind: PayCostKind::ExilePermanent { .. }, choices,
                count: 1, min_count: 1, ..
            } if choices.as_slice() == [self.malcolm]),
            "expected Malcolm's exile, got {:?}",
            self.r.state().waiting_for
        );
        self.r
            .act(GameAction::SelectCards {
                cards: vec![self.malcolm],
            })
            .unwrap();
        self.assert_cast_for(1);
        self.assert_zones(&[self.malcolm], Zone::Exile);
        self.r.resolve_top();
        self.assert_zones(&[thalia], Zone::Exile);
        self.assert_zones(&[self.spell], Zone::Graveyard);
        assert_finished(&self.r, 20);
    }
}

// Bankrupt in Blood costs {2} more against the Statue.
fn statue_and_two_pets(s: &mut GameScenario) -> [ObjectId; 2] {
    let db = shared_card_db().unwrap();
    s.add_real_card(P1, "God-Pharaoh's Statue", Zone::Battlefield, db);
    [(); 2].map(|()| s.add_real_card(P0, "Blood Pet", Zone::Battlefield, db))
}

#[test]
fn bankrupt_in_blood_cannot_count_a_blood_pet_for_both_costs() {
    let mut s = GameScenario::new();
    statue_and_two_pets(&mut s);
    TaxedDiscard::new(s, BANKRUPT, false).assert_not_offered();
}

// Control: counting candidates already offered this cast.
#[test]
fn bankrupt_in_blood_with_an_island_and_blood_pets_draws_three() {
    let mut s = GameScenario::new();
    let pets = statue_and_two_pets(&mut s);
    let island = s.add_real_card(P0, "Island", Zone::Battlefield, shared_card_db().unwrap());
    let mut cast = TaxedDiscard::new(s, BANKRUPT, false);
    cast.sacrifice_malcolm_and_last(&pets, 2);
    cast.assert_cast_for(2);
    assert!(cast.r.state().objects[&island].tapped);
    cast.assert_zones(&[pets[0], pets[1], cast.malcolm], Zone::Graveyard);
    cast.assert_draws_three(4);
}

#[test]
fn bankrupt_in_blood_can_be_paid_with_simian_spirit_guide() {
    let mut s = GameScenario::new();
    let pets = statue_and_two_pets(&mut s);
    let mut cast = TaxedDiscard::new(s, BANKRUPT, true);
    let guide = cast.kept;
    cast.sacrifice_malcolm_and_last(&pets, 2);
    cast.activate(guide, 0);
    cast.activate(pets[0], 0);
    cast.finish_payment();
    cast.assert_cast_for(2);
    cast.assert_zones(&[guide], Zone::Exile);
    cast.assert_zones(&[pets[0], pets[1], cast.malcolm], Zone::Graveyard);
    cast.assert_draws_three(3);
}

#[test]
fn bankrupt_in_blood_can_be_paid_with_two_pentad_prism_counters() {
    let db = shared_card_db().unwrap();
    let charge = CounterType::Generic("charge".into());
    let mut s = GameScenario::new();
    let pets = statue_and_two_pets(&mut s);
    s.add_real_card(P1, THALIA, Zone::Battlefield, db);
    let prism = s.add_real_card(P0, "Pentad Prism", Zone::Battlefield, db);
    s.with_counter(prism, charge.clone(), 2);
    let mut cast = TaxedDiscard::new(s, BANKRUPT, false);
    cast.sacrifice_malcolm_and_last(&pets, 3);
    for _ in 0..2 {
        cast.activate(prism, 0);
        cast.r
            .act(GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Black),
                count: 1,
            })
            .unwrap();
    }
    cast.activate(pets[0], 0);
    cast.finish_payment();
    cast.assert_cast_for(3);
    let left = cast.r.state().objects[&prism]
        .counters(Reader::Outside)
        .get(&charge)
        .copied()
        .unwrap_or(0);
    assert_eq!(left, 0);
    cast.assert_zones(&[pets[0], pets[1], cast.malcolm], Zone::Graveyard);
    cast.assert_draws_three(4);
}

// CR 601.2g: the Pet sacrificed for {B} is then the card the Nest exiles.
#[test]
fn bankrupt_in_blood_can_be_paid_with_titans_nest() {
    let mut s = GameScenario::new();
    let pets = statue_and_two_pets(&mut s);
    let nest = s.add_real_card(
        P0,
        "Titans' Nest",
        Zone::Battlefield,
        shared_card_db().unwrap(),
    );
    let mut cast = TaxedDiscard::new(s, BANKRUPT, false);
    let graveyard = &cast.r.state().players[0].graveyard;
    assert!(graveyard.len() == 1 && graveyard.contains(&cast.spell));
    cast.sacrifice_malcolm_and_last(&pets, 2);
    cast.activate(pets[0], 0);
    cast.activate(nest, 0);
    assert!(
        matches!(&cast.r.state().waiting_for, WaitingFor::PayCost {
            player: P0, kind: PayCostKind::ExileFromManaZone { zone: Zone::Graveyard },
            choices, count: 1, ..
        } if choices.contains(&pets[0])),
        "expected the Nest's exile, got {:?}",
        cast.r.state().waiting_for
    );
    cast.r
        .act(GameAction::SelectCards {
            cards: vec![pets[0]],
        })
        .unwrap();
    cast.finish_payment();
    cast.assert_cast_for(2);
    cast.assert_zones(&[pets[0]], Zone::Exile);
    cast.assert_zones(&[pets[1], cast.malcolm], Zone::Graveyard);
    cast.assert_draws_three(4);
}

#[test]
fn bankrupt_in_blood_can_be_paid_with_crystal_vein() {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new();
    let pets = statue_and_two_pets(&mut s);
    s.add_real_card(P1, THALIA, Zone::Battlefield, db);
    let vein = s.add_real_card(P0, "Crystal Vein", Zone::Battlefield, db);
    let mut cast = TaxedDiscard::new(s, BANKRUPT, false);
    cast.sacrifice_malcolm_and_last(&pets, 3);
    // "{T}, Sacrifice this land: Add {C}{C}."
    cast.activate(vein, 1);
    cast.activate(pets[0], 0);
    cast.finish_payment();
    cast.assert_cast_for(3);
    cast.assert_zones(&[vein, pets[0], pets[1], cast.malcolm], Zone::Graveyard);
    cast.assert_draws_three(4);
}

fn altar_against_thalia(s: &mut GameScenario) -> ObjectId {
    let db = shared_card_db().unwrap();
    s.add_real_card(P0, "Ashnod's Altar", Zone::Battlefield, db);
    s.add_real_card(P1, THALIA, Zone::Battlefield, db)
}

// CR 118.10: Malcolm and Goblin Chieftain are both sacrificed for the spell, so
// the Altar has nothing left to pay Thalia's {1} with.
#[test]
fn bankrupt_in_blood_cannot_share_goblin_chieftain_with_ashnods_altar() {
    let mut s = GameScenario::new();
    altar_against_thalia(&mut s);
    s.add_real_card(P0, CHIEFTAIN, Zone::Battlefield, shared_card_db().unwrap());
    TaxedDiscard::new(s, BANKRUPT, false).assert_not_offered();
}

#[test]
fn bankrupt_in_blood_with_an_island_sacrifices_goblin_chieftain() {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new();
    altar_against_thalia(&mut s);
    let chieftain = s.add_real_card(P0, CHIEFTAIN, Zone::Battlefield, db);
    let island = s.add_real_card(P0, "Island", Zone::Battlefield, db);
    let mut cast = TaxedDiscard::new(s, BANKRUPT, false);
    cast.sacrifice_malcolm_and_last(&[chieftain], 1);
    cast.assert_cast_for(1);
    assert!(cast.r.state().objects[&island].tapped);
    cast.assert_zones(&[chieftain, cast.malcolm], Zone::Graveyard);
    cast.assert_draws_three(4);
}

// CR 118.10: Malcolm can't be both exiled for the spell and sacrificed for mana.
#[test]
fn necrotic_fumes_cannot_share_malcolm_with_ashnods_altar() {
    let mut s = GameScenario::new();
    altar_against_thalia(&mut s);
    TaxedDiscard::new(s, FUMES, false).assert_not_offered();
}

#[test]
fn necrotic_fumes_with_an_island_exiles_malcolm_and_thalia() {
    let mut s = GameScenario::new();
    let thalia = altar_against_thalia(&mut s);
    let island = s.add_real_card(P0, "Island", Zone::Battlefield, shared_card_db().unwrap());
    let mut cast = TaxedDiscard::new(s, FUMES, false);
    cast.target_thalia_before_exiling_malcolm(thalia);
    cast.exile_malcolm_and_resolve(thalia);
    assert!(cast.r.state().objects[&island].tapped);
}

// CR 601.2g: exile the Guide for Thalia's {1} before exiling Malcolm.
#[test]
fn necrotic_fumes_stays_offered_with_simian_spirit_guide() {
    let mut s = GameScenario::new();
    let thalia = altar_against_thalia(&mut s);
    let mut cast = TaxedDiscard::new(s, FUMES, true);
    cast.target_thalia_before_exiling_malcolm(thalia);
    cast.assert_zones(&[cast.malcolm], Zone::Battlefield);
    cast.activate(cast.kept, 0);
    cast.assert_zones(&[cast.kept], Zone::Exile);
    cast.finish_payment();
    cast.exile_malcolm_and_resolve(thalia);
}

// Malcolm is tapped from attacking and can't be tapped for Shared Discovery.
fn shared_discovery(bears: usize) -> (TaxedDiscard, Vec<ObjectId>, ObjectId) {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new();
    s.add_real_card(P1, THALIA, Zone::Battlefield, db);
    let bears: Vec<_> = (0..bears)
        .map(|_| s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db))
        .collect();
    let elves = s.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
    let cast = TaxedDiscard::new(s, "Shared Discovery", false);
    let objects = &cast.r.state().objects;
    assert!(objects[&cast.malcolm].tapped);
    assert!(!objects[&elves].tapped && bears.iter().all(|id| !objects[id].tapped));
    (cast, bears, elves)
}

// CR 118.3: the Elves can't tap both for {G} and as the fourth creature.
#[test]
fn shared_discovery_cannot_tap_llanowar_elves_twice() {
    shared_discovery(3).0.assert_not_offered();
}

#[test]
fn shared_discovery_with_a_fourth_grizzly_bears_draws_three() {
    let (mut cast, bears, elves) = shared_discovery(4);
    answer_cast(&mut cast.r, cast.malcolm, true);
    assert!(
        matches!(&cast.r.state().waiting_for, WaitingFor::PayCost {
            player: P0,
            kind: PayCostKind::TapCreatures {
                mode: TapCreaturesSelectionMode::Fixed,
                direction: TapStateChange::Tap,
            },
            choices, count: 4, min_count: 4, ..
        } if choices.len() == 5 && choices.contains(&elves)),
        "expected four creatures to tap, got {:?}",
        cast.r.state().waiting_for
    );
    cast.r
        .act(GameAction::SelectCards {
            cards: bears.clone(),
        })
        .unwrap();
    cast.assert_cast_for(1);
    let objects = &cast.r.state().objects;
    assert!(objects[&elves].tapped && bears.iter().all(|id| objects[id].tapped));
    cast.assert_draws_three(4);
}

// CR 601.2g + CR 601.2h: the Elves can tap for Thalia's {1} before
// they are exiled. The Altar would leave no creature to exile.
#[test]
fn necrotic_fumes_copy_can_tap_the_creature_it_exiles() {
    let db = shared_card_db().unwrap();
    for (name, tapped, castable) in [
        ("Llanowar Elves", false, true),
        ("Llanowar Elves", true, false),
        (CHIEFTAIN, false, false),
    ] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let thalia = altar_against_thalia(&mut s);
        let creature = s.add_real_card(P0, name, Zone::Battlefield, db);
        let mastery = s.add_real_card(P0, "Mizzix's Mastery", Zone::Hand, db);
        let fumes = s.add_real_card(P0, FUMES, Zone::Graveyard, db);
        let red = ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]);
        s.with_mana_pool(P0, vec![red; 5]);
        let mut r = s.build();
        engine::game::rehydrate_game_from_card_db(r.state_mut(), db);
        r.state_mut().objects.get_mut(&creature).unwrap().tapped = tapped;
        r.cast(mastery).target_object(fumes).commit();
        r.resolve_top();
        let state = r.state();
        assert!(
            matches!(&state.waiting_for, WaitingFor::ChooseFromZoneChoice { cards, .. }
                if cards.as_slice() == [fumes]),
            "expected the copy choice, got {:?}",
            state.waiting_for
        );
        assert!(state.players[0].mana_pool.is_empty());
        assert_eq!(state.objects[&creature].tapped, tapped);

        r.act(GameAction::SelectCards { cards: vec![fumes] })
            .unwrap();
        let state = r.state();
        if !castable {
            assert!(
                matches!(state.waiting_for, WaitingFor::Priority { .. }),
                "unexpected prompt with {name}: {:?}",
                state.waiting_for
            );
            assert!(state.pending_cast.is_none());
            assert!(!state.objects.values().any(|object| object.is_copy));
            continue;
        }
        let WaitingFor::TargetSelection {
            player: P0,
            pending_cast,
            target_slots,
            ..
        } = &state.waiting_for
        else {
            panic!("expected the copy's target, got {:?}", state.waiting_for);
        };
        assert!(state.objects[&pending_cast.object_id].is_copy);
        assert_eq!(pending_cast.cost, ManaCost::generic(1));
        assert!(target_slots[0]
            .legal_targets
            .contains(&TargetRef::Object(thalia)));
        let copy = pending_cast.object_id;
        let choose = target_thalia(&r, copy, thalia, creature);
        r.act(choose).unwrap();
        assert!(matches!(&r.state().waiting_for, WaitingFor::PayCost {
            player: P0, kind: PayCostKind::ExilePermanent { .. }, choices,
            count: 1, min_count: 1, ..
        } if choices.as_slice() == [creature]));
        assert!(r.state().objects[&creature].tapped);
        r.act(GameAction::SelectCards {
            cards: vec![creature],
        })
        .unwrap();
        let state = r.state();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert_eq!(state.objects[&creature].zone, Zone::Exile);
        assert_eq!(state.stack.len(), 1);
        assert_eq!(state.stack[0].id, copy);
        assert!(matches!(
            state.stack[0].kind,
            StackEntryKind::Spell {
                actual_mana_spent: 1,
                ..
            }
        ));
        assert!(state.players[0].mana_pool.is_empty());
        r.resolve_top();
        assert_eq!(r.state().objects[&thalia].zone, Zone::Exile);
        assert!(r.state().stack.is_empty());
        assert!(r.state().resolution_stack.is_empty());
    }
}

const PLAY: &str = "Play of the Game";

// CR 118.9d + CR 702.132a: Assist applies to the locked generic cost,
// here just Thalia's increase. Choosing a helper is optional.
fn resolve_taxed_play(
    r: &mut GameRunner,
    malcolm: ObjectId,
    play: ObjectId,
    thalia: ObjectId,
    helper: Option<engine::types::player::PlayerId>,
) {
    assert_eq!(r.state().objects[&play].zone, Zone::Graveyard);
    answer_cast(r, malcolm, true);
    assert!(
        matches!(
            &r.state().waiting_for,
            WaitingFor::AssistChoosePlayer {
                player: P0, candidates, max_generic: 1, convoke_mode: None
            } if candidates == &[P1]
        ),
        "expected Assist for the tax, got {:?}",
        r.state().waiting_for
    );
    let pending = r.state().pending_cast.as_ref().unwrap();
    assert_eq!(pending.object_id, play);
    assert_eq!(pending.cost, ManaCost::generic(1));
    r.act(GameAction::ChooseAssistPlayer { player: helper })
        .unwrap();
    if let Some(chosen) = helper {
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::AssistPayment {
                caster: P0, chosen: player, max_generic: 1, convoke_mode: None
            } if player == chosen
        ));
        r.act(GameAction::CommitAssistPayment { generic: 1 })
            .unwrap();
    }
    let state = r.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
        "unexpected prompt: {:?}",
        state.waiting_for
    );
    assert_eq!(state.stack.len(), 1);
    assert_eq!((state.stack[0].id, state.stack[0].controller), (play, P0));
    assert_eq!(state.objects[&play].zone, Zone::Stack);
    assert_eq!(state.objects[&play].cast_from_zone, Some(Zone::Graveyard));
    assert!(state.players.iter().all(|p| p.mana_pool.is_empty()));
    r.resolve_top();
    assert_eq!(r.state().objects[&play].zone, Zone::Graveyard);
    assert_eq!(r.state().objects[&malcolm].zone, Zone::Exile);
    assert_eq!(r.state().objects[&thalia].zone, Zone::Exile);
    assert!(r.state().pending_cast.is_none());
    assert_finished(r, 20);
}

#[test]
fn assist_can_cover_thalias_tax_with_only_the_opponents_island() {
    let mut s = GameScenario::new();
    let db = shared_card_db().unwrap();
    let thalia = s.add_real_card(P1, THALIA, Zone::Battlefield, db);
    let island = s.add_real_card(P1, "Island", Zone::Battlefield, db);
    let (mut r, malcolm, play) = combat_discard(s, 3, PLAY, Some("Grizzly Bears"));
    assert!(r.state().players.iter().all(|p| p.mana_pool.is_empty()));
    assert!(!r.state().objects[&island].tapped);
    resolve_taxed_play(&mut r, malcolm, play, thalia, Some(P1));
    assert_eq!(r.state().objects[&island].zone, Zone::Battlefield);
    assert!(r.state().objects[&island].tapped);
}

#[test]
fn assist_can_be_declined_when_the_caster_can_pay_but_cannot_waive_the_tax() {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let thalia = s.add_real_card(P1, THALIA, Zone::Battlefield, db);
    let malcolm = s.add_real_card(P0, "Malcolm, Alluring Scoundrel", Zone::Battlefield, db);
    s.with_counter(malcolm, CounterType::Generic("chorus".into()), 3);
    let play = s.add_real_card(P0, PLAY, Zone::Hand, db);
    let guide = s.add_real_card(P0, GUIDE, Zone::Hand, db);
    let drawn = s.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    let mut r = s.build();
    engine::game::rehydrate_game_from_card_db(r.state_mut(), db);

    // CR 106.4 + CR 608.2d: floating mana before combat leaves neither
    // player able to pay at discard. The missing offer alone is a control.
    let mut unfunded = GameRunner::from_state(r.state().clone());
    exile_guide(&mut unfunded, guide);
    attack(&mut unfunded, malcolm);
    resolve_discard(&mut unfunded, malcolm, 3, drawn, Some(play));
    assert!(unfunded
        .state()
        .players
        .iter()
        .all(|p| p.mana_pool.is_empty()));
    assert_eq!(unfunded.state().objects[&play].zone, Zone::Graveyard);
    assert!(unfunded.state().pending_cast.is_none());
    assert_finished(&unfunded, 20);

    attack(&mut r, malcolm);
    exile_guide(&mut r, guide);
    resolve_discard(&mut r, malcolm, 3, drawn, Some(play));
    assert_eq!(r.state().players[0].mana_pool.total(), 1);
    resolve_taxed_play(&mut r, malcolm, play, thalia, None);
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
