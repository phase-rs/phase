use super::graveyard_return::{definition, finished, funds};
use super::repeatable::transport::{
    returns::{activate, choose, next_main, play, resolve, setup},
    suspend::{begin_activation, last_upkeep, start_upkeep, suspend},
};
use super::*;
use engine::game::derived_views::derive_filtered_views;
use engine::game::object_reads::Reader;
use engine::types::ability::{CardPlayMode, CastFromZoneDriver, ChosenAttribute, QuantityExpr};
use engine::types::counter::CounterType;

const VISION: &str = "Ancestral Vision";
const BLOOM: &str = "Lotus Bloom";
const BEARS: &str = "Grizzly Bears";

fn named(r: &GameRunner, id: ObjectId, viewer: PlayerId) -> Value {
    let WaitingFor::OptionalEffectChoice {
        player,
        source_id,
        decision_subject_id,
        may_trigger_key,
        ..
    } = &r.state().waiting_for
    else {
        panic!("{:?}", r.state().waiting_for)
    };
    let object = &r.state().objects[&id];
    let offer = r.state().active_optional_effect_frame().unwrap();
    assert_eq!(
        (*player, *source_id, *decision_subject_id),
        (offer.ability.controller, id, Some(id))
    );
    assert_eq!(authorized_submitters(r.state()), [viewer]);
    let v = choice(r, viewer);
    let card = json!({"object_id":id,"name":object.name});
    assert_eq!(v["source"], card);
    assert_eq!(
        v["question"],
        json!({"type":"CastWithoutPaying","card":card})
    );
    assert_eq!(v.get("default_answer"), Some(&Value::Null));
    steps(&v, None, None);
    let outcomes = ["Accept", "Decline"].map(|answer| json!({
        "answer":{"type":answer},"tone":"neutral",
        "label":{"type":"CastWithoutPaying","answer":{"type":answer}},
        "remembered_label":may_trigger_key.as_ref().map(|_|json!({"type":format!("Always{answer}")}))
    }));
    assert_eq!(v["outcomes"], json!(outcomes));
    v
}

fn suspended(s: GameScenario, id: ObjectId) -> GameRunner {
    let mut r = build(s);
    suspend(&mut r, id);
    last_upkeep(&mut r, id);
    r
}

fn printed(name: &str, amount: usize) -> (GameRunner, ObjectId, ObjectId) {
    let mut s = setup(2, Phase::PreCombatMain);
    let other = card(&mut s, P0, BEARS, Zone::Exile);
    let id = card(&mut s, P0, name, Zone::Hand);
    mana(&mut s, ManaType::Blue, amount);
    let mut r = suspended(s, id);
    resolve(&mut r, id);
    (r, id, other)
}

fn priority(r: &GameRunner) {
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
}

fn targeting(r: &GameRunner, id: ObjectId) {
    assert!(matches!(
        &r.state().waiting_for,
        WaitingFor::TargetSelection { player: P0, pending_cast, .. } if pending_cast.object_id == id
    ));
}

fn fork(r: &GameRunner) -> GameRunner {
    GameRunner::from_state(r.state().clone())
}

// CR 702.62a: declining leaves the card in exile. Accepting starts casting it.
fn restored_answers(name: &str, amount: usize) {
    let (r, id, other) = printed(name, amount);
    let before = named(&r, id, P0);
    let save = checkpoint(r.state());
    assert!(!save.to_string().contains("CastWithoutPaying"));
    if name == VISION {
        let without = |key: &str| {
            let mut edited = save.clone();
            edited["state"]["waiting_for"]["data"]
                .as_object_mut()
                .unwrap()
                .remove(key);
            restore(edited)
        };
        let brief = without("description");
        named(&brief, id, P0);
        decline(brief, id, Zone::Exile);
        let legacy = without("decision_subject_id");
        generic(&legacy, P0);
        decline(legacy, id, Zone::Exile);
    }
    for choice in [AutoMayChoice::Decline, AutoMayChoice::Accept] {
        let accept = choice == AutoMayChoice::Accept;
        let mut branch = restore(save.clone());
        assert_eq!(named(&branch, id, P0), before);
        if name == VISION {
            branch
                .act(GameAction::DecideOptionalEffectAndRemember {
                    choice,
                    scope: MayTriggerAutoChoiceScope::ExactInstance,
                })
                .unwrap();
        } else {
            decide(&mut branch, accept);
        }
        assert_eq!(branch.state().objects[&other].zone, Zone::Exile);
        let obj = &branch.state().objects[&id];
        if !accept {
            assert_eq!(obj.zone, Zone::Exile);
            let counters = obj.counters(Reader::Outside);
            assert_eq!(counters.get(&CounterType::Time).copied().unwrap_or(0), 0);
            finished(&branch);
        } else if name == VISION {
            targeting(&branch, id);
        } else {
            assert_eq!(obj.zone, Zone::Stack);
            priority(&branch);
        }
    }
}

#[test]
fn printed_suspend_and_restore() {
    restored_answers(VISION, 1);
    restored_answers(BLOOM, 0);
}

/// P1's copy of P0's Lotus Bloom trigger is asking, above the original trigger.
fn copied_offer(players: u8) -> (GameRunner, ObjectId, ObjectId) {
    let mut s = setup(players, Phase::PreCombatMain);
    let id = card(&mut s, P0, BLOOM, Zone::Hand);
    let favor = card(&mut s, P1, "Return the Favor", Zone::Hand);
    for _ in 0..3 {
        card(&mut s, P1, "Mountain", Zone::Battlefield);
    }
    let mut r = suspended(s, id);
    let original = r.state().stack.back().unwrap();
    assert_eq!((original.source_id, original.controller), (id, P0));
    let original_id = original.id;
    r.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    r.cast(favor)
        .modes(&[0])
        .target_object(original_id)
        .commit();
    resolve(&mut r, favor);
    assert_eq!(r.state().stack.len(), 2);
    let copy = r.state().stack.back().unwrap();
    assert_ne!(copy.id, original_id);
    assert_eq!((copy.source_id, copy.controller), (id, P1));
    resolve(&mut r, id);
    named(&r, id, P1);
    assert_eq!(r.state().objects[&id].owner, P0);
    (r, id, original_id)
}

#[test]
fn copied_suspend_trigger_does_not_name_a_departed_owners_card() {
    let (r, id, _) = copied_offer(3);
    for (player_id, leaves) in [(PlayerId(2), false), (P0, true)] {
        let mut r = fork(&r);
        apply(r.state_mut(), player_id, GameAction::Concede { player_id }).unwrap();
        if leaves {
            generic(&r, P1);
        } else {
            named(&r, id, P1);
        }
    }
}

#[test]
fn copied_suspend_trigger_offers_the_card_to_its_controller() {
    let (mut r, id, original_id) = copied_offer(2);
    let mut declined = fork(&r);
    decide(&mut declined, false);
    assert_eq!(declined.state().objects[&id].zone, Zone::Exile);
    assert_eq!(declined.state().stack.back().unwrap().id, original_id);
    resolve(&mut declined, id);
    named(&declined, id, P0);
    decide(&mut declined, true);
    let bloom = &declined.state().objects[&id];
    assert_eq!(
        (bloom.zone, bloom.controller, bloom.owner),
        (Zone::Stack, P0, P0)
    );
    priority(&declined);

    let events = decide(&mut r, true);
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::SpellCast { object_id, controller: P1, .. } if *object_id == id
    )));
    let bloom = &r.state().objects[&id];
    assert_eq!(
        (bloom.zone, bloom.controller, bloom.owner),
        (Zone::Stack, P1, P0)
    );
    resolve(&mut r, id);
    assert_eq!(r.state().stack.back().unwrap().id, original_id);
    resolve(&mut r, id);
    // As in departure_before_resolution, the stale trigger still asks a generic question.
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::OptionalEffectChoice {
            player: P0,
            source_id,
            decision_subject_id: None,
            ..
        } if source_id == id
    ));
    let accepted = generic_cast(r, id);
    let bloom = &accepted.state().objects[&id];
    assert_eq!(
        (bloom.zone, bloom.controller, bloom.owner),
        (Zone::Battlefield, P1, P0)
    );
    finished(&accepted);
}

#[test]
fn printed_creature() {
    restored_answers("Errant Ephemeron", 2);
}

fn jhoira_suspend(mut s: GameScenario, name: &str) -> (GameRunner, ObjectId) {
    let jhoira = card(&mut s, P0, "Jhoira of the Ghitu", Zone::Battlefield);
    let id = card(&mut s, P0, name, Zone::Hand);
    mana(&mut s, ManaType::Colorless, 2);
    let mut r = build(s);
    begin_activation(&mut r, jhoira, 0);
    r.act(GameAction::SelectCards { cards: vec![id] }).unwrap();
    resolve(&mut r, jhoira);
    (r, id)
}

fn jhoira_offer(s: GameScenario, name: &str) -> (GameRunner, ObjectId) {
    let (mut r, id) = jhoira_suspend(s, name);
    last_upkeep(&mut r, id);
    resolve(&mut r, id);
    (r, id)
}

#[test]
fn jhoira_granted_suspend_names_only_the_unambiguous_face() {
    for (name, needs_face_choice) in [
        (BEARS, false),
        ("Delver of Secrets", false),
        ("Akki Lavarunner", false),
        ("Adventurous Eater", false),
        ("Dusk", false),
        ("Brazen Borrower", false),
        ("Bonecrusher Giant", true),
        ("Cosima, God of the Voyage", true),
        ("Fire", true),
    ] {
        let (mut r, id) = jhoira_offer(setup(2, Phase::PreCombatMain), name);
        if !needs_face_choice {
            let offer = named(&r, id, P0);
            assert_eq!(offer["question"]["card"]["name"], name);
            decline(fork(&r), id, Zone::Exile);
            decide(&mut r, true);
            let spell = &r.state().objects[&id];
            assert_eq!(spell.zone, Zone::Stack);
            assert_eq!(spell.name, name);
            priority(&r);
        } else {
            let accepted = generic_cast(r, id);
            assert!(matches!(
                accepted.state().waiting_for,
                WaitingFor::ModalFaceChoice { player: P0, object_id, .. } if object_id == id
            ));
        }
    }
}

// CR 305.2a + CR 305.3: Tangled Vale needs a land play on P0's turn.
#[test]
fn suspended_spell_land_is_named_only_when_the_land_is_unplayable() {
    let mut s = setup(2, Phase::PreCombatMain);
    let clock = card(&mut s, P0, "Clockspinning", Zone::Hand);
    let land = card(&mut s, P0, "Island", Zone::Hand);
    card(&mut s, P0, "Island", Zone::Battlefield);
    card(&mut s, P1, "Island", Zone::Library);
    let (mut r, id) = jhoira_suspend(s, "Tangled Florahedron");
    let counters = r
        .state_mut()
        .objects
        .get_mut(&id)
        .unwrap()
        .counters_mut(Reader::Outside);
    assert_eq!(counters.insert(CounterType::Time, 1), Some(4));

    let remove_last = |r: &mut GameRunner| {
        r.cast(clock).target_object(id).commit().resolve();
        r.act(GameAction::ChooseBranch { index: 0 }).unwrap();
        resolve(r, id);
    };

    let mut available = fork(&r);
    remove_last(&mut available);
    generic(&available, P0);
    decline(available, id, Zone::Exile);

    let mut other_turn = fork(&r);
    next_main(&mut other_turn);
    other_turn.act(GameAction::PassPriority).unwrap();
    remove_last(&mut other_turn);
    named(&other_turn, id, P0);
    decline(other_turn, id, Zone::Exile);

    play(&mut r, land);
    remove_last(&mut r);
    let offer = named(&r, id, P0);
    assert_eq!(offer["question"]["card"]["name"], "Tangled Florahedron");
    decline(fork(&r), id, Zone::Exile);
    decide(&mut r, true);
    let spell = &r.state().objects[&id];
    assert_eq!(spell.zone, Zone::Stack);
    assert_eq!(spell.name, "Tangled Florahedron");
    priority(&r);
}

// CR 716.3a + CR 601.2c: Petty Theft now has a legal target.
#[test]
fn jhoira_offers_both_faces_with_an_opponents_nonland_permanent() {
    let mut s = setup(2, Phase::PreCombatMain);
    card(&mut s, P1, BEARS, Zone::Battlefield);
    let (r, id) = jhoira_offer(s, "Brazen Borrower");
    let accepted = generic_cast(r, id);
    assert!(matches!(
        accepted.state().waiting_for,
        WaitingFor::ModalFaceChoice { player: P0, object_id, .. } if object_id == id
    ));
}

// CR 709.3a + CR 601.2c: no spell to copy, so only Explosion can be cast.
#[test]
fn jhoira_casts_only_the_other_half_without_a_face_choice() {
    let (r, id) = jhoira_offer(setup(2, Phase::PreCombatMain), "Expansion");
    assert!(r.state().stack.is_empty());
    let mut accepted = generic_cast(r, id);
    for player in [P1, P0] {
        targeting(&accepted, id);
        accepted
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(player)),
            })
            .unwrap();
    }
    let spell = &accepted.state().objects[&id];
    assert_eq!(spell.zone, Zone::Stack);
    assert_eq!(spell.name, "Explosion");
    priority(&accepted);
}

// CR 601.2c + CR 800.4a: the only creature to fight leaves with its owner.
#[test]
fn a_cast_that_lost_its_only_target_is_not_named() {
    let mut s = setup(3, Phase::PreCombatMain);
    card(&mut s, P1, BEARS, Zone::Battlefield);
    let (r, id) = jhoira_offer(s, "Prey Upon");
    for (player_id, castable) in [(PlayerId(2), true), (P1, false)] {
        let mut r = fork(&r);
        named(&r, id, P0);
        apply(r.state_mut(), player_id, GameAction::Concede { player_id }).unwrap();
        if castable {
            named(&r, id, P0);
            decide(&mut r, true);
            assert_eq!(r.state().objects[&id].zone, Zone::Stack);
            priority(&r);
        } else {
            let accepted = generic_cast(r, id);
            assert_eq!(accepted.state().objects[&id].zone, Zone::Exile);
            finished(&accepted);
        }
    }
}

// CR 702.172a + CR 601.2h: both Spree modes cost {1}, which only Exotic Orchard
// can still pay, and only while P1's Mountain is there.
#[test]
fn a_spree_cast_is_named_only_while_a_mode_can_be_paid() {
    let favor = |orchard: bool| {
        let mut s = setup(3, Phase::PreCombatMain);
        card(&mut s, P0, "Island", Zone::Battlefield);
        card(&mut s, P1, "Mountain", Zone::Battlefield);
        let orchard = orchard.then(|| card(&mut s, P0, "Exotic Orchard", Zone::Battlefield));
        let clock = card(&mut s, P0, "Clockspinning", Zone::Hand);
        let (mut r, id) = jhoira_suspend(s, "Return the Favor");
        // The upkeep trigger stays on the stack, a legal target for the first mode.
        start_upkeep(&mut r, id);
        let upkeep = r.state().stack.back().unwrap().id;
        r.cast(clock).target_object(id).commit().resolve();
        r.act(GameAction::ChooseBranch { index: 0 }).unwrap();
        resolve(&mut r, id);
        (r, id, upkeep, orchard)
    };

    let unpayable_offer = |mut r: GameRunner, id, upkeep| {
        generic(&r, P0);
        decide(&mut r, false);
        assert_eq!(r.state().objects[&id].zone, Zone::Exile);
        assert_eq!(r.state().stack.back().unwrap().id, upkeep);
        priority(&r);
    };
    let (r, id, upkeep, _) = favor(false);
    unpayable_offer(r, id, upkeep);

    let (r, id, upkeep, orchard) = favor(true);
    let orchard = orchard.unwrap();
    assert!(!r.state().objects[&orchard].tapped);
    let offer = named(&r, id, P0);
    assert_eq!(offer["question"]["card"]["name"], "Return the Favor");

    let mut paid = fork(&r);
    decide(&mut paid, true);
    paid.act(GameAction::SelectModes { indices: vec![0] })
        .unwrap();
    let spell = paid.state().stack.back().unwrap();
    assert_eq!(spell.source_id, id);
    assert_eq!(
        spell.ability().unwrap().targets,
        [TargetRef::Object(upkeep)]
    );
    assert!(paid.state().objects[&orchard].tapped);
    priority(&paid);

    // CR 800.4a: the Mountain leaves with P1 while the offer is open.
    let mut unpayable = r;
    unpayable
        .act(GameAction::Concede { player_id: P1 })
        .unwrap();
    unpayable_offer(unpayable, id, upkeep);
}

// CR 702.183a: Fire Magic's first mode costs {0}.
#[test]
fn a_tiered_cast_with_a_free_mode_is_named() {
    let (mut r, id) = jhoira_offer(setup(2, Phase::PreCombatMain), "Fire Magic");
    named(&r, id, P0);
    decide(&mut r, true);
    r.act(GameAction::SelectModes { indices: vec![0] }).unwrap();
    assert_eq!(r.state().objects[&id].zone, Zone::Stack);
    priority(&r);
}

// CR 724.5: the controlling player makes the decision for the active player.
#[test]
fn mindslaver_controls_the_answer_only() {
    let mut s = setup(3, Phase::PreCombatMain);
    let slaver = card(&mut s, P0, "Mindslaver", Zone::Battlefield);
    let id = card(&mut s, P1, BLOOM, Zone::Hand);
    for seat in [P0, P1, PlayerId(2)] {
        s.with_library_top(seat, &["Island"; 4]);
    }
    for _ in 0..4 {
        card(&mut s, P0, "Island", Zone::Battlefield);
    }
    let mut r = build(s);
    next_main(&mut r);
    suspend(&mut r, id);
    advance_to_next_p0_turn(&mut r);
    for _ in 0..2 {
        next_main(&mut r);
        advance_to_next_p0_turn(&mut r);
    }
    activate(&mut r, slaver, 0, TargetRef::Player(P1));
    resolve(&mut r, slaver);
    advance_to_end_without_attacks(&mut r);
    r.advance_to_upkeep();
    r.advance_until_stack_empty();
    named(&r, id, P0);
    for (actor, accept) in [(P0, true), (P0, false), (P1, true)] {
        let mut branch = fork(&r);
        if actor == P1 {
            branch.act(GameAction::Concede { player_id: P0 }).unwrap();
            named(&branch, id, P1);
        }
        let action = GameAction::DecideOptionalEffect { accept };
        let wrong = if actor == P1 { P0 } else { P1 };
        assert!(apply(branch.state_mut(), wrong, action.clone()).is_err());
        apply(branch.state_mut(), actor, action).unwrap();
        let obj = &branch.state().objects[&id];
        assert_eq!(obj.controller, P1);
        assert_eq!(obj.zone, if accept { Zone::Stack } else { Zone::Exile });
        priority(&branch);
    }
}

#[test]
fn mandatory_knight_trigger_is_separate() {
    let mut s = setup(2, Phase::PreCombatMain);
    let id = card(&mut s, P0, "Riftmarked Knight", Zone::Hand);
    mana(&mut s, ManaType::White, 3);
    let r = suspended(s, id);
    for (order, accept, zone) in [
        (vec![0, 1], true, Zone::Battlefield),
        (vec![1, 0], false, Zone::Exile),
    ] {
        let mut branch = fork(&r);
        branch.act(GameAction::OrderTriggers { order }).unwrap();
        branch.advance_until_stack_empty();
        named(&branch, id, P0);
        decide(&mut branch, accept);
        branch.advance_until_stack_empty();
        assert_eq!(branch.state().objects[&id].zone, zone);
        finished(&branch);
    }
}

#[test]
fn last_counter_removed_in_response() {
    let mut s = setup(2, Phase::PreCombatMain);
    let id = card(&mut s, P0, "Rift Bolt", Zone::Hand);
    let clock = card(&mut s, P0, "Clockspinning", Zone::Hand);
    card(&mut s, P0, "Island", Zone::Battlefield);
    mana(&mut s, ManaType::Red, 1);
    let mut r = build(s);
    suspend(&mut r, id);
    start_upkeep(&mut r, id);
    r.cast(clock).target_object(id).commit().resolve();
    r.act(GameAction::ChooseBranch { index: 0 }).unwrap();
    resolve(&mut r, id);
    named(&r, id, P0);
    decide(&mut r, false);
    assert_eq!(r.state().objects[&id].zone, Zone::Exile);
    resolve(&mut r, id);
    finished(&r);
}

#[test]
fn departure_before_resolution() {
    let mut s = setup(2, Phase::PreCombatMain);
    let id = card(&mut s, P0, BLOOM, Zone::Hand);
    let pull = card(&mut s, P0, "Pull from Eternity", Zone::Hand);
    card(&mut s, P0, "Plains", Zone::Battlefield);
    let mut r = suspended(s, id);
    r.cast(pull).target_object(id).commit();
    resolve(&mut r, pull);
    resolve(&mut r, id);
    assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
    let accepted = generic_cast(r, id);
    assert_eq!(accepted.state().objects[&id].zone, Zone::Graveyard);
    finished(&accepted);
}

fn decline(mut r: GameRunner, id: ObjectId, zone: Zone) {
    decide(&mut r, false);
    assert_eq!(r.state().objects[&id].zone, zone);
    finished(&r);
}

fn generic_cast(mut r: GameRunner, id: ObjectId) -> GameRunner {
    generic(&r, P0);
    decline(fork(&r), id, r.state().objects[&id].zone);
    decide(&mut r, true);
    r
}

#[test]
fn siege_and_rebound_stay_generic() {
    let mut s = setup(2, Phase::PreCombatMain);
    let siege = card(&mut s, P0, "Invasion of Zendikar", Zone::Battlefield);
    let bolt = card(&mut s, P0, "Lightning Bolt", Zone::Hand);
    mana(&mut s, ManaType::Red, 1);
    let mut r = build(s);
    let obj = r.state_mut().objects.get_mut(&siege).unwrap();
    obj.chosen_attributes.push(ChosenAttribute::Player(P1));
    obj.counters_mut(Reader::Outside)
        .insert(CounterType::Defense, 3);
    r.cast(bolt).target_object(siege).commit();
    r.advance_until_stack_empty();
    assert_eq!(r.state().objects[&siege].zone, Zone::Exile);
    let accepted = generic_cast(r, siege);
    assert!(accepted.state().stack_paid_facts[&siege].cast_transformed);
    priority(&accepted);

    let mut s = setup(2, Phase::PreCombatMain);
    let spell = card(&mut s, P0, "Ephemerate", Zone::Hand);
    let bears = card(&mut s, P0, BEARS, Zone::Battlefield);
    card(&mut s, P0, BEARS, Zone::Battlefield);
    mana(&mut s, ManaType::White, 1);
    let mut r = build(s);
    r.cast(spell).target_object(bears).resolve();
    assert_eq!(r.state().objects[&spell].zone, Zone::Exile);
    r.state_mut().turn_number += 2;
    r.state_mut().phase = Phase::Untap;
    r.advance_to_upkeep();
    r.advance_until_stack_empty();
    targeting(&generic_cast(r, spell), spell);
}

#[test]
fn targeted_graveyard_cast_stays_generic() {
    let mut s = setup(2, Phase::PreCombatMain);
    let gearhulk = card(&mut s, P0, "Torrential Gearhulk", Zone::Hand);
    let shock = card(&mut s, P0, "Shock", Zone::Graveyard);
    mana(&mut s, ManaType::Blue, 6);
    let mut r = build(s);
    r.cast(gearhulk).commit();
    resolve(&mut r, gearhulk);
    if matches!(
        r.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ) {
        choose(&mut r, gearhulk, shock);
    }
    resolve(&mut r, gearhulk);
    targeting(&generic_cast(r, shock), shock);
}

// Opponents and spectators are sent the same thing in both games.
fn same_for_others(a: &GameRunner, b: &GameRunner) {
    for viewer in [Some(P1), None] {
        assert_eq!(wire(a.state(), viewer), wire(b.state(), viewer));
    }
}

// CR 400.2: Metalworker makes mana only for artifact cards in the hidden hand, and
// Final Showdown's cheapest mode costs {1}.
#[test]
fn a_spree_offer_does_not_reveal_the_hand() {
    let [(mut r, id), (poor, _)] = ["Ornithopter", BEARS].map(|hand| {
        let mut s = setup(2, Phase::PreCombatMain);
        let gearhulk = card(&mut s, P0, "Torrential Gearhulk", Zone::Hand);
        let showdown = card(&mut s, P0, "Final Showdown", Zone::Graveyard);
        card(&mut s, P0, "Metalworker", Zone::Battlefield);
        card(&mut s, P0, hand, Zone::Hand);
        mana(&mut s, ManaType::Blue, 6);
        let mut r = build(s);
        r.cast(gearhulk).commit();
        resolve(&mut r, gearhulk);
        if matches!(
            r.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ) {
            choose(&mut r, gearhulk, showdown);
        }
        resolve(&mut r, gearhulk);
        (r, showdown)
    });
    generic(&poor, P0);
    same_for_others(&r, &poor);
    decline(poor, id, Zone::Graveyard);

    r = generic_cast(r, id);
    r.act(GameAction::SelectModes { indices: vec![0] }).unwrap();
    pay_with_metalworker(&mut r);
    assert_eq!(r.state().objects[&id].zone, Zone::Stack);
    priority(&r);
}

fn pay_with_metalworker(r: &mut GameRunner) {
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    let worker = by_name(r, "Metalworker");
    begin_activation(r, worker, 0);
    let bird = by_name(r, "Ornithopter");
    r.act(GameAction::SelectCards { cards: vec![bird] })
        .unwrap();
    r.act(GameAction::PassPriority).unwrap();
}

fn by_name(r: &GameRunner, name: &str) -> ObjectId {
    let found = r.state().objects.values().find(|o| o.name == name);
    found.unwrap().id
}

// CR 400.2: only the chooser learns from the question whether a mode can be paid.
#[test]
fn a_named_spree_cast_does_not_reveal_the_hand() {
    let [(mut r, id), (poor, _)] = ["Ornithopter", BEARS].map(|hand| {
        let mut s = setup(2, Phase::PreCombatMain);
        card(&mut s, P0, "Island", Zone::Battlefield);
        card(&mut s, P0, "Metalworker", Zone::Battlefield);
        card(&mut s, P0, hand, Zone::Hand);
        let clock = card(&mut s, P0, "Clockspinning", Zone::Hand);
        let (mut r, id) = jhoira_suspend(s, "Return the Favor");
        start_upkeep(&mut r, id);
        r.cast(clock).target_object(id).commit().resolve();
        r.act(GameAction::ChooseBranch { index: 0 }).unwrap();
        resolve(&mut r, id);
        (r, id)
    });
    named(&r, id, P0);
    generic(&poor, P0);
    same_for_others(&r, &poor);

    decide(&mut r, true);
    r.act(GameAction::SelectModes { indices: vec![0] }).unwrap();
    pay_with_metalworker(&mut r);
    assert_eq!(r.state().objects[&id].zone, Zone::Stack);
    priority(&r);
}

#[test]
fn horde_play_stays_generic() {
    let mut s = setup(2, Phase::PreCombatMain);
    let horde = card(&mut s, P0, "Horde of Notions", Zone::Battlefield);
    let elemental = card(&mut s, P0, "Mulldrifter", Zone::Graveyard);
    use ManaType::{Black, Blue, Green, Red, White};
    funds(&mut s, &[White, Blue, Black, Red, Green]);
    let mut r = build(s);
    activate(&mut r, horde, 0, TargetRef::Object(elemental));
    resolve(&mut r, horde);
    let accepted = generic_cast(r, elemental);
    assert_eq!(accepted.state().objects[&elemental].zone, Zone::Stack);
    priority(&accepted);
}

#[test]
fn linked_hideaway_play_stays_generic() {
    let mut s = setup(2, Phase::PreCombatMain);
    let land = card(&mut s, P0, "Windbrisk Heights", Zone::Hand);
    let shock = card(&mut s, P0, "Shock", Zone::Library);
    for seat in [P0, P1] {
        card(&mut s, seat, "Plains", Zone::Library);
    }
    card(&mut s, P0, "Plains", Zone::Battlefield);
    let attacks = [(); 3].map(|_| {
        (
            card(&mut s, P0, BEARS, Zone::Battlefield),
            AttackTarget::Player(P1),
        )
    });
    let mut r = build(s);
    play(&mut r, land);
    resolve(&mut r, land);
    r.act(GameAction::SelectCards { cards: vec![shock] })
        .unwrap();
    r.advance_until_stack_empty();
    advance_to_next_p0_turn(&mut r);
    r.advance_to_combat();
    r.declare_attackers(&attacks).unwrap();
    begin_activation(&mut r, land, 1);
    resolve(&mut r, land);
    targeting(&generic_cast(r, shock), shock);
}

#[test]
fn paid_copy_stays_generic() {
    let mut s = setup(2, Phase::PreCombatMain);
    let garth = card(&mut s, P0, "Garth One-Eye", Zone::Battlefield);
    card(&mut s, P0, "Black Lotus", Zone::Library);
    let mut r = build(s);
    begin_activation(&mut r, garth, 0);
    resolve(&mut r, garth);
    r.act(GameAction::ChooseOption {
        choice: "Black Lotus".into(),
    })
    .unwrap();
    use engine::types::game_state::CastOfferKind::GraveyardPaidCast;
    let copy = r.state().last_created_token_ids[0];
    generic(&r, P0);
    let mut declined = fork(&r);
    decide(&mut declined, false);
    assert!(!declined.state().objects.contains_key(&copy));
    finished(&declined);
    decide(&mut r, true);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::CastOffer { player: P0, kind: GraveyardPaidCast { hit_card, .. } } if hit_card == copy
    ));
}

#[test]
fn borrowed_suspend_cost_stays_generic() {
    let mut s = setup(2, Phase::PreCombatMain);
    let boe = card(&mut s, P0, "The Face of Boe", Zone::Battlefield);
    let vision = card(&mut s, P0, VISION, Zone::Hand);
    mana(&mut s, ManaType::Blue, 1);
    let mut r = build(s);
    begin_activation(&mut r, boe, 0);
    resolve(&mut r, boe);
    let accepted = generic_cast(r, vision);
    assert!(
        matches!(&accepted.state().waiting_for, WaitingFor::EffectZoneChoice {player:P0,cards,..} if cards.contains(&vision))
    );
}

#[test]
fn invalid_suspend_frames_stay_generic() {
    use engine::types::ability::{
        AbilityDefinition, CastCostModifier, Duration, ManaSpendPermission, TriggerCondition,
    };
    use engine::types::card_type::CoreType;
    use engine::types::display_only::DisplayOnly;
    use engine::types::resolution::OptionalEffectFrame;
    use engine::types::triggers::TriggerMode;

    fn frame(s: &mut GameState) -> &mut OptionalEffectFrame {
        s.active_optional_effect_frame_mut().unwrap()
    }
    fn root(s: &mut GameState) -> &mut AbilityDefinition {
        definition(frame(s)).execute.as_deref_mut().unwrap()
    }
    fn obj(s: &mut GameState, id: ObjectId) -> &mut engine::game::game_object::GameObject {
        s.objects.get_mut(&id).unwrap()
    }
    fn rename(s: &mut GameState, id: ObjectId, name: &str) {
        obj(s, id).name = name.into();
        if let WaitingFor::OptionalEffectChoice {
            source_display_name,
            ..
        } = &mut s.waiting_for
        {
            *source_display_name = DisplayOnly::new(Some(name.into()));
        }
    }
    // Change both instructions so equality alone cannot reject the edit.
    macro_rules! cast {
        ($field:ident, $value:expr) => {
            (stringify!($field), &|s, _| {
                let Effect::CastFromZone { $field, .. } = &mut frame(s).ability.effect else {
                    panic!()
                };
                *$field = $value;
                *root(s).effect = frame(s).ability.effect.clone();
            })
        };
    }

    let (mut r, id, other) = printed(VISION, 1);
    // A live self binding is valid even if a counter has since been added.
    let pin = ObjectIncarnationRef::of(id, r.state().objects[&id].incarnation);
    let a = &mut frame(r.state_mut()).ability;
    a.targets = vec![TargetRef::Object(id)];
    a.target_pins = vec![Some(pin)];
    a.target_incarnations = vec![pin];
    obj(r.state_mut(), id)
        .counters_mut(Reader::Outside)
        .insert(CounterType::Time, 1);
    named(&r, id, P0);
    let mut other_owner = fork(&r);
    obj(other_owner.state_mut(), id).owner = P1;
    named(&other_owner, id, P0);
    let filtered = filter_state_for_viewer(r.state(), P0);
    let stale = ObjectIncarnationRef::of(id, pin.incarnation + 1);
    let hidden = engine::game::visibility::HIDDEN_CARD_NAME;
    let cost = || engine::types::mana::parse_mtgjson_mana_cost("{1}");
    type Edit<'a> = &'a dyn Fn(&mut GameState, &mut GameState);
    let edits: &[(&str, Edit<'_>)] = &[
        ("subject", &|_, v| {
            if let WaitingFor::OptionalEffectChoice {
                decision_subject_id,
                ..
            } = &mut v.waiting_for
            {
                *decision_subject_id = Some(other);
            }
        }),
        ("blank", &|s, v| {
            rename(s, id, "   ");
            rename(v, id, "   ");
        }),
        ("hidden", &|_, v| rename(v, id, hidden)),
        ("stamp", &|_, v| obj(v, id).incarnation += 1),
        ("token", &|s, _| obj(s, id).is_token = true),
        ("copy", &|_, v| obj(v, id).is_copy = true),
        ("face down", &|_, v| obj(v, id).face_down = true),
        ("land", &|s, _| {
            obj(s, id).card_types.core_types.push(CoreType::Land)
        }),
        ("back face", &|s, _| {
            let card = obj(s, id);
            let mut back = engine::game::printed_cards::snapshot_object_face(card);
            back.layout_kind = Some(engine::types::card::LayoutKind::Modal);
            card.back_face = Some(back);
        }),
        ("missing from exile", &|_, v| v.exile.retain(|x| *x != id)),
        ("eliminated", &|s, _| s.players[0].is_eliminated = true),
        ("co-departure", &|s, _| {
            let from = Some(Zone::Battlefield);
            let mut record = s.objects[&other].snapshot_for_zone_change(other, from, Zone::Exile);
            record.co_departed.push(id);
            s.current_trigger_event = Some(GameEvent::ZoneChanged {
                object_id: other,
                from,
                to: Zone::Exile,
                record: Box::new(record),
            });
        }),
        ("positional pin", &|s, _| {
            frame(s).ability.target_pins[0] = Some(stale)
        }),
        ("keyed pin", &|s, _| {
            frame(s).ability.target_incarnations[0] = stale
        }),
        ("other operand", &|s, _| {
            frame(s).ability.targets[0] = TargetRef::Object(other)
        }),
        ("duplicate", &|s, _| {
            frame(s).ability.targets.push(TargetRef::Object(id))
        }),
        ("event counter", &|s, _| {
            let f = frame(s);
            f.trigger_events.clear();
            let Some(GameEvent::CounterRemoved { counter_type, .. }) = &mut f.trigger_event else {
                panic!()
            };
            *counter_type = CounterType::Defense;
        }),
        ("trigger", &|s, _| {
            definition(frame(s)).mode = TriggerMode::CounterAdded
        }),
        ("condition", &|s, _| {
            definition(frame(s)).condition = Some(TriggerCondition::LostLife)
        }),
        ("multiple matches", &|s, _| {
            frame(s).trigger_match_count = Some(2)
        }),
        ("scoped", &|s, _| frame(s).ability.scoped_player = Some(P1)),
        ("repeat", &|s, _| {
            root(s).repeat_for = Some(QuantityExpr::Fixed { value: 2 })
        }),
        ("alternate", &|s, _| {
            let a = &mut frame(s).ability;
            a.else_ability = Some(a.clone());
        }),
        ("captured only", &|s, _| {
            let Effect::CastFromZone { mode, .. } = root(s).effect.as_mut() else {
                panic!()
            };
            *mode = CardPlayMode::Play;
        }),
        cast!(mode, CardPlayMode::Play),
        cast!(target, TargetFilter::Any),
        cast!(without_paying_mana_cost, false),
        cast!(cast_transformed, true),
        cast!(alt_ability_cost, Some(AbilityCost::Tap)),
        cast!(duration, Some(Duration::UntilEndOfTurn)),
        cast!(driver, CastFromZoneDriver::PER_OBJECT_LINGERING),
        cast!(mana_spend_permission, Some(ManaSpendPermission::AnyColor)),
        cast!(additional_cost, Some(cost())),
        cast!(cast_cost_modifier, Some(CastCostModifier::raise(cost()))),
    ];
    for (name, edit) in edits {
        let (mut state, mut view) = (r.state().clone(), filtered.clone());
        edit(&mut state, &mut view);
        let result = derive_filtered_views(&state, &view, Some(P0));
        assert_eq!(
            json!(result.choice_presentation)["question"]["type"],
            "Generic",
            "{name}"
        );
    }
}
