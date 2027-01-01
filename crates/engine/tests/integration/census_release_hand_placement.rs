//! A private hand choice supplies the library placement in the controller's order.

use crate::support::{
    assert_complete, choice_objects, shared_card_db, submit_ordered_cards, viewer_interaction,
};
use engine::ai_support::AiDecisionContract;
use engine::game::interaction::{
    bind_interaction_authority, derive_viewer_interaction, submit_interaction,
};
use engine::game::perf_counters;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::{filter_events_for_viewer, filter_state_for_viewer};
use engine::types::ability::{EffectKind, ObjectSelectionCardinality, TargetRef};
use engine::types::actions::GameAction;
use engine::types::confirmed_misparse::ConfirmedMisparses;
use engine::types::events::GameEvent;
use engine::types::game_state::{ActivePlayerControl, CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::{
    InteractionAvailability, InteractionOpportunityResponse, InteractionPresentationSurface,
    InteractionResponse, InteractionSessionId, InteractionSubmission,
};
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const AGONIZING: (&str, &str, &str) = ("Agonizing Memories", "{2}{B}{B}",
    "Look at target player's hand and choose two cards from it. Put them on top of that player's library in any order.");
const PAINFUL: (&str, &str, &str) = ("Painful Memories", "{1}{B}",
    "Look at target opponent's hand and choose a card from it. Put that card on top of that player's library.");

fn table((name, cost, text): (&str, &str, &str)) -> (GameScenario, ObjectId, [ObjectId; 2]) {
    let mut s = GameScenario::new_n_player(3, 17);
    s.at_phase(Phase::PreCombatMain);
    s.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]); 4],
    );
    let spell = s
        .add_spell_to_hand_from_oracle(P0, name, false, text)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id();
    let tops = [
        s.add_land_to_library_top(P0, "Island").id(),
        s.add_land_to_library_top(P1, "Forest").id(),
    ];
    (s, spell, tops)
}

fn hand_card(s: &mut GameScenario, owner: PlayerId, name: &str) -> ObjectId {
    s.add_real_card(
        owner,
        name,
        Zone::Hand,
        shared_card_db().expect("printed cards"),
    )
}

#[track_caller]
fn cast(r: &mut GameRunner, spell: ObjectId, target: PlayerId, hand: &[ObjectId], count: u32) {
    let outcome = r.cast(spell).target_player(target).resolve();
    assert!(outcome
        .events()
        .iter()
        .any(|e| matches!(e, GameEvent::EffectResolved { source_id, .. } if *source_id == spell)));
    // CR 701.20e: only the instructed player looks.
    assert!(!outcome
        .events()
        .iter()
        .any(|e| matches!(e, GameEvent::CardsRevealed { .. })));
    if hand.is_empty() {
        assert!(matches!(
            outcome.final_waiting_for(),
            WaitingFor::Priority { .. }
        ));
        return;
    }
    assert_hand_choice(r, hand, count);
}

#[track_caller]
fn assert_hand_choice(r: &GameRunner, hand: &[ObjectId], count: u32) {
    let WaitingFor::RevealChoice {
        player: P0,
        cards,
        optional: false,
        cardinality: ObjectSelectionCardinality::Exactly { count: actual },
        ..
    } = &r.state().waiting_for
    else {
        panic!(
            "expected mandatory hand choice, got {:?}",
            r.state().waiting_for
        )
    };
    assert_eq!(*actual, count);
    assert_eq!(cards, hand);
    let chooser = filter_state_for_viewer(r.state(), P0);
    let observer = filter_state_for_viewer(r.state(), PlayerId(2));
    for id in hand {
        assert_eq!(chooser.objects[id].name, r.state().objects[id].name);
        assert_eq!(observer.objects[id].name, "Hidden Card");
    }
}

#[track_caller]
fn finish(
    r: &mut GameRunner,
    spell: ObjectId,
    target: PlayerId,
    tops: [ObjectId; 2],
    chosen: &[ObjectId],
    left: &[ObjectId],
) {
    if !chosen.is_empty() {
        let answer = r
            .act(GameAction::SelectCards {
                cards: chosen.to_vec(),
            })
            .expect("ordered selection");
        assert!(!answer
            .events
            .iter()
            .any(|e| matches!(e, GameEvent::CardsRevealed { .. })));
    }
    r.advance_until_stack_empty();
    let state = r.state();
    assert_complete(state);
    assert!(state.private_look_ids.is_empty() && state.private_look_player.is_none());
    assert!(state.players[0].graveyard.contains(&spell));
    assert!(state.players[target.0 as usize].hand.iter().eq(left));
    // CR 400.3, CR 401.4, CR 101.1, CR 608.2c: the controller's explicit
    // order overrides the owner's default. Neither library loses its old top.
    for (i, top) in tops.iter().enumerate() {
        let prefix = if i == target.0 as usize { chosen } else { &[] };
        assert!(state.players[i]
            .library
            .iter()
            .eq(prefix.iter().chain([top])));
    }
}

#[test]
fn agonizing_memories_settles_when_target_concedes() {
    target_concedes(AGONIZING, &["Swamp", "Murder", "Lightning Bolt"], 2);
}

#[test]
fn painful_memories_settles_when_target_concedes() {
    target_concedes(PAINFUL, &["Swamp", "Murder"], 1);
}

fn target_concedes(card: (&str, &str, &str), names: &[&str], count: u32) {
    let (mut s, spell, tops) = table(card);
    let decoy = hand_card(&mut s, P0, "Grizzly Bears");
    let hand: Vec<_> = names
        .iter()
        .map(|name| hand_card(&mut s, P1, name))
        .collect();
    let mut r = s.build();
    cast(&mut r, spell, P1, &hand, count);
    // CR 104.3a + CR 800.4a: the looked-at hand leaves immediately.
    let result = r.act(GameAction::Concede { player_id: P1 }).unwrap();
    let state = r.state();
    for id in &hand {
        assert!(result
            .events
            .iter()
            .any(|e| matches!(e, GameEvent::ZoneChanged {
            object_id, from: Some(Zone::Hand), to: Zone::Exile, ..
        } if object_id == id)));
        assert_eq!(state.objects[id].zone, Zone::Exile);
    }
    // CR 609.3: the placement completes without moving a card or the spell to a library.
    assert!(result
        .events
        .iter()
        .any(|e| matches!(e, GameEvent::EffectResolved {
        source_id, kind: EffectKind::PutAtLibraryPosition, ..
    } if *source_id == spell)));
    assert!(!result
        .events
        .iter()
        .any(|e| matches!(e, GameEvent::ZoneChanged {
        object_id, to: Zone::Library, ..
    } if hand.contains(object_id) || *object_id == spell)));
    assert!(state.players[0].hand.iter().eq([&decoy]));
    assert!(state.players[0].library.iter().eq([&tops[0]]));
    assert!(state.players[0].graveyard.contains(&spell));
    assert!(state.private_look_ids.is_empty() && state.private_look_player.is_none());
    // CR 117.3b: no intervening answer is needed to restore priority.
    assert_complete(state);
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

#[test]
fn agonizing_memories_keeps_live_choices_when_observer_concedes() {
    let (mut s, spell, tops) = table(AGONIZING);
    let hand = ["Swamp", "Murder"].map(|name| hand_card(&mut s, P1, name));
    let observer = PlayerId(2);
    let decoy = hand_card(&mut s, observer, "Grizzly Bears");
    let mut r = s.build();
    cast(&mut r, spell, P1, &hand, 2);
    // CR 800.4a: only the observer's card leaves.
    r.act(GameAction::Concede {
        player_id: observer,
    })
    .unwrap();
    assert_eq!(r.state().objects[&decoy].zone, Zone::Exile);
    assert_hand_choice(&r, &hand, 2);
    finish(&mut r, spell, P1, tops, &[hand[1], hand[0]], &[]);
}

fn issued_selections(r: &GameRunner) -> Vec<Vec<ObjectId>> {
    AiDecisionContract::issue(r.state(), P0)
        .candidates
        .into_iter()
        .map(|candidate| {
            let GameAction::SelectCards { cards } = candidate.action else {
                panic!("expected hand selection")
            };
            cards
        })
        .collect()
}

const P2: PlayerId = PlayerId(2);

fn assert_private_placement(events: &[GameEvent], spell: ObjectId) {
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, GameEvent::EffectResolved {
        source_id, kind: EffectKind::PutAtLibraryPosition, ..
    } if *source_id == spell))
            .count(),
        1
    );
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::CardsRevealed { .. })));
}

fn assert_settled(r: &GameRunner, spell: ObjectId, caster_top: ObjectId) {
    let state = r.state();
    assert_complete(state);
    assert!(state.stack.is_empty());
    assert!(state.resolving_stack_entry.is_none());
    assert!(state.active_ability_continuation().is_none());
    assert!(state.players[0].graveyard.contains(&spell));
    assert!(state.players[0].library.iter().eq([&caster_top]));
    assert!(state.private_look_ids.is_empty() && state.private_look_player.is_none());
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

#[test]
fn agonizing_memories_keeps_order_private_in_events_and_state() {
    let (mut s, spell, tops) = table(AGONIZING);
    let [a, b, c] = ["Swamp", "Murder", "Grizzly Bears"].map(|name| hand_card(&mut s, P1, name));
    let mut paused = s.build();
    cast(&mut paused, spell, P1, &[a, b, c], 2);
    // CR 401.2 + CR 401.4: only the arranger may distinguish these outcomes.
    let [first, second] = [[c, a], [a, c]].map(|order| {
        let mut r = GameRunner::from_state(paused.state().clone());
        let answer = r
            .act(GameAction::SelectCards {
                cards: order.to_vec(),
            })
            .unwrap();
        assert_private_placement(&answer.events, spell);
        assert_settled(&r, spell, tops[0]);
        let state = r.state();
        assert!(state.players[1]
            .library
            .iter()
            .eq(order.iter().chain([&tops[1]])));
        assert!(state.players[1].hand.iter().eq([&b]));
        [P1, P2, PlayerId(u8::MAX)].map(|viewer| {
            let events = filter_events_for_viewer(&answer.events, state, viewer);
            assert_private_placement(&events, spell);
            let moves: Vec<_> = events
                .iter()
                .filter_map(|e| match e {
                    GameEvent::ZoneChanged {
                        object_id,
                        from: Some(Zone::Hand),
                        to: Zone::Library,
                        ..
                    } => Some(*object_id),
                    _ => None,
                })
                .collect();
            let view = filter_state_for_viewer(state, viewer);
            assert_eq!(view.players[1].library.len(), 3);
            for id in view.players[1].library.iter() {
                assert_eq!(view.objects[id].name, "Hidden Card");
            }
            if viewer == P1 {
                assert_eq!(moves.len(), 2);
                assert!(moves.contains(&a) && moves.contains(&c));
                assert_eq!(view.objects[&b].name, "Murder");
            } else {
                assert!(moves.is_empty());
            }
            (
                serde_json::to_value(events).unwrap(),
                serde_json::to_value(view).unwrap(),
            )
        })
    });
    for ((events, state), (other_events, other_state)) in first.into_iter().zip(second) {
        assert_eq!(events, other_events);
        assert_eq!(state, other_state);
    }
}

fn assert_private_prompt(
    r: &GameRunner,
    spell: ObjectId,
    chooser: PlayerId,
    hand: &[ObjectId],
    count: u32,
) {
    let state = r.state();
    let WaitingFor::RevealChoice {
        player,
        cards,
        optional: false,
        cardinality: ObjectSelectionCardinality::Exactly { count: actual },
        library_arranger,
        ..
    } = &state.waiting_for
    else {
        panic!("expected hand choice, got {:?}", state.waiting_for)
    };
    assert_eq!(*player, chooser);
    assert_eq!(*actual, count);
    assert_eq!(cards, hand);
    assert_eq!(*library_arranger, (count == 2).then_some(chooser));
    assert_eq!(state.waiting_for.reveal_choice_is_ordered(), count == 2);
    assert!(!state.waiting_for.is_forced_one_option_choice());
    assert_eq!(state.objects[&spell].controller, chooser);
    let chain = &state.active_ability_continuation().unwrap().chain;
    assert_eq!(chain.source_id, spell);
    assert_eq!(chain.controller, chooser);
    assert_eq!(state.private_look_player, Some(chooser));
    assert_eq!(state.private_look_ids, hand);
    let view = filter_state_for_viewer(state, chooser);
    assert!(matches!(&view.waiting_for, WaitingFor::RevealChoice { cards, .. } if cards == hand));
    let other = filter_state_for_viewer(state, if chooser == P1 { P0 } else { P2 });
    assert!(
        matches!(&other.waiting_for, WaitingFor::RevealChoice { cards, .. } if cards.is_empty())
    );
    for id in hand {
        assert_eq!(view.objects[id].name, state.objects[id].name);
        if chooser == P1 {
            assert_eq!(other.objects[id].name, "Hidden Card");
        }
    }
}

fn commandeer_memories(mut s: GameScenario, spell: ObjectId, target: PlayerId) -> GameRunner {
    const COMMANDEER: &str = "You may exile two blue cards from your hand rather than pay this spell's mana cost.\nGain control of target noncreature spell. You may choose new targets for it. (If that spell is an artifact, enchantment, or planeswalker, the permanent enters under your control.)";
    let commandeer = s
        .add_spell_to_hand_from_oracle(P1, "Commandeer", true, COMMANDEER)
        .with_mana_cost(parse_mtgjson_mana_cost("{5}{U}{U}"))
        .id();
    for _ in 0..7 {
        s.add_basic_land(P1, ManaColor::Blue);
    }
    let mut r = s.build();
    r.cast(spell).target_player(target).commit();
    r.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    r.cast(commandeer).target_object(spell).commit();
    let mut declined = false;
    for _ in 0..12 {
        let action = match r.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice {
                player: P1,
                source_id,
                ..
            } if source_id == commandeer && !declined => {
                declined = true;
                GameAction::DecideOptionalEffect { accept: false }
            }
            WaitingFor::RevealChoice { player: P1, .. } => break,
            ref other => panic!("unexpected prompt: {other:?}"),
        };
        let result = r.act(action).unwrap();
        assert!(!result
            .events
            .iter()
            .any(|e| matches!(e, GameEvent::CardsRevealed { .. })));
    }
    assert!(declined);
    r
}

fn chooser_concedes(card: (&str, &str, &str), count: u32, names: &[&str]) {
    let (mut s, spell, tops) = table(card);
    let top = s.add_land_to_library_top(P2, "Plains").id();
    let hand: Vec<_> = names
        .iter()
        .map(|name| hand_card(&mut s, P2, name))
        .collect();
    let mut r = commandeer_memories(s, spell, P2);
    assert_private_prompt(&r, spell, P1, &hand, count);
    // CR 800.4a + CR 608.2c: control reverts while the spell is still resolving.
    let departure = r.act(GameAction::Concede { player_id: P1 }).unwrap();
    assert_private_prompt(&r, spell, P0, &hand, count);
    assert!(!departure
        .events
        .iter()
        .any(|e| matches!(e, GameEvent::CardsRevealed { .. })));
    let chosen = if count == 2 {
        let issued = issued_selections(&r);
        assert!(issued.contains(&vec![hand[0], hand[1]]));
        assert!(issued.contains(&vec![hand[1], hand[0]]));
        vec![hand[1], hand[0]]
    } else {
        vec![hand[1]]
    };
    let answer = r
        .act(GameAction::SelectCards {
            cards: chosen.clone(),
        })
        .unwrap();
    assert_private_placement(&answer.events, spell);
    assert_settled(&r, spell, tops[0]);
    let state = r.state();
    assert!(state.players[2]
        .library
        .iter()
        .eq(chosen.iter().chain([&top])));
    let retained: Vec<_> = hand.iter().filter(|id| !chosen.contains(id)).collect();
    assert!(state.players[2].hand.iter().eq(retained.iter().copied()));
    let after = filter_state_for_viewer(state, P0);
    for id in retained {
        assert_eq!(after.objects[id].name, state.objects[id].name);
    }
}

#[test]
fn agonizing_memories_reissues_order_when_chooser_concedes() {
    chooser_concedes(AGONIZING, 2, &["Swamp", "Murder"]);
    chooser_concedes(AGONIZING, 2, &["Swamp", "Murder", "Grizzly Bears"]);
}

#[test]
fn painful_memories_reissues_private_look_when_chooser_concedes() {
    chooser_concedes(PAINFUL, 1, &["Swamp", "Murder"]);
}

#[test]
fn agonizing_memories_settles_when_chooser_and_target_concede_together() {
    let (mut s, spell, tops) = table(AGONIZING);
    let hand = ["Swamp", "Murder"].map(|name| hand_card(&mut s, P1, name));
    let mut r = commandeer_memories(s, spell, P1);
    assert_private_prompt(&r, spell, P1, &hand, 2);
    // CR 609.3: control returns, but the whole target hand has left.
    let result = r.act(GameAction::Concede { player_id: P1 }).unwrap();
    for id in hand {
        assert!(result
            .events
            .iter()
            .any(|e| matches!(e, GameEvent::ZoneChanged {
            object_id, from: Some(Zone::Hand), to: Zone::Exile, ..
        } if *object_id == id)));
        assert_eq!(r.state().objects[&id].zone, Zone::Exile);
    }
    assert_private_placement(&result.events, spell);
    assert!(!result
        .events
        .iter()
        .any(|e| matches!(e, GameEvent::ZoneChanged {
        object_id, to: Zone::Library, ..
    } if hand.contains(object_id) || *object_id == spell)));
    assert_settled(&r, spell, tops[0]);
}

#[test]
fn agonizing_memories_offers_both_orders_even_for_a_fixed_pair() {
    for index in 0..2 {
        let (mut s, spell, tops) = table(AGONIZING);
        let [a, b] = ["Swamp", "Murder"].map(|name| hand_card(&mut s, P1, name));
        let mut r = s.build();
        cast(&mut r, spell, P1, &[a, b], 2);
        // CR 101.1 + CR 608.2c: the caster still chooses the first draw.
        let issued = issued_selections(&r);
        assert_eq!(issued, [vec![a, b], vec![b, a]]);
        assert!(!r.state().waiting_for.is_forced_one_option_choice());
        finish(&mut r, spell, P1, tops, &issued[index], &[]);
    }
}

#[test]
fn agonizing_memories_offers_both_orders_of_each_subset() {
    let (mut s, spell, tops) = table(AGONIZING);
    let [a, b, c] = ["Swamp", "Murder", "Grizzly Bears"].map(|name| hand_card(&mut s, P1, name));
    let mut r = s.build();
    cast(&mut r, spell, P1, &[a, b, c], 2);
    // CR 608.2d: every distinct ordered pair from this hand is legal.
    let issued = issued_selections(&r);
    assert_eq!(
        issued,
        [
            vec![a, b],
            vec![a, c],
            vec![b, a],
            vec![b, c],
            vec![c, a],
            vec![c, b]
        ]
    );
    finish(&mut r, spell, P1, tops, &issued[4], &[b]);
}

#[test]
fn agonizing_memories_places_only_the_two_chosen_cards_in_either_order() {
    for attempt in 0..4 {
        let (mut s, spell, tops) = table(AGONIZING);
        let decoy = hand_card(&mut s, P0, "Murder");
        let [land, bolt, bears] =
            ["Swamp", "Lightning Bolt", "Grizzly Bears"].map(|name| hand_card(&mut s, P1, name));
        let mut r = s.build();
        cast(&mut r, spell, P1, &[land, bolt, bears], 2);
        // CR 608.2d: the selection must be two distinct cards from this hand.
        let invalid = match attempt {
            0 => vec![land, land],
            1 => vec![bolt],
            2 => vec![],
            _ => vec![land, decoy],
        };
        assert!(r.act(GameAction::SelectCards { cards: invalid }).is_err());
        let chosen = if attempt % 2 == 0 {
            [bears, land]
        } else {
            [land, bears]
        };
        finish(&mut r, spell, P1, tops, &chosen, &[bolt]);
        assert!(r.state().players[0].hand.contains(&decoy));
    }
    assert_eq!(
        ConfirmedMisparses::committed().class_of("agonizing memories"),
        None
    );
}

#[test]
fn agonizing_memories_can_target_its_controller() {
    let (mut s, spell, tops) = table(AGONIZING);
    let hand = ["Swamp", "Murder"].map(|name| hand_card(&mut s, P0, name));
    let mut r = s.build();
    cast(&mut r, spell, P0, &hand, 2);
    finish(&mut r, spell, P0, tops, &[hand[1], hand[0]], &[]);
}

#[test]
fn agonizing_memories_takes_all_available_cards_from_short_hands() {
    // CR 609.3: an empty hand supplies no card to the placement.
    for n in 0..=1 {
        let (mut s, spell, tops) = table(AGONIZING);
        let hand: Vec<_> = (0..n).map(|_| hand_card(&mut s, P1, "Swamp")).collect();
        let mut r = s.build();
        cast(&mut r, spell, P1, &hand, n);
        if n == 1 {
            assert!(r.state().waiting_for.is_forced_one_option_choice());
            assert_eq!(issued_selections(&r), std::slice::from_ref(&hand));
        }
        finish(&mut r, spell, P1, tops, &hand, &[]);
    }
}

#[test]
fn painful_memories_targets_only_opponents_and_places_one_chosen_card() {
    let (mut s, spell, tops) = table(PAINFUL);
    let hand = ["Swamp", "Murder"].map(|name| hand_card(&mut s, P1, name));
    let mut r = s.build();
    // CR 601.2c: inspect announcement separately from the resolution choice.
    let mut announcement = GameRunner::from_state(r.state().clone());
    announcement
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id: r.state().objects[&spell].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce Painful Memories");
    let WaitingFor::TargetSelection { target_slots, .. } = &announcement.state().waiting_for else {
        panic!("expected target")
    };
    assert_eq!(target_slots.len(), 1);
    assert_eq!(
        target_slots[0].legal_targets,
        [TargetRef::Player(P1), TargetRef::Player(PlayerId(2))]
    );
    cast(&mut r, spell, P1, &hand, 1);
    assert_eq!(issued_selections(&r), [vec![hand[0]], vec![hand[1]]]);
    finish(&mut r, spell, P1, tops, &hand[1..], &hand[..1]);
}

/// CR 608.2d: nine cards make 72 ordered pairs, more than the AI's bounded list
/// holds. The player can still submit the last two cards in either order, and so
/// can a third player who controls that player (CR 724.5).
#[test]
fn agonizing_memories_accepts_every_ordered_pair_from_a_nine_card_hand() {
    let mut s = GameScenario::new_n_player(3, 17);
    s.at_phase(Phase::PreCombatMain);
    let mana = |color, n| vec![ManaUnit::new(color, ObjectId(0), false, vec![]); n];
    s.with_mana_pool(P0, mana(ManaType::Blue, 4));
    s.with_mana_pool(P0, mana(ManaType::Black, 6));
    let braingeyser = hand_card(&mut s, P0, "Braingeyser");
    let (name, cost, text) = AGONIZING;
    let spell = s
        .add_spell_to_hand_from_oracle(P0, name, false, text)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id();
    for name in [
        "Swamp",
        "Murder",
        "Lightning Bolt",
        "Grizzly Bears",
        "Shock",
        "Cancel",
        "Fog",
    ] {
        hand_card(&mut s, P1, name);
    }
    let sentinel = s.add_land_to_library_top(P1, "Forest").id();
    for name in ["Island", "Plains"] {
        s.add_land_to_library_top(P1, name);
    }
    let mut paused = s.build();
    paused.cast(braingeyser).x(2).target_player(P1).resolve();
    let target = &paused.state().players[1];
    let hand: Vec<_> = target.hand.iter().copied().collect();
    assert_eq!(hand.len(), 9);
    assert!(target.library.iter().eq([&sentinel]));

    cast(&mut paused, spell, P1, &hand, 2);
    assert_eq!(issued_selections(&paused).len(), 64);
    for (actor, pair) in [
        (P0, [hand[7], hand[8]]),
        (P0, [hand[8], hand[7]]),
        (P2, [hand[8], hand[7]]),
    ] {
        let mut r = GameRunner::from_state(paused.state().clone());
        if actor != P0 {
            let state = r.state_mut();
            state.turn_decision_controller = Some(actor);
            state.turn_decision_control_timestamp = Some(1);
            state.active_full_turn_control = Some(ActivePlayerControl {
                controller: actor,
                timestamp: 1,
            });
        }
        let repeated = [hand[7]; 2];
        assert!(!submit_ordered_cards(
            &mut r,
            actor,
            (2, 2),
            &hand,
            &repeated
        ));
        assert!(submit_ordered_cards(&mut r, actor, (2, 2), &hand, &pair));
        let state = r.state();
        assert_complete(state);
        assert!(state.players[0].graveyard.contains(&spell));
        assert!(state.players[1]
            .library
            .iter()
            .eq(pair.iter().chain([&sentinel])));
        assert!(state.players[1].hand.iter().eq(&hand[..7]));
    }
}

/// CR 608.2d: each card is one legal answer, and listing the answers doesn't
/// resolve the spell once per card.
#[test]
fn painful_memories_lists_every_card_without_replaying_the_spell() {
    for size in [2, 14] {
        let (mut s, spell, _) = table(PAINFUL);
        let hand: Vec<_> = (0..size).map(|_| hand_card(&mut s, P1, "Swamp")).collect();
        let mut r = s.build();
        cast(&mut r, spell, P1, &hand, 1);

        perf_counters::reset();
        let view = viewer_interaction(&mut r, P0);
        assert_eq!(perf_counters::snapshot().raw_validation_state_clones, 0);
        let [opportunity] = view.opportunities.as_slice() else {
            panic!("expected one interaction, got {:?}", view.opportunities);
        };
        let InteractionOpportunityResponse::ExactChoices { choices } = &opportunity.response else {
            panic!("expected exact choices, got {:?}", opportunity.response);
        };
        let offered: Vec<_> = choices.iter().map(choice_objects).collect();
        let singles: Vec<_> = hand.iter().map(|&card| vec![card]).collect();
        assert_eq!(offered, singles);
        // The first answer is the witness, so the search for one tried no other.
        assert_eq!(
            view.availability,
            InteractionAvailability::ProgressAvailable {
                witness: InteractionSubmission {
                    interaction_id: opportunity.interaction_id.clone(),
                    response: InteractionResponse::Choose {
                        choice_id: choices[0].id.clone(),
                    },
                },
            }
        );
    }
}

/// CR 608.2d: every card in a hand larger than the AI's selection pool is an
/// exact choice, and the last one can be submitted.
#[test]
fn painful_memories_accepts_the_last_card_of_a_fourteen_card_hand() {
    let (mut s, spell, tops) = table(PAINFUL);
    let hand: Vec<_> = (0..14).map(|_| hand_card(&mut s, P1, "Swamp")).collect();
    let mut r = s.build();
    cast(&mut r, spell, P1, &hand, 1);

    bind_interaction_authority(
        r.state_mut(),
        InteractionSessionId("painful-memories".into()),
    )
    .expect("the interaction authority binds");
    let filtered = filter_state_for_viewer(r.state(), P0);
    let view = derive_viewer_interaction(r.state(), &filtered, P0);
    let [opportunity] = view.opportunities.as_slice() else {
        panic!("expected one interaction, got {:?}", view.opportunities);
    };
    let InteractionOpportunityResponse::ExactChoices { choices } = &opportunity.response else {
        panic!("expected exact choices, got {:?}", opportunity.response);
    };
    assert_eq!(choices.len(), 14);
    let last = hand[13].0.to_string();
    let choice = choices
        .iter()
        .find(|choice| {
            choice.surfaces.iter().any(|surface| {
                matches!(surface, InteractionPresentationSurface::Object { reference, .. }
                    if *reference == last)
            })
        })
        .expect("the last card is offered");
    let submission = InteractionSubmission {
        interaction_id: opportunity.interaction_id.clone(),
        response: InteractionResponse::Choose {
            choice_id: choice.id.clone(),
        },
    };
    submit_interaction(r.state_mut(), P0, submission).expect("the last card is accepted");

    assert_settled(&r, spell, tops[0]);
    let target = &r.state().players[1];
    assert!(target.library.iter().eq([&hand[13], &tops[1]]));
    assert!(target.hand.iter().eq(&hand[..13]));
}
