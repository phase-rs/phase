//! Runtime witnesses for releasing Deep-Cavern Bat's confirmed-misparse row
//! (`wrong_object`): "look at target opponent's hand. You may exile a nonland card
//! from it until this creature leaves the battlefield." The parsed move names a
//! type rather than the chosen card; these tests show the chosen card is the one
//! that moves, and that nothing moves when no card is chosen.
//!
//! Released: Deep-Cavern Bat.
//!
//! Every card is the printed one, loaded from the card fixture.
//!
//! CR 610.3: a "until this leaves the battlefield" exile returns the card to its
//! previous zone. CR 610.3b: if that event already happened, the card isn't moved.

use engine::game::filter_state_for_viewer;
use engine::game::interaction::submit_interaction;
use engine::game::perf_counters;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::confirmed_misparse::ConfirmedMisparses;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::interaction::{
    InteractionOpportunityResponse, InteractionResponse, InteractionSubmission,
};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::{assert_complete, choice_objects, shared_card_db, viewer_interaction};

fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed fixture"),
    )
}

/// P0's precombat main phase, P0 funded, with the Bat and a Murder in P0's hand.
/// Returns the scenario, the Bat and the Murder.
fn table() -> (GameScenario, ObjectId, ObjectId) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let pool = [ManaType::White, ManaType::Black]
        .into_iter()
        .flat_map(|kind| vec![ManaUnit::new(kind, ObjectId(0), false, vec![]); 8])
        .collect();
    s.with_mana_pool(P0, pool);
    let bat = card(&mut s, P0, "Deep-Cavern Bat", Zone::Hand);
    let murder = card(&mut s, P0, "Murder", Zone::Hand);
    (s, bat, murder)
}

/// A Grizzly Bears on each player's battlefield.
fn bystanders(s: &mut GameScenario) -> [ObjectId; 2] {
    [P0, P1].map(|player| card(s, player, "Grizzly Bears", Zone::Battlefield))
}

fn zone(r: &GameRunner, id: ObjectId) -> Zone {
    r.state().objects[&id].zone
}

#[track_caller]
fn assert_zones(r: &GameRunner, ids: &[ObjectId], expected: Zone) {
    for &id in ids {
        assert_eq!(zone(r, id), expected, "{}", r.state().objects[&id].name);
    }
}

/// Resolve the Bat spell, leaving its enters trigger (if any) on the stack.
fn resolve_bat_spell(r: &mut GameRunner, bat: ObjectId) {
    r.cast(bat).commit();
    r.pass_both_players();
}

/// Cast `spell` targeting `target` and resolve only that spell.
fn respond_with(r: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    r.cast(spell).target_object(target).commit();
    r.pass_both_players();
    assert_eq!(zone(r, spell), Zone::Graveyard);
}

/// Resolve up to the next hand-look prompt, check that P0 is the chooser and that
/// it offers exactly `offered`, and answer with `chosen`.
#[track_caller]
fn answer_look(r: &mut GameRunner, offered: &[ObjectId], chosen: &[ObjectId]) {
    r.advance_until_stack_empty();
    match &r.state().waiting_for {
        WaitingFor::RevealChoice {
            player,
            cards,
            optional,
            ..
        } => {
            assert_eq!(*player, P0);
            assert!(*optional);
            assert_eq!(cards.len(), offered.len(), "{cards:?}");
            assert!(offered.iter().all(|id| cards.contains(id)), "{cards:?}");
        }
        other => panic!("expected the Bat's hand look, got {other:?}"),
    }
    r.act(GameAction::SelectCards {
        cards: chosen.to_vec(),
    })
    .expect("answer the hand look");
}

#[test]
fn bat_exiles_the_chosen_nonland_card_until_it_leaves() {
    let (mut s, bat, murder) = table();
    let others = bystanders(&mut s);
    let swamp = card(&mut s, P1, "Swamp", Zone::Hand);
    let bolt = card(&mut s, P1, "Lightning Bolt", Zone::Hand);
    let bears = card(&mut s, P1, "Grizzly Bears", Zone::Hand);
    let mut r = s.build();

    resolve_bat_spell(&mut r, bat);
    answer_look(&mut r, &[bolt, bears], &[bolt]);
    r.advance_until_stack_empty();
    assert_complete(r.state());
    assert_eq!(zone(&r, bolt), Zone::Exile);
    assert_zones(&r, &[swamp, bears], Zone::Hand);
    assert_zones(&r, &others, Zone::Battlefield);
    assert_zones(&r, &[bat], Zone::Battlefield);

    respond_with(&mut r, murder, bat);
    assert_complete(r.state());
    assert_zones(&r, &[bat], Zone::Graveyard);
    assert_zones(&r, &[swamp, bolt, bears], Zone::Hand);
}

#[test]
fn bat_looks_at_a_hand_with_no_nonland_card_and_moves_nothing() {
    for swamps in [0, 3] {
        let (mut s, bat, _) = table();
        let others = bystanders(&mut s);
        let hand: Vec<_> = (0..swamps)
            .map(|_| card(&mut s, P1, "Swamp", Zone::Hand))
            .collect();
        let mut r = s.build();

        resolve_bat_spell(&mut r, bat);
        answer_look(&mut r, &[], &[]);
        r.advance_until_stack_empty();
        assert_complete(r.state());
        assert!(r.state().exile.is_empty());
        assert_zones(&r, &hand, Zone::Hand);
        assert_zones(&r, &others, Zone::Battlefield);
        assert_zones(&r, &[bat], Zone::Battlefield);
        // CR 701.20e: the looking player has seen the hand.
        let seen = filter_state_for_viewer(r.state(), P0);
        for id in hand {
            assert_eq!(seen.objects[&id].name, "Swamp");
        }
    }
}

#[test]
fn bat_exile_may_be_declined() {
    let (mut s, bat, _) = table();
    let others = bystanders(&mut s);
    let bolt = card(&mut s, P1, "Lightning Bolt", Zone::Hand);
    let mut r = s.build();

    resolve_bat_spell(&mut r, bat);
    answer_look(&mut r, &[bolt], &[]);
    r.advance_until_stack_empty();
    assert_complete(r.state());
    assert!(r.state().exile.is_empty());
    assert_zones(&r, &[bolt], Zone::Hand);
    assert_zones(&r, &others, Zone::Battlefield);
    assert_zones(&r, &[bat], Zone::Battlefield);
}

/// CR 608.2d: each nonland card and the decline are the legal answers, and listing
/// them doesn't resolve the ability once per answer.
#[test]
fn bat_lists_every_nonland_card_and_the_decline_without_replaying_the_ability() {
    let (mut s, bat, _) = table();
    let swamp = card(&mut s, P1, "Swamp", Zone::Hand);
    let bolts: Vec<_> = (0..14)
        .map(|_| card(&mut s, P1, "Lightning Bolt", Zone::Hand))
        .collect();
    let mut r = s.build();
    resolve_bat_spell(&mut r, bat);
    r.advance_until_stack_empty();

    perf_counters::reset();
    let view = viewer_interaction(&mut r, P0);
    assert_eq!(perf_counters::snapshot().raw_validation_state_clones, 0);
    let [opportunity] = view.opportunities.as_slice() else {
        panic!("expected one interaction, got {:?}", view.opportunities);
    };
    let InteractionOpportunityResponse::ExactChoices { choices } = &opportunity.response else {
        panic!("expected exact choices, got {:?}", opportunity.response);
    };
    let mut offered: Vec<_> = choices.iter().map(choice_objects).collect();
    offered.sort();
    let mut expected = vec![vec![]];
    expected.extend(bolts.iter().map(|&bolt| vec![bolt]));
    assert_eq!(offered, expected);

    let decline = choices
        .iter()
        .find(|choice| choice_objects(choice).is_empty())
        .expect("the decline is offered");
    let submission = InteractionSubmission {
        interaction_id: opportunity.interaction_id.clone(),
        response: InteractionResponse::Choose {
            choice_id: decline.id.clone(),
        },
    };
    submit_interaction(r.state_mut(), P0, submission).expect("the decline is accepted");
    assert_complete(r.state());
    assert!(r.state().exile.is_empty());
    assert_zones(&r, &[swamp], Zone::Hand);
    assert_zones(&r, &bolts, Zone::Hand);
    assert_zones(&r, &[bat], Zone::Battlefield);
}

/// Deep-Cavern Bat ruling: if it leaves before the ability resolves, "you'll still
/// look at the target opponent's hand, but you won't exile any cards from it."
#[test]
fn bat_removed_in_response_still_looks_but_exiles_nothing() {
    let (mut s, bat, murder) = table();
    let others = bystanders(&mut s);
    let bolt = card(&mut s, P1, "Lightning Bolt", Zone::Hand);
    let mut r = s.build();

    resolve_bat_spell(&mut r, bat);
    assert_eq!(r.state().stack.len(), 1, "the enters trigger");
    respond_with(&mut r, murder, bat);
    assert_zones(&r, &[bat], Zone::Graveyard);
    answer_look(&mut r, &[bolt], &[bolt]);
    r.advance_until_stack_empty();
    assert_complete(r.state());
    assert!(r.state().exile.is_empty());
    assert_zones(&r, &[bolt], Zone::Hand);
    assert_zones(&r, &others, Zone::Battlefield);
}

/// The Bat dies to state-based actions before its trigger is put on the stack.
#[test]
fn bat_dying_as_it_enters_exiles_nothing() {
    let (mut s, bat, _) = table();
    card(&mut s, P0, "Night of Souls' Betrayal", Zone::Battlefield);
    let bolt = card(&mut s, P1, "Lightning Bolt", Zone::Hand);
    let mut r = s.build();

    resolve_bat_spell(&mut r, bat);
    assert_zones(&r, &[bat], Zone::Graveyard);
    assert_eq!(r.state().stack.len(), 1, "the enters trigger");
    answer_look(&mut r, &[bolt], &[bolt]);
    r.advance_until_stack_empty();
    assert_complete(r.state());
    assert!(r.state().exile.is_empty());
    assert_zones(&r, &[bolt], Zone::Hand);
}

#[test]
fn blinked_bat_exiles_only_for_its_new_trigger() {
    let (mut s, bat, murder) = table();
    let others = bystanders(&mut s);
    let cloudshift = card(&mut s, P0, "Cloudshift", Zone::Hand);
    let bolt = card(&mut s, P1, "Lightning Bolt", Zone::Hand);
    let bears = card(&mut s, P1, "Grizzly Bears", Zone::Hand);
    let mut r = s.build();

    resolve_bat_spell(&mut r, bat);
    respond_with(&mut r, cloudshift, bat);
    assert_eq!(r.state().stack.len(), 2, "the old and new enters triggers");
    // The new trigger resolves first.
    answer_look(&mut r, &[bolt, bears], &[bolt]);
    assert_eq!(zone(&r, bolt), Zone::Exile);
    // The old trigger's source has already left.
    answer_look(&mut r, &[bears], &[bears]);
    r.advance_until_stack_empty();
    assert_complete(r.state());
    assert_zones(&r, &[bolt], Zone::Exile);
    assert_zones(&r, &[bears], Zone::Hand);
    assert_zones(&r, &others, Zone::Battlefield);

    respond_with(&mut r, murder, bat);
    assert_complete(r.state());
    assert_zones(&r, &[bolt, bears], Zone::Hand);
}

#[test]
fn bat_has_no_target_against_a_hexproof_opponent() {
    let (mut s, bat, _) = table();
    let others = bystanders(&mut s);
    card(&mut s, P1, "Leyline of Sanctity", Zone::Battlefield);
    let bolt = card(&mut s, P1, "Lightning Bolt", Zone::Hand);
    let mut r = s.build();

    resolve_bat_spell(&mut r, bat);
    // CR 603.3d: with no legal target the trigger is removed from the stack.
    assert_complete(r.state());
    assert!(r.state().exile.is_empty());
    assert_zones(&r, &[bolt], Zone::Hand);
    assert_zones(&r, &others, Zone::Battlefield);
    assert_zones(&r, &[bat], Zone::Battlefield);
}

#[test]
fn deep_cavern_bat_row_is_released() {
    assert_eq!(
        ConfirmedMisparses::committed().class_of("deep-cavern bat"),
        None
    );
}
