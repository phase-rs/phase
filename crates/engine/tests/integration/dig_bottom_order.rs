//! CR 401.4: the owner orders the bottom pile independently of the keep.
use crate::support::shared_card_db;
use engine::ai_support::legal_actions;
use engine::game::engine::apply;
use engine::game::interaction::derive_viewer_interaction;
use engine::game::players::is_alive;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{
    filter_events_for_viewer, filter_state_for_unseated_viewer, filter_state_for_viewer,
};
use engine::types::ability::EffectKind;
use engine::types::actions::GameAction::{
    self, Concede, DecideOptionalEffect, PassPriority, PlayLand, SelectCards, SetPhaseStops,
};
use engine::types::events::GameEvent;
use engine::types::game_state::{
    ActionResult, GameState, PersistedGameState, PersistedRestoreFinalization, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::log::LogSegment;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const THICKET: &str = "This land enters tapped.\nWhen this land enters, you may look at the top five cards of your library. If you do, reveal up to one basic land card from among them, then put that card on top of your library and the rest on the bottom in any order.\n{T}: Add {G}.";

fn select(cards: &[ObjectId]) -> GameAction {
    SelectCards {
        cards: cards.to_vec(),
    }
}

fn digs(events: &[GameEvent]) -> Vec<ObjectId> {
    events
        .iter()
        .filter_map(|e| match e {
            GameEvent::EffectResolved {
                kind: EffectKind::Dig,
                source_id,
                ..
            } => Some(*source_id),
            _ => None,
        })
        .collect()
}

fn done(state: &GameState, library: &[ObjectId]) {
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if is_alive(state, player))
    );
    assert!(state.stack.is_empty() && state.resolution_stack.is_empty());
    assert!(state.revealed_cards.is_empty() && state.private_look_ids.is_empty());
    assert_eq!(state.private_look_player, None);
    assert!(state.players[0].library.iter().eq(library));
}

fn order(state: &GameState, expected: &[ObjectId]) {
    assert!(
        matches!(&state.waiting_for, WaitingFor::DigBottomOrder { player: P0, cards, .. } if cards == expected)
    );
    assert_eq!(state.private_look_ids, expected);
    assert_eq!(state.private_look_player, Some(P0));
    assert!(state.revealed_cards.is_empty());
}

fn armodon(s: &mut GameScenario) -> ObjectId {
    s.add_creature_to_library_top(P0, "Trained Armodon", 3, 3)
        .id()
}

fn accept_look(r: &mut GameRunner) -> ActionResult {
    r.advance_until_stack_empty();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    r.act(DecideOptionalEffect { accept: true }).unwrap()
}

fn fertile<const N: usize>(seats: u8) -> (GameRunner, ObjectId, [ObjectId; N]) {
    let mut s = GameScenario::new_n_player(seats, 42);
    s.at_phase(Phase::PreCombatMain);
    let land = s
        .add_land_to_hand(P0, "Fertile Thicket")
        .from_oracle_text(THICKET)
        .id();
    let mut ids = std::array::from_fn(|i| {
        let (name, power, toughness) = match N - i {
            2 => return s.add_land_to_library_top(P0, "Forest").as_basic().id(),
            3 => ("Grizzly Bears", 2, 2),
            4 => ("Savannah Lions", 2, 1),
            5 => ("Elite Vanguard", 2, 1),
            _ => return armodon(&mut s),
        };
        s.add_creature_to_library_top(P0, name, power, toughness)
            .id()
    });
    ids.reverse();
    let mut r = s.build();
    let card_id = r.state().objects[&land].card_id;
    r.act(PlayLand {
        object_id: land,
        card_id,
    })
    .unwrap();
    let open = accept_look(&mut r);
    check_dig(&open, land, &[land]);
    assert!(
        matches!(open.waiting_for, WaitingFor::DigChoice { player: P0, cards, selectable_cards, .. } if cards == ids[..N.min(5)] && selectable_cards == [ids[1]])
    );
    (r, land, ids)
}

#[test]
fn fertile_order() {
    let (mut r, _, [a, b, c, d, e, f]) = fertile(3);
    assert!(r.act(select(&[a])).is_err());
    r.act(select(&[b])).unwrap();
    order(r.state(), &[a, c, d, e]);
    assert!(r.state().players[0].library.iter().eq(&[b, a, c, d, e, f]));
    r.act(select(&[c, e, a, d])).unwrap();
    done(r.state(), &[b, f, c, e, a, d]);
}

#[test]
fn munda_order() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let db = shared_card_db().unwrap();
    let munda = s.add_real_card(P0, "Munda, Ambush Leader", Zone::Hand, db);
    for color in [ManaColor::Red, ManaColor::White].repeat(2) {
        s.add_basic_land(P0, color);
    }
    let a = s.add_real_card(P0, "Hada Freeblade", Zone::Library, db);
    let b = s
        .add_creature_to_library_top(P0, "Expedition Envoy", 2, 1)
        .with_subtypes(vec!["Human", "Scout", "Ally"])
        .id();
    let [d, c] = std::array::from_fn(|_| armodon(&mut s));
    let mut r = s.build();
    r.cast(munda).commit().stop_at_optional().resolve();
    accept_look(&mut r);
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::DigChoice { player: P0, selectable_cards, .. } if selectable_cards.as_slice() == [b, a])
    );
    assert!(r.act(select(&[c])).is_err());
    let mut none = GameRunner::from_state(r.state().clone());
    none.act(select(&[])).unwrap();
    order(none.state(), &[c, d, b, a]);
    none.act(select(&[a, b, d, c])).unwrap();
    done(none.state(), &[a, b, d, c]);
    r.act(select(&[a, b])).unwrap();
    order(r.state(), &[c, d]);
    r.act(select(&[d, c])).unwrap();
    done(r.state(), &[a, b, d, c]);
}

fn restored(save: impl serde::Serialize) -> GameState {
    serde_json::from_slice::<PersistedGameState>(&serde_json::to_vec(&save).unwrap())
        .unwrap()
        .prepare_for_restore(PersistedRestoreFinalization::Immediate)
        .unwrap()
        .finalize_immediately()
        .unwrap()
}

fn copies(state: &GameState) -> [GameState; 3] {
    [
        state.clone(),
        restored(state),
        restored(PersistedGameState::capture(state.clone())),
    ]
}

fn check_dig(result: &ActionResult, source: ObjectId, expected: &[ObjectId]) {
    assert_eq!(digs(&result.events), expected);
    let lines = result.log_entries.iter().filter(|line| {
        matches!(&line.segments[..],
            [LogSegment::CardName { object_id, .. }, LogSegment::Text(text)]
            if *object_id == source && text == "'s effect resolves")
    });
    assert_eq!(lines.count(), expected.len());
    assert!(!result
        .events
        .iter()
        .any(|e| matches!(e, GameEvent::ZoneChanged { .. })));
}

#[test]
fn fertile_completion() {
    let (r, land, [a, b, c]) = fertile(3);
    for mut pick in copies(r.state()) {
        check_dig(&apply(&mut pick, P0, select(&[b])).unwrap(), land, &[]);
        for mut bottom in copies(&pick) {
            order(&bottom, &[a, c]);
            check_dig(&apply(&mut bottom, P0, select(&[c, a])).unwrap(), land, &[]);
            done(&bottom, &[b, c, a]);
        }
    }
    let (mut r, land, [a, b]) = fertile(2);
    check_dig(&r.act(select(&[b])).unwrap(), land, &[]);
    done(r.state(), &[b, a]);
}

fn private_order(state: &GameState, cards: &[ObjectId]) {
    let own = filter_state_for_viewer(state, P0);
    assert!(derive_viewer_interaction(state, &own, P0).can_submit);
    order(&own, cards);
    for viewer in [P1, PlayerId(2), PlayerId(99)] {
        let view = if viewer.0 == 99 {
            filter_state_for_unseated_viewer(state)
        } else {
            filter_state_for_viewer(state, viewer)
        };
        assert!(
            matches!(&view.waiting_for, WaitingFor::DigBottomOrder { cards: ids, .. } if ids == &vec![ObjectId(0); cards.len()])
        );
        assert!(view.private_look_ids.is_empty());
        for &id in cards {
            assert_eq!(own.objects[&id].name, state.objects[&id].name);
            assert_eq!(view.objects[&id].name, "Hidden Card");
        }
        let interaction = derive_viewer_interaction(state, &view, viewer);
        assert!(!interaction.can_submit);
        assert_eq!(
            serde_json::to_value(interaction).unwrap()["opportunities"],
            serde_json::json!([])
        );
    }
}

#[test]
fn fertile_zero_kept_private() {
    let (mut r, _, [a, b, c, d, e, f]) = fertile(3);
    let cards = [a, b, c, d, e];
    r.act(select(&[])).unwrap();
    private_order(r.state(), &cards);
    apply(r.state_mut(), P1, SetPhaseStops { stops: vec![] }).unwrap();
    private_order(r.state(), &cards);
    r.act(select(&[e, d, c, b, a])).unwrap();
    done(r.state(), &[f, e, d, c, b, a]);
}

#[test]
fn fertile_order_contract() {
    let (mut r, land, [a, b, c]) = fertile(3);
    r.act(select(&[b])).unwrap();
    let state = r.state();
    private_order(state, &[a, c]);
    let actions = legal_actions(state);
    for cards in [[a, c], [c, a]] {
        assert!(actions.contains(&select(&cards)));
        let mut copy = state.clone();
        apply(&mut copy, P0, select(&cards)).unwrap();
        done(&copy, &[b, cards[0], cards[1]]);
    }
    let before = serde_json::to_value(state).unwrap();
    assert!(apply(r.state_mut(), P1, select(&[a, c])).is_err());
    for bad in [vec![a], vec![a, a], vec![a, b], vec![land, c]] {
        assert!(r.act(select(&bad)).is_err());
        assert_eq!(serde_json::to_value(r.state()).unwrap(), before);
    }
    let result = r.act(select(&[c, a])).unwrap();
    let public = filter_events_for_viewer(&result.events, r.state(), P1);
    let wire = serde_json::to_string(&(public, result.log_entries)).unwrap();
    assert!(!wire.contains("Trained Armodon") && !wire.contains("Grizzly Bears"));
    done(r.state(), &[b, c, a]);
}

// CR 104.3a + CR 800.4a: only the departing owner's pile disappears.
#[test]
fn order_departure() {
    let (mut r, _, [a, b, c]) = fertile(3);
    let mut pick = r.state().clone();
    r.act(select(&[b])).unwrap();
    let mut bottom = r.state().clone();
    for state in [&mut pick, &mut bottom] {
        let result = apply(state, P0, Concede { player_id: P0 }).unwrap();
        assert!(digs(&result.events).is_empty());
        done(state, &[]);
        apply(state, state.priority_player, PassPriority).unwrap();
    }
    r.act(Concede { player_id: P1 }).unwrap();
    order(r.state(), &[a, c]);
    r.act(select(&[c, a])).unwrap();
    done(r.state(), &[b, c, a]);
    let (mut r, _, [_, b, _]) = fertile(2);
    r.act(select(&[b])).unwrap();
    r.act(Concede { player_id: P0 }).unwrap();
    assert!(matches!(r.state().waiting_for, WaitingFor::GameOver { .. }));
    assert!(r.state().private_look_ids.is_empty());
}

fn petals_look(seats: u8) -> (GameRunner, ObjectId, [ObjectId; 4]) {
    let mut s = GameScenario::new_n_player(seats, 42);
    s.at_phase(Phase::PreCombatMain);
    let db = shared_card_db().unwrap();
    let spell = s.add_real_card(P0, "Petals of Insight", Zone::Hand, db);
    for _ in 0..5 {
        s.add_basic_land(P0, ManaColor::Blue);
    }
    let [d, c, b, a] = std::array::from_fn(|_| armodon(&mut s));
    let mut r = s.build();
    let open = r.cast(spell).commit().stop_at_optional().resolve();
    assert_eq!(digs(open.events()), [spell]);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    (r, spell, [a, b, c, d])
}

// CR 608.2m + CR 117.2e: finish the parked instruction before giving priority.
#[test]
fn petals_departure() {
    let (mut r, _, [a, b, c, _]) = petals_look(3);
    r.act(DecideOptionalEffect { accept: true }).unwrap();
    order(r.state(), &[a, b, c]);
    assert!(r.state().active_ability_continuation().is_some());
    assert!(r.state().resolving_stack_entry.is_some());
    let result = r.act(Concede { player_id: P0 }).unwrap();
    assert!(digs(&result.events).is_empty());
    assert!(r.state().active_ability_continuation().is_none());
    assert!(r.state().resolving_stack_entry.is_none());
    done(r.state(), &[]);
    r.act(PassPriority).unwrap();
}

#[test]
fn petals_resume() {
    let (mut r, spell, [a, b, c, d]) = petals_look(2);
    let mut decline = GameRunner::from_state(r.state().clone());
    decline.act(DecideOptionalEffect { accept: false }).unwrap();
    assert_eq!(decline.state().objects[&spell].zone, Zone::Graveyard);
    // An unused look expires at the next action boundary.
    decline.act(PassPriority).unwrap();
    done(decline.state(), &[d]);
    assert!(decline.state().players[0].hand.iter().eq(&[a, b, c]));
    let accepted = r.act(DecideOptionalEffect { accept: true }).unwrap();
    assert_eq!(digs(&accepted.events), [spell]);
    order(r.state(), &[a, b, c]);
    assert!(r.state().players[0].hand.is_empty());
    assert_eq!(r.state().objects[&spell].zone, Zone::Stack);
    assert!(r.state().active_ability_continuation().is_some());
    let mut state = restored(PersistedGameState::capture(r.state().clone()));
    let answer = apply(&mut state, P0, select(&[c, a, b])).unwrap();
    assert!(digs(&answer.events).is_empty());
    done(&state, &[d, c, a, b]);
    assert!(state.players[0].hand.iter().eq(&[spell]));
}
