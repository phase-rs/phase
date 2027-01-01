//! CR 401.4: the owner orders the bottom pile independently of the keep.
use crate::support::shared_card_db;
use engine::ai_support::legal_actions;
use engine::game::combat::AttackTarget;
use engine::game::engine::apply;
use engine::game::interaction::derive_viewer_interaction;
use engine::game::object_reads::Reader;
use engine::game::players::is_alive;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{
    filter_events_for_viewer, filter_state_for_unseated_viewer, filter_state_for_viewer,
};
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction::{
    self, ChooseReplacement, ChooseTarget, ChooseZoneOpponentChooser, Concede,
    DecideOptionalEffect, PassPriority, PlayLand, SelectCards, SelectTargets, SetPhaseStops,
};
use engine::types::counter::{parse_counter_type, CounterType};
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    ActionResult, GameState, PersistedGameState, PersistedRestoreFinalization, RandomDraw,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::log::LogSegment;
use engine::types::mana::ManaColor::{self, Black, Blue, Green, Red, White};
use engine::types::mana::{ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone::{self, Battlefield, Hand, Library};
use rand::seq::SliceRandom;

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

fn printed(s: &mut GameScenario, p: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(p, name, zone, shared_card_db().unwrap())
}

fn table(colors: impl IntoIterator<Item = ManaColor>, n: usize) -> GameScenario {
    let mut s = GameScenario::new_n_player(2, 366);
    s.at_phase(Phase::PreCombatMain);
    for color in colors {
        s.add_basic_land(P0, color);
    }
    for _ in 0..n {
        armodon(&mut s);
    }
    s
}

fn pile(r: &GameRunner) -> Vec<ObjectId> {
    r.state().players[0].library.iter().copied().collect()
}

fn cream(name: &str, n: usize, responses: &[&str], owner: PlayerId) -> (GameRunner, ObjectId) {
    let mut s = table([Green, Green, Green, Green, Green, Black, Black, Black], n);
    let source = printed(&mut s, owner, "Cream of the Crop", Battlefield);
    printed(&mut s, P0, "Ancient Brontodon", Battlefield);
    let body = printed(&mut s, P0, name, Hand);
    let spells: Vec<_> = responses
        .iter()
        .map(|name| printed(&mut s, P0, name, Hand))
        .collect();
    let mut r = s.build();
    r.cast(body).commit();
    r.pass_both_players();
    assert_eq!(r.state().objects[&body].zone, Battlefield);
    assert_eq!(r.state().stack.len(), usize::from(owner == P0));
    for id in spells {
        r.cast(id).target_object(body).commit();
        r.resolve_top();
        assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
    }
    (r, source)
}

fn private_keep(r: &GameRunner, expected: &[ObjectId], up: bool) {
    let own = filter_state_for_viewer(r.state(), P0);
    let other = filter_state_for_viewer(r.state(), P1);
    assert!(
        matches!(&own.waiting_for, WaitingFor::DigChoice { player: P0, cards, keep_count: 1, up_to, selectable_cards, .. }
        if cards == expected && selectable_cards == expected && *up_to == up)
    );
    for id in expected {
        assert_eq!(own.objects[id].name, r.state().objects[id].name);
        assert_eq!(other.objects[id].name, "Hidden Card");
    }
}

// CR 603.5 + CR 118.12: only the look is optional.
#[test]
fn cream_accept_decline() {
    let (mut r, source) = cream("Trained Armodon", 5, &[], P0);
    let ids = pile(&r);
    let [a, b, c, d, e]: [_; 5] = ids.as_slice().try_into().unwrap();
    r.resolve_top();
    let hidden = filter_state_for_viewer(r.state(), P0);
    let unseen = |id: &ObjectId| hidden.objects[id].name == "Hidden Card";
    assert!(ids.iter().all(unseen));
    let mut no = GameRunner::from_state(r.state().clone());
    let decline = no.act(DecideOptionalEffect { accept: false }).unwrap();
    assert!(digs(&decline.events).is_empty());
    done(no.state(), &ids);
    let rng = r.state().rng.get_word_pos();
    check_dig(&accept_look(&mut r), source, &[source]);
    private_keep(&r, &[a, b, c], false);
    for bad in [vec![], vec![a, b], vec![d]] {
        assert!(r.act(select(&bad)).is_err());
    }
    check_dig(&r.act(select(&[b])).unwrap(), source, &[]);
    order(r.state(), &[a, c]);
    assert_eq!(pile(&r), [b, a, c, d, e]);
    check_dig(&r.act(select(&[c, a])).unwrap(), source, &[]);
    done(r.state(), &[b, d, e, c, a]);
    assert_eq!(r.state().rng.get_word_pos(), rng);
    let (r, _) = cream("Trained Armodon", 5, &[], P1);
    done(r.state(), &ids);
}

// CR 608.2h: the creature's current power, or its last known power once it has left.
#[test]
fn cream_bounds() {
    let cases: [(_, _, &[&str], _); 5] = [
        ("Wall of Wood", 3, &[], 0),
        ("Memnite", 4, &[], 1),
        ("Grizzly Bears", 5, &[], 2),
        ("Grizzly Bears", 6, &["Giant Growth"], 5),
        ("Grizzly Bears", 6, &["Giant Growth", "Murder"], 5),
    ];
    for (name, n, responses, seen) in cases {
        let (mut r, source) = cream(name, n, responses, P0);
        let ids = pile(&r);
        check_dig(&accept_look(&mut r), source, &[source]);
        let mut expected = ids[seen..].to_vec();
        if seen > 0 {
            private_keep(&r, &ids[..seen], false);
            let mut rest = ids[..seen].to_vec();
            let kept = rest.remove(usize::from(seen > 1));
            r.act(select(&[kept])).unwrap();
            expected.insert(0, kept);
            if rest.len() > 1 {
                order(r.state(), &rest);
                rest.reverse();
                r.act(select(&rest)).unwrap();
            }
            expected.extend(rest);
        }
        done(r.state(), &expected);
    }
}

fn random_pick(r: &mut GameRunner, n: usize, keep: &[ObjectId], dest: Zone) {
    let ids = pile(r);
    let mut rng = r.state().rng.clone();
    let mut rest = ids[..n].to_vec();
    rest.retain(|id| !keep.contains(id));
    let before = rest.clone();
    rest.shuffle(rng.draw(RandomDraw::Placement));
    assert_ne!(rest, before);
    let mut expected = ids[n..].to_vec();
    expected.extend(rest);
    assert!(digs(&r.act(select(keep)).unwrap().events).is_empty());
    if dest == Library {
        expected.splice(..0, keep.iter().copied());
        let draw = (n == 5).then(|| expected.remove(0));
        assert!(r.state().players[0].hand.iter().copied().eq(draw));
    } else if let [id] = keep {
        assert_eq!(r.state().objects[id].zone, dest);
    }
    done(r.state(), &expected);
    assert_eq!(r.state().rng.get_word_pos(), rng.get_word_pos());
}

// CR 305.6 + CR 121.1: five types draw the new top, even with no keep.
#[test]
fn nael_domain() {
    for (n, blocked) in [(3, false), (5, false), (5, true)] {
        let colors = [White, Blue, Black, Red, Green];
        let mut s = table(colors[..n].iter().copied().cycle().take(5), 7);
        let nael = printed(&mut s, P0, "Nael, Avizoa Aeronaut", Battlefield);
        let blocker = printed(&mut s, P1, "Air Elemental", Battlefield);
        let mut r = s.build();
        let ids = pile(&r);
        r.advance_to_combat();
        r.declare_attackers(&[(nael, AttackTarget::Player(P1))])
            .unwrap();
        if matches!(r.state().waiting_for, WaitingFor::Priority { .. }) {
            r.pass_both_players();
        }
        let block = blocked.then_some((blocker, nael));
        r.declare_blockers(block.as_slice()).unwrap();
        let combat = r.combat_damage();
        assert!(r.state().players[0].hand.is_empty());
        if blocked {
            assert!(digs(combat.events()).is_empty());
            done(r.state(), &ids);
            continue;
        }
        assert_eq!(digs(combat.events()), [nael]);
        private_keep(&r, &ids[..n], true);
        assert!(r.act(select(&ids[..2])).is_err());
        let mut pass = GameRunner::from_state(r.state().clone());
        random_pick(&mut r, n, &ids[1..2], Library);
        random_pick(&mut pass, n, &[], Library);
    }
}

// CR 608.2c: "on the bottom in a random order" without "of your library".
#[test]
fn random_rest() {
    const LOOT: &str = "Loot, Exuberant Explorer";
    for (name, origin, n, hit, dest) in [
        (LOOT, Battlefield, 6, "Craw Wurm", Battlefield),
        ("Kaslem's Stonetree", Hand, 6, "Plains", Battlefield),
        ("There's Coffee in that Nebula", Hand, 5, "Plains", Hand),
    ] {
        let mut s = table([Green, Green, Green, Green, White, White], 0);
        let source = printed(&mut s, P0, name, origin);
        let miss = printed(&mut s, P0, "Ancient Brontodon", Library);
        let chosen = printed(&mut s, P0, hit, Library);
        for _ in 0..6 {
            printed(&mut s, P0, "Murder", Library);
        }
        let mut r = s.build();
        let ids = pile(&r);
        if origin == Battlefield {
            r.activate(source, 0).resolve();
            assert!(r.state().objects[&source].tapped);
        } else {
            r.cast(source).resolve();
        }
        assert!(
            matches!(&r.state().waiting_for, WaitingFor::DigChoice { player: P0, cards, selectable_cards, .. }
            if cards == &ids[..n] && selectable_cards == &[chosen])
        );
        assert!(r.act(select(&[miss])).is_err());
        let mut pass = GameRunner::from_state(r.state().clone());
        random_pick(&mut r, n, &[chosen], dest);
        let tapped = origin == Hand && dest == Battlefield;
        assert_eq!(r.state().objects[&chosen].tapped, tapped);
        random_pick(&mut pass, n, &[], dest);
    }
}

const AUGURY: &str = "Look at the top three cards of your library. Put one of them into your hand and the rest on the bottom of your library in any order. Proliferate. (Choose any number of permanents and/or players, then give each another counter of each kind already there.)";

/// The second of three cards is kept; `owner` has a creature with a +1/+1 counter.
fn augury(seats: u8, owner: PlayerId) -> (GameRunner, ObjectId, [ObjectId; 4]) {
    let mut s = GameScenario::new_n_player(seats, 42);
    s.at_phase(Phase::PreCombatMain);
    for _ in 0..2 {
        s.add_basic_land(P0, Blue);
    }
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Experimental Augury", true, AUGURY)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 1,
        })
        .id();
    let grown = s
        .add_creature(owner, "Grizzly Bears", 2, 2)
        .with_plus_counters(1)
        .id();
    let mut ids: [ObjectId; 4] = std::array::from_fn(|_| armodon(&mut s));
    ids.reverse();
    let mut r = s.build();
    r.cast(spell).resolve();
    private_keep(&r, &ids[..3], false);
    r.act(select(&ids[1..2])).unwrap();
    assert_eq!(r.state().objects[&ids[1]].zone, Hand);
    order(r.state(), &[ids[0], ids[2]]);
    assert_eq!(plus(r.state(), grown), 1);
    (r, grown, ids)
}

fn plus(state: &GameState, id: ObjectId) -> u32 {
    state.objects[&id].counters(Reader::Outside)[&CounterType::Plus1Plus1]
}

fn proliferated(state: &mut GameState, grown: ObjectId, library: &[ObjectId]) {
    let targets = vec![TargetRef::Object(grown)];
    assert!(
        matches!(&state.waiting_for, WaitingFor::ProliferateChoice { player: P0, eligible } if *eligible == targets)
    );
    assert_eq!(plus(state, grown), 1);
    apply(state, P0, SelectTargets { targets }).unwrap();
    assert_eq!(plus(state, grown), 2);
    done(state, library);
}

// CR 401.4 + CR 608.2c: the rest is ordered before the next instruction.
#[test]
fn augury_order_contract() {
    let (mut r, grown, [a, b, c, d]) = augury(3, P0);
    private_order(r.state(), &[a, c]);
    let actions = legal_actions(r.state());
    for cards in [[a, c], [c, a]] {
        assert!(actions.contains(&select(&cards)));
        for mut state in copies(r.state()) {
            order(&state, &[a, c]);
            apply(&mut state, P0, select(&cards)).unwrap();
            proliferated(&mut state, grown, &[d, cards[0], cards[1]]);
        }
    }
    assert!(apply(r.state_mut(), P1, select(&[a, c])).is_err());
    for bad in [vec![a], vec![a, a], vec![a, b], vec![a, d]] {
        assert!(r.act(select(&bad)).is_err());
    }
    order(r.state(), &[a, c]);
}

const P2: PlayerId = PlayerId(2);

/// `elector` names who proliferates for a player who left, among `seats`; `elected` does.
fn elect(state: &mut GameState, elector: PlayerId, seats: &[PlayerId], elected: PlayerId) {
    assert!(
        matches!(&state.waiting_for, WaitingFor::ChooseFromZoneOpponentChooser { player, candidates, .. }
        if *player == elector && candidates == seats)
    );
    let bystander = *seats.iter().find(|&&seat| seat != elector).unwrap();
    let vote = ChooseZoneOpponentChooser { opponent: elected };
    assert!(apply(state, bystander, vote.clone()).is_err());
    apply(state, elector, vote).unwrap();
}

/// `chooser` is asked to proliferate among `grown` alone, does, and the spell is done.
fn proliferated_by(state: &mut GameState, chooser: PlayerId, grown: ObjectId) {
    let targets = vec![TargetRef::Object(grown)];
    assert!(
        matches!(&state.waiting_for, WaitingFor::ProliferateChoice { player, eligible }
        if *player == chooser && *eligible == targets)
    );
    assert_eq!(plus(state, grown), 1);
    apply(state, chooser, SelectTargets { targets }).unwrap();
    assert_eq!(plus(state, grown), 2);
    assert!(state.resolving_stack_entry.is_none());
    done(state, &[]);
    let player = state.priority_player;
    apply(state, player, PassPriority).unwrap();
}

// CR 800.4g + CR 800.4h + CR 608.2m: the spell of a player who left while ordering still
// proliferates. The next player in turn order names who makes the choice.
#[test]
fn augury_departure() {
    let (r, grown, [a, _, c, d]) = augury(3, P1);
    let mut state = r.state().clone();
    apply(&mut state, P1, Concede { player_id: P1 }).unwrap();
    order(&state, &[a, c]);
    apply(&mut state, P0, select(&[c, a])).unwrap();
    done(&state, &[d, c, a]);
    let mut state = r.state().clone();
    assert!(state.active_ability_continuation().is_some());
    apply(&mut state, P0, Concede { player_id: P0 }).unwrap();
    for elected in [P1, P2] {
        for mut state in copies(&state) {
            elect(&mut state, P1, &[P1, P2], elected);
            for mut state in copies(&state) {
                proliferated_by(&mut state, elected, grown);
            }
        }
    }
    // Choosing nothing stays legal (CR 701.34a).
    elect(&mut state, P1, &[P1, P2], P1);
    apply(&mut state, P1, SelectTargets { targets: vec![] }).unwrap();
    assert_eq!(plus(&state, grown), 1);
    done(&state, &[]);
}

// CR 800.4a + CR 609.3: with no counter left in the game there is nothing to choose.
#[test]
fn augury_departure_with_the_only_counter() {
    let (mut r, _, _) = augury(3, P0);
    r.act(Concede { player_id: P0 }).unwrap();
    assert!(r.state().resolving_stack_entry.is_none());
    done(r.state(), &[]);
}

// CR 800.4g + CR 800.4h: each later departure puts the choice to the players still in the game.
#[test]
fn augury_later_departures() {
    let p3 = PlayerId(3);
    let (r, grown, _) = augury(4, P2);
    let mut open = r.state().clone();
    apply(&mut open, P0, Concede { player_id: P0 }).unwrap();

    // The elector leaves.
    let mut state = open.clone();
    apply(&mut state, P1, Concede { player_id: P1 }).unwrap();
    elect(&mut state, P2, &[P2, p3], p3);
    proliferated_by(&mut state, p3, grown);

    // A candidate leaves.
    let mut state = open.clone();
    apply(&mut state, p3, Concede { player_id: p3 }).unwrap();
    elect(&mut state, P1, &[P1, P2], P2);
    proliferated_by(&mut state, P2, grown);

    // The elected player leaves.
    let mut state = open.clone();
    elect(&mut state, P1, &[P1, P2, p3], P1);
    apply(&mut state, P1, Concede { player_id: P1 }).unwrap();
    elect(&mut state, P2, &[P2, p3], P2);
    proliferated_by(&mut state, P2, grown);

    // The only creature with a counter leaves with its owner.
    apply(&mut open, P2, Concede { player_id: P2 }).unwrap();
    assert!(open.resolving_stack_entry.is_none());
    done(&open, &[]);
}

// CR 800.4g: the same when the player leaves after ordering, at the proliferate choice itself.
#[test]
fn augury_departure_while_proliferating() {
    let (mut r, grown, [a, _, c, _]) = augury(3, P1);
    r.act(select(&[a, c])).unwrap();
    r.act(Concede { player_id: P0 }).unwrap();
    let mut state = r.state().clone();
    elect(&mut state, P1, &[P1, P2], P2);
    proliferated_by(&mut state, P2, grown);
}

// CR 800.4a + CR 701.34a: a player who leaves while another player proliferates can't be
// chosen. The player making the choice keeps it, whether elected or the spell's controller.
#[test]
fn a_poisoned_player_leaves_while_another_proliferates() {
    let p3 = PlayerId(3);
    let mut s = GameScenario::new_n_player(4, 42);
    s.at_phase(Phase::PreCombatMain);
    let elf = printed(&mut s, P0, "Glistener Elf", Battlefield);
    for _ in 0..2 {
        s.add_basic_land(P1, Blue);
    }
    let spell = s
        .add_spell_to_hand_from_oracle(P1, "Experimental Augury", true, AUGURY)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 1,
        })
        .id();
    let stolen = s
        .add_creature(p3, "Grizzly Bears", 2, 2)
        .with_plus_counters(1)
        .id();
    for _ in 0..4 {
        s.add_card_to_library_top(P1, "Trained Armodon");
    }
    let mut r = s.build();
    r.advance_to_combat();
    r.declare_attackers(&[(elf, AttackTarget::Player(p3))])
        .unwrap();
    r.combat_damage();
    r.declare_blockers(&[]).unwrap();
    r.combat_damage();
    assert_eq!(r.state().players[3].poison_counters, 1);
    r.act(PassPriority).unwrap();
    r.cast(spell).resolve();
    let look = r.state().waiting_for.clone();
    let WaitingFor::DigChoice {
        player: P1, cards, ..
    } = look
    else {
        panic!("the caster looks: {look:?}");
    };
    r.act(select(&cards[1..2])).unwrap();
    let rest = [cards[0], cards[2]];

    let mut ordered = r.state().clone();
    apply(&mut ordered, P1, select(&rest)).unwrap();
    let mut elected = r.state().clone();
    apply(&mut elected, P1, Concede { player_id: P1 }).unwrap();
    elect(&mut elected, P2, &[P0, P2, p3], P2);

    for (mut state, chooser) in [(ordered, P1), (elected, P2)] {
        let both = [TargetRef::Object(stolen), TargetRef::Player(p3)];
        assert!(
            matches!(&state.waiting_for, WaitingFor::ProliferateChoice { player, eligible }
            if *player == chooser && both.iter().all(|target| eligible.contains(target)))
        );
        apply(&mut state, p3, Concede { player_id: p3 }).unwrap();
        for mut state in copies(&state) {
            assert!(
                matches!(&state.waiting_for, WaitingFor::ProliferateChoice { player, eligible }
                if *player == chooser && eligible.is_empty())
            );
            for target in both.clone() {
                let targets = vec![target];
                assert!(apply(&mut state, chooser, SelectTargets { targets }).is_err());
            }
            assert!(!legal_actions(&state).is_empty());
            apply(&mut state, chooser, SelectTargets { targets: vec![] }).unwrap();
            assert!(state.resolving_stack_entry.is_none());
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        }
    }
}

const BLOOD_PRICE: &str = "Look at the top four cards of your library. Put two of them into your hand and the rest on the bottom of your library in any order. You lose 2 life.";
const ASPIRANT: &str = "Whenever you proliferate, each opponent loses 2 life and you gain 2 life.";
const COMMANDEER: &str = "You may exile two blue cards from your hand rather than pay this spell's mana cost.\nGain control of target noncreature spell. You may choose new targets for it.";

/// P0 casts the spell, P1 gains control of it with Commandeer and keeps the first `keep`
/// cards of their own library, then is asked to order the rest. `owner` has a creature with
/// a +1/+1 counter.
fn stolen(
    name: &str,
    text: &str,
    keep: usize,
    owner: PlayerId,
    mut s: GameScenario,
) -> (GameRunner, ObjectId, ObjectId) {
    s.at_phase(Phase::PreCombatMain);
    let mut free = |player, name: &str, text: &str| {
        s.add_spell_to_hand_from_oracle(player, name, true, text)
            .with_mana_cost(ManaCost::zero())
            .id()
    };
    let spell = free(P0, name, text);
    let commandeer = free(P1, "Commandeer", COMMANDEER);
    let grown = s
        .add_creature(owner, "Grizzly Bears", 2, 2)
        .with_plus_counters(1)
        .id();
    for _ in 0..5 {
        s.add_creature_to_library_top(P1, "Trained Armodon", 3, 3);
    }
    let mut r = s.build();
    r.cast(spell).commit();
    r.act(PassPriority).unwrap();
    r.cast(commandeer).target_object(spell).commit();
    let looked = loop {
        let action = match &r.state().waiting_for {
            WaitingFor::Priority { .. } => PassPriority,
            WaitingFor::OptionalEffectChoice { player: P1, .. } => {
                DecideOptionalEffect { accept: false }
            }
            WaitingFor::DigChoice {
                player: P1, cards, ..
            } => break cards.clone(),
            other => panic!("unexpected prompt {other:?}"),
        };
        r.act(action).unwrap();
    };
    assert_eq!(r.state().objects[&spell].controller, P1);
    r.act(select(&looked[..keep])).unwrap();
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::DigBottomOrder { player: P1, cards, .. } if cards == &looked[keep..])
    );
    (r, spell, grown)
}

/// P1 submits the bottom order as offered.
fn thief_orders(state: &mut GameState) {
    let WaitingFor::DigBottomOrder { cards, .. } = state.waiting_for.clone() else {
        panic!("unexpected prompt {:?}", state.waiting_for);
    };
    apply(state, P1, select(&cards)).unwrap();
}

// CR 800.4a + CR 109.5: the thief's control ends as they leave, so "you" is the caster again.
#[test]
fn stolen_blood_price_departure() {
    let (r, spell, _) = stolen(
        "Blood Price",
        BLOOD_PRICE,
        2,
        P2,
        GameScenario::new_n_player(3, 42),
    );
    let life = |state: &GameState| [P0, P1, P2].map(|p| state.players[p.0 as usize].life);
    let mut stays = r.state().clone();
    thief_orders(&mut stays);
    assert_eq!(life(&stays), [20, 18, 20]);
    for mut state in copies(r.state()) {
        apply(&mut state, P1, Concede { player_id: P1 }).unwrap();
        assert_eq!(life(&state)[0], 18);
        assert_eq!(life(&state)[2], 20);
        assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
        done(&state, &[]);
    }
}

// The caster also makes the stolen spell's proliferate choice, whichever prompt the thief left at.
#[test]
fn stolen_augury_departure() {
    let (r, _, grown) = stolen(
        "Experimental Augury",
        AUGURY,
        1,
        P2,
        GameScenario::new_n_player(3, 42),
    );
    let mut ordered = r.state().clone();
    thief_orders(&mut ordered);
    assert!(matches!(
        ordered.waiting_for,
        WaitingFor::ProliferateChoice { player: P1, .. }
    ));
    for mut state in [r.state().clone(), ordered] {
        apply(&mut state, P1, Concede { player_id: P1 }).unwrap();
        proliferated_by(&mut state, P0, grown);
    }
}

// The thief leaves with the only counter: the caster still proliferates, which Scheming
// Aspirant sees (CR 603.2 + CR 701.34a), whichever prompt the thief left at.
#[test]
fn stolen_augury_departure_with_the_only_counter() {
    let mut s = GameScenario::new_n_player(3, 42);
    s.add_creature_from_oracle(P0, "Scheming Aspirant", 1, 3, ASPIRANT);
    let (r, _, _) = stolen("Experimental Augury", AUGURY, 1, P1, s);
    let mut ordered = r.state().clone();
    thief_orders(&mut ordered);
    for state in [r.state().clone(), ordered] {
        let mut r = GameRunner::from_state(state);
        r.act(Concede { player_id: P1 }).unwrap();
        r.advance_until_stack_empty();
        assert_eq!(r.state().players[0].life, 22);
        assert_eq!(r.state().players[2].life, 18);
        done(r.state(), &[]);
    }
}

// CR 800.4a + CR 608.2m: a player who has left is not offered a "you may". Which card
// Zurgo and Ojutai's offer names is a listed misparse; this asks only who gets it.
#[test]
fn zurgo_departure() {
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    let zurgo = printed(&mut s, P0, "Zurgo and Ojutai", Battlefield);
    printed(&mut s, P1, "Air Elemental", Battlefield);
    let mut ids: [ObjectId; 4] = std::array::from_fn(|_| armodon(&mut s));
    ids.reverse();
    let [a, b, c, _] = ids;
    let mut r = s.build();
    r.advance_to_combat();
    r.declare_attackers(&[(zurgo, AttackTarget::Player(P1))])
        .unwrap();
    // Stops at the block declaration, then at the look.
    r.combat_damage();
    r.declare_blockers(&[]).unwrap();
    r.combat_damage();
    private_keep(&r, &[a, b, c], false);
    r.act(select(&[b])).unwrap();
    order(r.state(), &[a, c]);
    let mut stays = r.state().clone();
    apply(&mut stays, P0, select(&[c, a])).unwrap();
    assert!(matches!(
        stays.waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    r.act(Concede { player_id: P0 }).unwrap();
    assert!(r.state().active_ability_continuation().is_none());
    assert!(r.state().resolving_stack_entry.is_none());
    done(r.state(), &[]);
    r.act(PassPriority).unwrap();
}

/// A four-player game at the bottom ordering of a look by P1's creature, which P0 borrowed with
/// Act of Treason: Zurgo and Ojutai, the only printed ordered look followed by a "you may", or
/// an invented one whose look ends in `may`. The second of three cards is kept.
fn borrowed(may: Option<&str>) -> (GameState, ObjectId, [ObjectId; 2]) {
    let mut s = GameScenario::new_n_player(4, 42);
    s.at_phase(Phase::PreCombatMain);
    for _ in 0..3 {
        s.add_basic_land(P0, Red);
    }
    let lent = match may {
        None => printed(&mut s, P1, "Zurgo and Ojutai", Battlefield),
        Some(may) => {
            let text = format!("Whenever this creature deals combat damage to a player, look at the top three cards of your library. Put one of them into your hand and the rest on the bottom of your library in any order. {may}");
            s.add_creature_from_oracle(P1, "Lent Scout", 2, 2, &text)
                .id()
        }
    };
    let treason = printed(&mut s, P0, "Act of Treason", Hand);
    let mut ids: [ObjectId; 4] = std::array::from_fn(|_| armodon(&mut s));
    ids.reverse();
    let [a, b, c, _] = ids;
    let mut r = s.build();
    r.cast(treason).target_object(lent).resolve();
    r.advance_to_combat();
    r.declare_attackers(&[(lent, AttackTarget::Player(P2))])
        .unwrap();
    r.combat_damage();
    private_keep(&r, &[a, b, c], false);
    r.act(select(&[b])).unwrap();
    order(r.state(), &[a, c]);
    (r.state().clone(), lent, [a, c])
}

/// `chooser` is asked the departed player's "may", and the trigger is done either way.
fn offered_to(state: &GameState, chooser: PlayerId) {
    for accept in [true, false] {
        for mut state in copies(state) {
            assert!(
                matches!(&state.waiting_for, WaitingFor::OptionalEffectChoice { player, may_trigger_key: None, .. }
                if *player == chooser)
            );
            let choice = DecideOptionalEffect { accept };
            let other = state.players.iter().map(|player| player.id);
            for other in other.filter(|&other| other != chooser) {
                assert!(apply(&mut state.clone(), other, choice.clone()).is_err());
            }
            apply(&mut state, chooser, choice).unwrap();
            assert!(state.resolving_stack_entry.is_none());
            done(&state, &[]);
            let player = state.priority_player;
            apply(&mut state, player, PassPriority).unwrap();
        }
    }
}

// CR 800.4g + CR 800.4h: a later "you may" of a player who left while ordering, or at the
// offer itself, is answered by the player the next one in turn order names. What Zurgo and
// Ojutai's offer names is a listed misparse; this asks only who gets it.
#[test]
fn borrowed_zurgo_departure() {
    let p3 = PlayerId(3);
    let (ordering, _, [a, c]) = borrowed(None);
    let mut offered = ordering.clone();
    apply(&mut offered, P0, select(&[c, a])).unwrap();
    assert!(matches!(
        offered.waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    for mut open in [ordering, offered] {
        apply(&mut open, P0, Concede { player_id: P0 }).unwrap();
        for mut state in copies(&open) {
            elect(&mut state, P1, &[P1, P2, p3], p3);
            offered_to(&state, p3);
        }

        // The elector leaves with Zurgo and Ojutai: nothing is left to return.
        let mut state = open.clone();
        apply(&mut state, P1, Concede { player_id: P1 }).unwrap();
        assert!(state.resolving_stack_entry.is_none());
        done(&state, &[]);

        // A candidate leaves.
        let mut state = open.clone();
        apply(&mut state, p3, Concede { player_id: p3 }).unwrap();
        elect(&mut state, P1, &[P1, P2], P2);
        offered_to(&state, P2);

        // So it goes once another player has been elected.
        elect(&mut open, P1, &[P1, P2, p3], P2);
        let mut state = open.clone();
        apply(&mut state, P1, Concede { player_id: P1 }).unwrap();
        assert!(state.resolving_stack_entry.is_none());
        done(&state, &[]);

        // A bystander leaves, or the elected player does.
        let mut state = open.clone();
        apply(&mut state, p3, Concede { player_id: p3 }).unwrap();
        offered_to(&state, P2);
        apply(&mut open, P2, Concede { player_id: P2 }).unwrap();
        elect(&mut open, P1, &[P1, p3], P1);
        offered_to(&open, P1);
    }
}

// CR 800.4g: taking the option does what it says, and declining it doesn't. Nobody is asked
// where only the departed player could draw the card or make the choice that follows, and "if
// you don't" applies.
#[test]
fn a_departed_controllers_optional_instruction() {
    let lives = |state: &GameState| [P1, P2, PlayerId(3)].map(|p| state.players[p.0 as usize].life);
    let before = [20, 18, 20];
    let after = [19, 17, 19];
    let departures = |may: &str| {
        let (ordering, lent, rest) = borrowed(Some(may));
        let mut offered = ordering.clone();
        apply(&mut offered, P0, select(&rest)).unwrap();
        let states = [ordering, offered].map(|mut state| {
            apply(&mut state, P0, Concede { player_id: P0 }).unwrap();
            state
        });
        (states, lent)
    };
    let (states, lent) = departures(
        "You may return this creature to its owner's hand. If you do, each player loses 1 life.",
    );
    for mut state in states {
        elect(&mut state, P1, &[P1, P2, PlayerId(3)], P2);
        for (accept, zone, life) in [(true, Hand, after), (false, Battlefield, before)] {
            let mut state = state.clone();
            apply(&mut state, P2, DecideOptionalEffect { accept }).unwrap();
            assert_eq!(state.objects[&lent].zone, zone);
            assert_eq!(lives(&state), life);
            done(&state, &[]);
        }
    }
    for (may, life) in [
        (
            "You may draw a card. If you don't, each player loses 1 life.",
            after,
        ),
        (
            "You may return this creature to its owner's hand. If you do, choose an opponent. That player draws a card.",
            before,
        ),
    ] {
        let (states, lent) = departures(may);
        for state in states {
            assert_eq!(lives(&state), life);
            assert_eq!(state.objects[&lent].zone, Battlefield);
            assert!(state.resolving_stack_entry.is_none());
            done(&state, &[]);
        }
    }
}

// CR 800.4g: the same at a trigger's own "you may", for an instruction about another player's
// creature.
#[test]
fn a_departed_controllers_offer_about_another_players_creature() {
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    let homunculus = s
        .add_creature_to_hand_from_oracle(P0, "Jeering Homunculus", 1, 1, "Defender\nWhen this creature enters, you may goad target creature. (Until your next turn, that creature attacks each combat if able and attacks a player other than you if able.)")
        .with_mana_cost(ManaCost::zero())
        .id();
    let bears = s.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut r = s.build();
    r.cast(homunculus).commit();
    loop {
        let action = match &r.state().waiting_for {
            WaitingFor::Priority { .. } => PassPriority,
            WaitingFor::TriggerTargetSelection { .. } => ChooseTarget {
                target: Some(TargetRef::Object(bears)),
            },
            WaitingFor::OptionalEffectChoice { player: P0, .. } => break,
            other => panic!("unexpected prompt {other:?}"),
        };
        r.act(action).unwrap();
    }
    r.act(Concede { player_id: P0 }).unwrap();
    for accept in [true, false] {
        let mut state = r.state().clone();
        elect(&mut state, P1, &[P1, P2], P2);
        apply(&mut state, P2, DecideOptionalEffect { accept }).unwrap();
        assert_eq!(!state.objects[&bears].goaded_by.is_empty(), accept);
        assert!(state.resolving_stack_entry.is_none());
    }
}

// CR 608.2m + CR 608.2n: a spell whose controller leaves at its "you may" goes on, and is
// reported resolved once, whether the option is gone or another player takes it. No printed
// spell orders a look and then asks; Zurgo and Ojutai's trigger is the nearest.
#[test]
fn a_spell_resolves_after_its_controller_leaves_at_the_offer() {
    for (may, elects) in [
        (
            "You may draw a card. If you don't, each player loses 1 life.",
            false,
        ),
        (
            "You may destroy all creatures. If you do, each player loses 1 life.",
            true,
        ),
    ] {
        let mut s = GameScenario::new_n_player(3, 42);
        s.at_phase(Phase::PreCombatMain);
        let text = format!("Look at the top three cards of your library. Put one of them into your hand and the rest on the bottom of your library in any order. {may}");
        let spell = s
            .add_spell_to_hand_from_oracle(P0, "Costly Glimpse", true, &text)
            .with_mana_cost(ManaCost::zero())
            .id();
        let bears = s.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let mut ids: [ObjectId; 4] = std::array::from_fn(|_| armodon(&mut s));
        ids.reverse();
        let mut r = s.build();
        r.cast(spell).resolve();
        r.act(select(&ids[1..2])).unwrap();
        r.act(select(&[ids[0], ids[2]])).unwrap();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ));
        let mut events = r.act(Concede { player_id: P0 }).unwrap().events;
        let mut state = r.state().clone();
        if elects {
            elect(&mut state, P1, &[P1, P2], P2);
            let choice = DecideOptionalEffect { accept: true };
            events.extend(apply(&mut state, P2, choice).unwrap().events);
            assert_eq!(state.objects[&bears].zone, Zone::Graveyard);
        }
        let resolved = events.iter().filter(
            |event| matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == spell),
        );
        assert_eq!(resolved.count(), 1);
        assert_eq!([1, 2].map(|p| state.players[p].life), [19, 19]);
        done(&state, &[]);
    }
}

// CR 800.4a + CR 109.5: a stolen spell's "you may" is its caster's again when the thief leaves,
// whichever prompt the thief left at. No printed spell orders a look and then asks.
#[test]
fn stolen_optional_departure() {
    let text = "Look at the top three cards of your library. Put one of them into your hand and the rest on the bottom of your library in any order. You may draw a card.";
    let mut s = GameScenario::new_n_player(3, 42);
    let drawn = armodon(&mut s);
    let (r, _, _) = stolen("Curious Glimpse", text, 1, P2, s);
    let mut ordered = r.state().clone();
    thief_orders(&mut ordered);
    assert!(matches!(
        ordered.waiting_for,
        WaitingFor::OptionalEffectChoice { player: P1, .. }
    ));
    for mut state in [r.state().clone(), ordered] {
        apply(&mut state, P1, Concede { player_id: P1 }).unwrap();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ));
        apply(&mut state, P0, DecideOptionalEffect { accept: true }).unwrap();
        assert_eq!(state.objects[&drawn].zone, Hand);
        done(&state, &[]);
    }
}

fn bolt(n: usize) -> (GameRunner, Vec<ObjectId>) {
    let mut s = table([Blue, Red, Red, Red, Red], n);
    let bolt = printed(&mut s, P0, "Prophetic Bolt", Hand);
    let mut r = s.build();
    let ids = pile(&r);
    let cast = r.cast(bolt).target_player(P1).resolve();
    cast.assert_life_delta(P1, -4);
    private_keep(&r, &ids[..n.min(4)], false);
    (r, ids)
}

#[test]
fn bolt_order() {
    let (mut r, ids) = bolt(5);
    let [a, b, c, d, e]: [_; 5] = ids.as_slice().try_into().unwrap();
    r.act(select(&[b])).unwrap();
    assert_eq!(r.state().objects[&b].zone, Hand);
    order(r.state(), &[a, c, d]);
    r.act(select(&[d, a, c])).unwrap();
    done(r.state(), &[e, d, a, c]);
}

// CR 401.4: fewer than two cards have no order.
#[test]
fn bolt_short_library() {
    for n in [1, 2] {
        let (mut r, ids) = bolt(n);
        r.act(select(&ids[..1])).unwrap();
        assert_eq!(r.state().objects[&ids[0]].zone, Hand);
        done(r.state(), &ids[1..]);
    }
}

#[test]
fn jar_order() {
    let mut s = table([Blue; 3], 5);
    let jar = printed(&mut s, P0, "Jar of Eyeballs", Battlefield);
    s.with_counter(jar, parse_counter_type("eyeball"), 3);
    let mut r = s.build();
    let ids = pile(&r);
    let [a, b, c, d, e]: [_; 5] = ids.as_slice().try_into().unwrap();
    r.activate(jar, 0).resolve();
    private_keep(&r, &[a, b, c], false);
    r.act(select(&[b])).unwrap();
    assert_eq!(r.state().objects[&b].zone, Hand);
    order(r.state(), &[a, c]);
    r.act(select(&[c, a])).unwrap();
    done(r.state(), &[d, e, c, a]);
}

// CR 614.12a: the copy is chosen before the creature enters, so before the order.
#[test]
fn company_order() {
    let mut s = table([Green; 4], 0);
    let company = printed(&mut s, P0, "Collected Company", Hand);
    let bears = printed(&mut s, P0, "Grizzly Bears", Battlefield);
    let image = printed(&mut s, P0, "Phantasmal Image", Library);
    for _ in 0..6 {
        printed(&mut s, P0, "Murder", Library);
    }
    let mut r = s.build();
    let ids = pile(&r);
    r.cast(company).resolve();
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::DigChoice { player: P0, cards, selectable_cards, .. }
        if cards == &ids[..6] && selectable_cards == &[image])
    );
    for kept in [&ids[..1], &[]] {
        let mut r = GameRunner::from_state(r.state().clone());
        r.act(select(kept)).unwrap();
        if !kept.is_empty() {
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::ReplacementChoice { player: P0, .. }
            ));
            r.act(ChooseReplacement { index: 0 }).unwrap();
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::CopyTargetChoice { player: P0, .. }
            ));
            let target = Some(TargetRef::Object(bears));
            r.act(ChooseTarget { target }).unwrap();
            assert_eq!(r.state().objects[&image].name, "Grizzly Bears");
            assert_eq!(r.state().objects[&image].zone, Battlefield);
        }
        let mut rest = ids[kept.len()..6].to_vec();
        order(r.state(), &rest);
        rest.reverse();
        r.act(select(&rest)).unwrap();
        done(r.state(), &[&ids[6..], &rest[..]].concat());
    }
}

// CR 401.4: the player told to order a shared library's cards does so.
#[test]
fn shared_library_order() {
    let mut s = GameScenario::new_with_format(FormatConfig::dandan(), 2, 42);
    s.at_phase(Phase::PreCombatMain);
    let impulse = printed(&mut s, P1, "Impulse", Hand);
    for _ in 0..2 {
        s.add_basic_land(P1, Blue);
    }
    let ids: [ObjectId; 5] = std::array::from_fn(|_| printed(&mut s, P0, "Murder", Library));
    let mut r = s.build();
    r.act(PassPriority).unwrap();
    r.cast(impulse).resolve();
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::DigChoice { player: P1, cards, .. } if cards == &ids[..4])
    );
    r.act(select(&ids[..1])).unwrap();
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::DigBottomOrder { player: P1, cards, .. } if cards == &ids[1..4])
    );
    assert_eq!(r.state().private_look_player, Some(P1));
    r.act(select(&[ids[3], ids[1], ids[2]])).unwrap();
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert!(r.state().players[1].hand.contains(&ids[0]));
    let expected = [ids[4], ids[3], ids[1], ids[2]];
    assert!(r.state().library_of(P1).iter().eq(&expected));
}
