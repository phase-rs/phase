//! Gifts Given: the targeted opponent chooses which revealed cards go to their
//! graveyard; the rest go to their hand (CR 400.3), and they shuffle. The same
//! search/reveal-then-partition class: Gifts Ungiven, Intuition, Thran Tome,
//! Elemental Teachings, Threats Undetected and Murmurs from Beyond.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// Verbatim Scryfall Oracle text.
const GIFTS_GIVEN: &str = "Search target opponent's library for four cards with different \
names and reveal them. That player chooses two of those cards. Put the chosen cards into the \
player's graveyard and the rest into your hand. Then that player shuffles their library.";

/// Verbatim Scryfall Oracle text.
const GIFTS_UNGIVEN: &str = "Search your library for up to four cards with different names \
and reveal them. Target opponent chooses two of those cards. Put the chosen cards into your \
graveyard and the rest into your hand. Then shuffle.";

const LIBRARY: [&str; 5] = ["Card A", "Card B", "Card C", "Card D", "Card E"];

struct Resolved {
    runner: GameRunner,
    found: Vec<ObjectId>,
    chosen: Vec<ObjectId>,
    rest: Vec<ObjectId>,
    shuffled: Vec<PlayerId>,
}

/// Casts `oracle` from P0 targeting `target` and returns the cards P0's
/// search offers from `library_owner`'s library.
fn cast_to_search(
    mut scenario: GameScenario,
    name: &str,
    oracle: &str,
    library_owner: PlayerId,
    target: PlayerId,
) -> (GameRunner, Vec<ObjectId>) {
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(library_owner, &LIBRARY);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, false, oracle)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    runner.cast(spell).target_player(target).resolve();

    let WaitingFor::SearchChoice {
        player,
        library_owner: searched,
        cards,
        count,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected SearchChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert_eq!(searched, Some(library_owner));
    assert_eq!(count, 4);
    (runner, cards)
}

fn hand_sizes(runner: &GameRunner) -> Vec<usize> {
    runner
        .state()
        .players
        .iter()
        .map(|player| player.hand.len())
        .collect()
}

fn zone_changes_of<'a>(
    events: &'a [GameEvent],
    ids: &'a [ObjectId],
) -> impl Iterator<Item = (Option<Zone>, Zone)> + 'a {
    events.iter().filter_map(move |event| match event {
        GameEvent::ZoneChanged {
            object_id,
            from,
            to,
            ..
        } if ids.contains(object_id) => Some((*from, *to)),
        _ => None,
    })
}

fn shuffled_players(events: &[GameEvent]) -> Vec<PlayerId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::PlayerPerformedAction {
                player_id,
                action: PlayerActionKind::ShuffledLibrary,
                ..
            } => Some(*player_id),
            _ => None,
        })
        .collect()
}

/// Casts `oracle` from P0 targeting `target`, has P0 find the first four
/// cards of `library_owner`'s library, and has `expected_chooser` pick
/// `found[pick.0]` and `found[pick.1]`.
fn cast_and_choose(
    scenario: GameScenario,
    name: &str,
    oracle: &str,
    library_owner: PlayerId,
    target: PlayerId,
    expected_chooser: PlayerId,
    pick: (usize, usize),
) -> Resolved {
    let (mut runner, cards) = cast_to_search(scenario, name, oracle, library_owner, target);
    let hands_at_search = hand_sizes(&runner);
    let found: Vec<_> = cards.into_iter().take(4).collect();
    let mut events = runner
        .act(GameAction::SelectCards {
            cards: found.clone(),
        })
        .expect("search selection resumes the spell")
        .events;

    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards: offered,
        count,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected ChooseFromZoneChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, expected_chooser);
    assert_eq!(count, 2);
    let mut offered_sorted = offered.clone();
    offered_sorted.sort();
    let mut found_sorted = found.clone();
    found_sorted.sort();
    assert_eq!(offered_sorted, found_sorted);
    // CR 701.20b + CR 701.24b: the found cards wait, revealed, in the library.
    let owner_library = &runner.state().players[library_owner.0 as usize].library;
    for id in &found {
        assert_eq!(runner.state().objects[id].zone, Zone::Library, "{id:?}");
        assert!(owner_library.contains(id), "{id:?}");
    }
    assert_eq!(hand_sizes(&runner), hands_at_search);
    assert!(zone_changes_of(&events, &found).all(|(_, to)| to != Zone::Hand));

    let chosen = vec![found[pick.0], found[pick.1]];
    let rest: Vec<_> = found
        .iter()
        .copied()
        .filter(|id| !chosen.contains(id))
        .collect();
    let choice_events = runner
        .act(GameAction::SelectCards {
            cards: chosen.clone(),
        })
        .expect("the choice resumes the spell")
        .events;
    let moves: Vec<_> = zone_changes_of(&choice_events, &found).collect();
    assert_eq!(moves.len(), found.len());
    assert!(moves.iter().all(|(from, _)| *from == Some(Zone::Library)));
    events.extend(choice_events);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));

    let shuffled = shuffled_players(&events);
    Resolved {
        runner,
        found,
        chosen,
        rest,
        shuffled,
    }
}

fn assert_in_zone(runner: &GameRunner, ids: &[ObjectId], owner: PlayerId, zone: Zone) {
    let player = &runner.state().players[owner.0 as usize];
    for id in ids {
        assert_eq!(runner.state().objects[id].zone, zone, "{id:?}");
        let held = match zone {
            Zone::Graveyard => player.graveyard.contains(id),
            Zone::Hand => player.hand.contains(id),
            other => panic!("unexpected zone {other:?}"),
        };
        assert!(held, "{id:?} not in {owner:?}'s {zone:?}");
    }
}

#[test]
fn gifts_given_targeted_opponent_chooses_and_cards_stay_with_their_owner() {
    let r = cast_and_choose(
        GameScenario::new(),
        "Gifts Given",
        GIFTS_GIVEN,
        P1,
        P1,
        P1,
        (3, 1),
    );
    assert_in_zone(&r.runner, &r.chosen, P1, Zone::Graveyard);
    assert_in_zone(&r.runner, &r.rest, P1, Zone::Hand);
    let p0 = &r.runner.state().players[0];
    assert!(r.found.iter().all(|id| !p0.hand.contains(id)));
    assert_eq!(r.shuffled, vec![P1]);
}

#[test]
fn gifts_given_binds_the_announced_opponent_among_several() {
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.with_library_top(P1, &["Bystander card"]);
    let r = cast_and_choose(scenario, "Gifts Given", GIFTS_GIVEN, p2, p2, p2, (0, 2));
    assert_in_zone(&r.runner, &r.chosen, p2, Zone::Graveyard);
    assert_in_zone(&r.runner, &r.rest, p2, Zone::Hand);
    assert_eq!(r.runner.state().players[1].library.len(), 1);
    assert_eq!(r.shuffled, vec![p2]);
}

#[test]
fn gifts_ungiven_partition_routes_the_casters_cards() {
    let r = cast_and_choose(
        GameScenario::new(),
        "Gifts Ungiven",
        GIFTS_UNGIVEN,
        P0,
        P1,
        P1,
        (0, 2),
    );
    assert_in_zone(&r.runner, &r.chosen, P0, Zone::Graveyard);
    assert_in_zone(&r.runner, &r.rest, P0, Zone::Hand);
    assert_eq!(r.shuffled, vec![P0]);
}

#[test]
fn gifts_ungiven_finding_nothing_skips_the_choice() {
    let (mut runner, _) =
        cast_to_search(GameScenario::new(), "Gifts Ungiven", GIFTS_UNGIVEN, P0, P1);
    let p0_hand = runner.state().players[0].hand.len();
    let events = runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("an empty find resumes the spell")
        .events;
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    let p0 = &runner.state().players[0];
    assert_eq!(p0.library.len(), LIBRARY.len());
    assert_eq!(p0.hand.len(), p0_hand);
    assert_eq!(shuffled_players(&events), vec![P0]);
}

/// Verbatim Scryfall Oracle text.
const THREATS_UNDETECTED: &str = "Search your library for up to four creature cards with \
different powers and reveal them. An opponent chooses two of those cards. Shuffle the chosen \
cards into your library and put the rest into your hand.";

#[test]
fn threats_undetected_chosen_cards_stay_in_the_library_through_one_shuffle() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let creatures: Vec<ObjectId> = (1..=5)
        .map(|power| {
            scenario
                .add_spell_to_library_top(P0, &format!("Power {power}"), false)
                .as_creature()
                .id()
        })
        .collect();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Threats Undetected", false, THREATS_UNDETECTED)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    for (id, power) in creatures.iter().zip(1..) {
        let obj = runner.state_mut().objects.get_mut(id).unwrap();
        obj.set_power(Some(power));
        obj.set_copiable_base_power(Some(power));
        obj.set_toughness(Some(1));
        obj.set_copiable_base_toughness(Some(1));
    }
    runner.cast(spell).resolve();

    let WaitingFor::SearchChoice { cards, count, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected SearchChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(count, 4);
    let found: Vec<_> = cards.into_iter().take(4).collect();
    let mut events = runner
        .act(GameAction::SelectCards {
            cards: found.clone(),
        })
        .expect("search selection resumes the spell")
        .events;
    let WaitingFor::ChooseFromZoneChoice { player, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected ChooseFromZoneChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P1);

    let chosen = vec![found[0], found[2]];
    let rest = vec![found[1], found[3]];
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: chosen.clone(),
            })
            .expect("the choice resumes the spell")
            .events,
    );
    assert!(runner.state().stack.is_empty());

    let p0 = &runner.state().players[0];
    for id in &chosen {
        assert_eq!(runner.state().objects[id].zone, Zone::Library, "{id:?}");
        assert!(p0.library.contains(id), "{id:?}");
    }
    assert_in_zone(&runner, &rest, P0, Zone::Hand);
    assert_eq!(
        zone_changes_of(&events, &rest).collect::<Vec<_>>(),
        vec![(Some(Zone::Library), Zone::Hand); 2]
    );
    assert_eq!(zone_changes_of(&events, &chosen).count(), 0, "{events:?}");
    assert_eq!(shuffled_players(&events), vec![P0]);
}

/// Verbatim Scryfall Oracle text.
const ELEMENTAL_TEACHINGS: &str = "Search your library for up to four land cards with different \
names and reveal them. An opponent chooses two of those cards. Put the chosen cards into your \
graveyard and the rest onto the battlefield tapped, then shuffle.";

/// CR 608.2c: Elemental Teachings' found lands wait in the library for the
/// opponent's choice; the chosen two go to the graveyard and the rest enter the battlefield
/// tapped.
#[test]
fn elemental_teachings_puts_the_rest_onto_the_battlefield_tapped() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for name in ["Land A", "Land B", "Land C", "Land D", "Land E"] {
        scenario.add_land_to_library_top(P0, name);
    }
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Elemental Teachings", true, ELEMENTAL_TEACHINGS)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    runner.cast(spell).resolve();

    let WaitingFor::SearchChoice { cards, count, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected SearchChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(count, 4);
    let found: Vec<_> = cards.into_iter().take(4).collect();
    let mut events = runner
        .act(GameAction::SelectCards {
            cards: found.clone(),
        })
        .expect("search selection resumes the spell")
        .events;
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards: offered,
        count,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected ChooseFromZoneChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!((player, count), (P1, 2));
    let (mut offered, mut expected) = (offered, found.clone());
    offered.sort();
    expected.sort();
    assert_eq!(offered, expected);
    assert_eq!(zone_changes_of(&events, &found).count(), 0, "{events:?}");

    let chosen = vec![found[0], found[2]];
    let rest = vec![found[1], found[3]];
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: chosen.clone(),
            })
            .expect("the choice resumes the spell")
            .events,
    );
    assert!(runner.state().stack.is_empty());
    assert_in_zone(&runner, &chosen, P0, Zone::Graveyard);
    for id in &rest {
        let object = &runner.state().objects[id];
        assert_eq!(object.zone, Zone::Battlefield, "{id:?}");
        assert!(object.tapped, "{id:?} enters tapped");
    }
    assert_eq!(
        zone_changes_of(&events, &rest).collect::<Vec<_>>(),
        vec![(Some(Zone::Library), Zone::Battlefield); 2]
    );
    assert_eq!(
        zone_changes_of(&events, &chosen).collect::<Vec<_>>(),
        vec![(Some(Zone::Library), Zone::Graveyard); 2]
    );
    assert_eq!(shuffled_players(&events), vec![P0]);
}

/// Verbatim Scryfall Oracle text.
const INTUITION: &str = "Search your library for three cards and reveal them. Target opponent \
chooses one. Put that card into your hand and the rest into your graveyard. Then shuffle.";

fn revealed_ids(events: &[GameEvent]) -> Vec<ObjectId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CardsRevealed { card_ids, .. } => Some(card_ids.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

/// Index of the last event in `events` matching `pred`.
fn last_index(events: &[GameEvent], pred: impl Fn(&GameEvent) -> bool) -> Option<usize> {
    events.iter().rposition(pred)
}

/// Builds a three-player game in which P0 holds verbatim Intuition (an instant)
/// over a five-card library.
fn intuition_scenario() -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &LIBRARY);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Intuition", true, INTUITION)
        .with_mana_cost(ManaCost::zero())
        .id();
    (scenario, spell)
}

/// CR 115.1a + CR 601.2c: Intuition targets an opponent — announcing it offers
/// exactly the caster's opponents, never the caster.
#[test]
fn intuition_announces_an_opponent_target() {
    let (scenario, spell) = intuition_scenario();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("casting Intuition reaches its target prompt");
    let WaitingFor::TargetSelection { selection, .. } = &runner.state().waiting_for else {
        panic!(
            "Intuition must require a target opponent, got {:?}",
            runner.state().waiting_for
        );
    };
    let mut legal = selection.current_legal_targets.clone();
    legal.sort_by_key(|target| match target {
        TargetRef::Player(player) => player.0,
        TargetRef::Object(_) => u8::MAX,
    });
    assert_eq!(
        legal,
        vec![TargetRef::Player(P1), TargetRef::Player(PlayerId(2))]
    );
}

/// CR 608.2c: Intuition's instructions in order — the found cards are revealed
/// and wait in the library, the ANNOUNCED opponent (seat 2, not the first
/// opponent) chooses one, that card goes to the caster's hand and the rest to
/// the caster's graveyard, and only then does the caster shuffle.
#[test]
fn intuition_announced_opponent_chooses_and_the_partition_moves_once() {
    let p2 = PlayerId(2);
    let (scenario, spell) = intuition_scenario();
    let mut runner = scenario.build();
    let mut events = runner
        .cast(spell)
        .target_player(p2)
        .resolve()
        .events()
        .to_vec();

    let WaitingFor::SearchChoice { cards, count, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected SearchChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(count, 3);
    let found: Vec<_> = cards.into_iter().take(3).collect();
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: found.clone(),
            })
            .expect("search selection resumes the spell")
            .events,
    );
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards: offered,
        count,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected ChooseFromZoneChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!((player, count), (p2, 1));
    let (mut offered, mut expected) = (offered, found.clone());
    offered.sort();
    expected.sort();
    assert_eq!(offered, expected);
    // CR 701.20a + CR 701.23a: the found cards are revealed and still in the library.
    let mut revealed = revealed_ids(&events);
    revealed.sort();
    revealed.dedup();
    assert_eq!(revealed, expected, "{events:?}");
    for id in &found {
        assert_eq!(runner.state().objects[id].zone, Zone::Library, "{id:?}");
    }
    assert_eq!(zone_changes_of(&events, &found).count(), 0, "{events:?}");

    let chosen = vec![found[1]];
    let rest = vec![found[0], found[2]];
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: chosen.clone(),
            })
            .expect("the choice resumes the spell")
            .events,
    );
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));

    assert_in_zone(&runner, &chosen, P0, Zone::Hand);
    assert_in_zone(&runner, &rest, P0, Zone::Graveyard);
    assert_eq!(
        zone_changes_of(&events, &chosen).collect::<Vec<_>>(),
        vec![(Some(Zone::Library), Zone::Hand)]
    );
    assert_eq!(
        zone_changes_of(&events, &rest).collect::<Vec<_>>(),
        vec![(Some(Zone::Library), Zone::Graveyard); 2]
    );
    assert_eq!(shuffled_players(&events), vec![P0]);
    let last_move = last_index(&events, |event| {
        matches!(event, GameEvent::ZoneChanged { object_id, .. } if found.contains(object_id))
    })
    .expect("the partition moves the found cards");
    let shuffle = last_index(&events, |event| {
        matches!(
            event,
            GameEvent::PlayerPerformedAction {
                action: PlayerActionKind::ShuffledLibrary,
                ..
            }
        )
    })
    .expect("Intuition shuffles");
    assert!(
        last_move < shuffle,
        "CR 608.2c: the shuffle follows the moves"
    );
}

/// CR 115.1a + CR 601.2c + CR 608.2c: Gifts Ungiven's serialized instant from
/// the integration fixture has no confirmed-misparse marker, announces an
/// opponent target at cast time, and binds the choice to that announced seat
/// (seat 2, not the first opponent in turn order).
#[test]
fn gifts_ungiven_binds_the_announced_opponent_among_several() {
    let p2 = PlayerId(2);
    let db = shared_card_db().expect("printed fixture");
    let face = db
        .get_face_by_name("Gifts Ungiven")
        .expect("integration fixture includes Gifts Ungiven");
    assert_eq!(
        face.metadata.confirmed_misparse, None,
        "Gifts Ungiven's retired misparse marker must be absent from the fixture"
    );

    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &LIBRARY);
    let spell = scenario.add_real_card(P0, "Gifts Ungiven", Zone::Hand, db);
    // CR 106.4: seed {3}{U} to pay Gifts Ungiven's printed mana cost.
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ],
    );
    let mut runner = scenario.build();
    assert!(
        runner.state().objects[&spell]
            .card_types
            .core_types
            .contains(&CoreType::Instant),
        "Gifts Ungiven fixture card must be an instant"
    );

    let mut events = runner
        .cast(spell)
        .target_player(p2)
        .resolve()
        .events()
        .to_vec();

    let WaitingFor::SearchChoice {
        player,
        library_owner,
        cards,
        count,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected SearchChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!((player, library_owner, count), (P0, Some(P0), 4));
    let found: Vec<_> = cards.into_iter().take(4).collect();
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: found.clone(),
            })
            .expect("search selection resumes the spell")
            .events,
    );

    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards: offered,
        count,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected ChooseFromZoneChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!((player, count), (p2, 2));
    let (mut offered, mut expected) = (offered, found.clone());
    offered.sort();
    expected.sort();
    assert_eq!(offered, expected);
    // CR 701.20a + CR 701.23a: the found cards are revealed and wait in the library.
    let mut revealed = revealed_ids(&events);
    revealed.sort();
    revealed.dedup();
    assert_eq!(revealed, expected, "{events:?}");
    for id in &found {
        assert_eq!(runner.state().objects[id].zone, Zone::Library, "{id:?}");
    }
    assert_eq!(zone_changes_of(&events, &found).count(), 0, "{events:?}");

    let chosen = vec![found[1], found[3]];
    let rest = vec![found[0], found[2]];
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: chosen.clone(),
            })
            .expect("the choice resumes the spell")
            .events,
    );
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_in_zone(&runner, &chosen, P0, Zone::Graveyard);
    assert_in_zone(&runner, &rest, P0, Zone::Hand);
    assert_eq!(
        zone_changes_of(&events, &chosen).collect::<Vec<_>>(),
        vec![(Some(Zone::Library), Zone::Graveyard); 2]
    );
    assert_eq!(
        zone_changes_of(&events, &rest).collect::<Vec<_>>(),
        vec![(Some(Zone::Library), Zone::Hand); 2]
    );
    assert_eq!(shuffled_players(&events), vec![P0]);
    let last_move = last_index(&events, |event| {
        matches!(event, GameEvent::ZoneChanged { object_id, .. } if found.contains(object_id))
    })
    .expect("the partition moves the found cards");
    let shuffle = last_index(&events, |event| {
        matches!(
            event,
            GameEvent::PlayerPerformedAction {
                action: PlayerActionKind::ShuffledLibrary,
                ..
            }
        )
    })
    .expect("Gifts Ungiven shuffles");
    assert!(
        last_move < shuffle,
        "CR 608.2c: the shuffle follows the partition moves"
    );
}

/// Verbatim Scryfall Oracle text.
const THRAN_TOME: &str = "{5}, {T}: Reveal the top three cards of your library. Target \
opponent chooses one of those cards. Put that card into your graveyard, then draw two cards.";

/// CR 115.1c + CR 121.1 + CR 608.2c: Thran Tome's announced opponent chooses
/// among the three revealed cards; that card moves from the library to the
/// graveyard, and only then does the controller draw the remaining two cards
/// (emitting two `CardDrawn` events in top-of-library order).
#[test]
fn thran_tome_announced_opponent_chooses_the_card_to_bin() {
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &LIBRARY);
    let tome = scenario
        .add_artifact_from_oracle(P0, "Thran Tome", THRAN_TOME)
        .id();
    scenario.with_mana_pool(
        P0,
        (0..5)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    let top_three: Vec<ObjectId> = runner.state().players[0]
        .library
        .iter()
        .take(3)
        .copied()
        .collect();
    let mut events = runner
        .activate(tome, 0)
        .target_player(p2)
        .resolve()
        .events()
        .to_vec();

    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards: offered,
        count,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected ChooseFromZoneChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!((player, count), (p2, 1));
    let (mut offered, mut expected) = (offered, top_three.clone());
    offered.sort();
    expected.sort();
    assert_eq!(offered, expected);
    // CR 701.20a: all three top cards are revealed and wait in the library before the choice.
    let mut revealed = revealed_ids(&events);
    revealed.sort();
    revealed.dedup();
    assert_eq!(revealed, expected, "{events:?}");
    for id in &top_three {
        assert_eq!(runner.state().objects[id].zone, Zone::Library, "{id:?}");
    }
    assert_eq!(
        zone_changes_of(&events, &top_three).count(),
        0,
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, GameEvent::CardDrawn { .. })),
        "no card may be drawn before the opponent chooses: {events:?}"
    );

    // Choose the middle revealed card so the subsequent two draws must skip it
    // and draw top_three[0] followed by top_three[2] in library order.
    let chosen = vec![top_three[1]];
    let rest = vec![top_three[0], top_three[2]];
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: chosen.clone(),
            })
            .expect("the choice resumes the ability")
            .events,
    );
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_in_zone(&runner, &chosen, P0, Zone::Graveyard);
    assert_in_zone(&runner, &rest, P0, Zone::Hand);

    let reveal_idx = events
        .iter()
        .position(|event| {
            matches!(
                event,
                GameEvent::CardsRevealed { player, card_ids, .. }
                    if *player == P0 && {
                        let mut ids = card_ids.clone();
                        ids.sort();
                        ids == expected
                    }
            )
        })
        .expect("Thran Tome must emit CardsRevealed for the top three cards");
    let graveyard_idx = events
        .iter()
        .position(|event| {
            matches!(
                event,
                GameEvent::ZoneChanged {
                    object_id,
                    from: Some(Zone::Library),
                    to: Zone::Graveyard,
                    ..
                } if *object_id == chosen[0]
            )
        })
        .expect("chosen card must move from library to graveyard");
    assert_eq!(
        zone_changes_of(&events, &chosen).collect::<Vec<_>>(),
        vec![(Some(Zone::Library), Zone::Graveyard)]
    );
    // CR 121.1: each of the remaining two cards arrives via an actual draw,
    // not a plain zone move, so draw triggers and replacements observe them.
    let drawn: Vec<(usize, ObjectId)> = events
        .iter()
        .enumerate()
        .filter_map(|(idx, event)| match event {
            GameEvent::CardDrawn {
                player_id,
                object_id,
                ..
            } if *player_id == P0 => Some((idx, *object_id)),
            _ => None,
        })
        .collect();
    assert_eq!(
        drawn.iter().map(|&(_, id)| id).collect::<Vec<_>>(),
        rest,
        "CR 121.1: remaining revealed cards must be drawn in top-of-library order: {events:?}"
    );
    // CR 608.2c: reveal, then put the chosen card into the graveyard, then draw two cards.
    assert!(
        reveal_idx < graveyard_idx && graveyard_idx < drawn[0].0 && drawn[0].0 < drawn[1].0,
        "expected reveal ({reveal_idx}) < graveyard move ({graveyard_idx}) < draws ({drawn:?}): {events:?}"
    );
}

/// Verbatim Scryfall Oracle text.
const MURMURS_FROM_BEYOND: &str = "Reveal the top three cards of your library. An opponent \
chooses one of them. Put that card into your graveyard and the rest into your hand.";

/// CR 608.2c: Murmurs from Beyond's opponent chooses among the three revealed
/// cards; that card goes from the library to the graveyard and only the other
/// two go to hand.
#[test]
fn murmurs_from_beyond_chosen_card_to_graveyard_rest_to_hand() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &LIBRARY);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Murmurs from Beyond", true, MURMURS_FROM_BEYOND)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    let top_three: Vec<ObjectId> = runner.state().players[0]
        .library
        .iter()
        .take(3)
        .copied()
        .collect();
    let mut events = runner.cast(spell).resolve().events().to_vec();

    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards: offered,
        count,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected ChooseFromZoneChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!((player, count), (P1, 1));
    let (mut offered, mut expected) = (offered, top_three.clone());
    offered.sort();
    expected.sort();
    assert_eq!(offered, expected);
    // CR 701.20a: all three top cards are revealed and wait in the library before the choice.
    let mut revealed = revealed_ids(&events);
    revealed.sort();
    revealed.dedup();
    assert_eq!(revealed, expected, "{events:?}");
    for id in &top_three {
        assert_eq!(runner.state().objects[id].zone, Zone::Library, "{id:?}");
    }
    assert_eq!(
        zone_changes_of(&events, &top_three).count(),
        0,
        "{events:?}"
    );

    let chosen = vec![top_three[0]];
    let rest = vec![top_three[1], top_three[2]];
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: chosen.clone(),
            })
            .expect("the choice resumes the spell")
            .events,
    );
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_in_zone(&runner, &chosen, P0, Zone::Graveyard);
    assert_in_zone(&runner, &rest, P0, Zone::Hand);
    assert_eq!(
        zone_changes_of(&events, &chosen).collect::<Vec<_>>(),
        vec![(Some(Zone::Library), Zone::Graveyard)]
    );
    assert_eq!(
        zone_changes_of(&events, &rest).collect::<Vec<_>>(),
        vec![(Some(Zone::Library), Zone::Hand); 2]
    );
}
