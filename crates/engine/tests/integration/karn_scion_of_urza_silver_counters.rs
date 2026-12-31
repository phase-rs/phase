//! Karn, Scion of Urza (DOM), parsed from its verbatim Oracle text.
//!
//! −1: "Put a card you own with a silver counter on it from exile into your hand."
//! "with a silver counter on it" describes the card (CR 109.2a). The card is chosen
//! as the ability resolves (CR 115.10a, CR 608.2d) and reaches its owner's hand
//! with no counters (CR 122.2).
//!
//! +1: the revealed cards stay in the library while the opponent chooses
//! (CR 701.20b); the unchosen one is exiled with one silver counter (CR 122.1).

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{AbilityDefinition, Effect, EffectKind, FilterProp, TargetFilter};
use engine::types::actions::GameAction;
use engine::types::counter::{CounterMatch, CounterType};
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// Verbatim Scryfall Oracle text.
const KARN_SCION_OF_URZA: &str = "+1: Reveal the top two cards of your library. An opponent chooses one of them. Put that card into your hand and exile the other with a silver counter on it.\n−1: Put a card you own with a silver counter on it from exile into your hand.\n−2: Create a 0/0 colorless Construct artifact creature token with \"This token gets +1/+1 for each artifact you control.\"";

fn silver() -> CounterType {
    CounterType::Generic("silver".to_string())
}

fn counters_on(runner: &GameRunner, id: ObjectId, kind: &CounterType) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(kind)
        .copied()
        .unwrap_or(0)
}

/// Karn with five loyalty on P0's battlefield in P0's precombat main phase.
fn karn_in_play() -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let karn = scenario
        .add_planeswalker_from_oracle(P0, "Karn, Scion of Urza", "Karn", 5, KARN_SCION_OF_URZA)
        .id();
    (scenario, karn)
}

/// A textless card in exile, with one counter of `kind` when given.
fn in_exile(
    scenario: &mut GameScenario,
    owner: PlayerId,
    name: &str,
    kind: Option<CounterType>,
) -> ObjectId {
    let id = scenario.add_spell_to_exile(owner, name, true).id();
    if let Some(kind) = kind {
        scenario.with_counter(id, kind, 1);
    }
    id
}

fn moves_of(events: &[GameEvent], id: ObjectId) -> Vec<(Option<Zone>, Zone)> {
    events
        .iter()
        .filter_map(|event| {
            let GameEvent::ZoneChanged {
                object_id,
                from,
                to,
                ..
            } = event
            else {
                return None;
            };
            (*object_id == id).then_some((*from, *to))
        })
        .collect()
}

/// A — CR 109.2a + CR 608.2d: with two eligible cards, P0 chooses among exactly
/// the exiled cards P0 owns that have a silver counter.
#[test]
fn minus_one_offers_only_your_exiled_cards_with_a_silver_counter() {
    let (mut scenario, karn) = karn_in_play();
    let bolt = in_exile(&mut scenario, P0, "Lightning Bolt", Some(silver()));
    let shock = in_exile(&mut scenario, P0, "Shock", Some(silver()));
    let opt = in_exile(&mut scenario, P0, "Opt", None);
    let study = CounterType::Generic("study".to_string());
    let divination = in_exile(&mut scenario, P0, "Divination", Some(study.clone()));
    let counterspell = in_exile(&mut scenario, P1, "Counterspell", Some(silver()));
    let mut runner = scenario.build();

    let outcome = runner.activate(karn, 1).resolve();
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        count,
        up_to,
        ..
    } = outcome.final_waiting_for().clone()
    else {
        panic!(
            "expected EffectZoneChoice, got {:?}",
            outcome.final_waiting_for()
        );
    };
    assert_eq!((player, count, up_to), (P0, 1, false));
    let mut offered = cards;
    offered.sort();
    let mut eligible = vec![bolt, shock];
    eligible.sort();
    // Opt has no counter, Divination has another kind, Counterspell is P1's.
    assert_eq!(offered, eligible);
    for id in [bolt, shock, opt, divination, counterspell] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Exile, "{id:?}");
    }

    runner
        .act(GameAction::SelectCards { cards: vec![bolt] })
        .expect("P0 picks Lightning Bolt");
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Hand);
    assert!(runner.state().players[0].hand.contains(&bolt));
    // CR 122.2: its silver counter ceased to exist and nothing replaces it.
    assert!(
        runner.state().objects[&bolt]
            .counters(Reader::Outside)
            .is_empty(),
        "the card in hand has {} silver counter(s)",
        counters_on(&runner, bolt, &silver())
    );
    for (id, kind, expected) in [
        (shock, silver(), 1),
        (counterspell, silver(), 1),
        (divination, study, 1),
        (opt, silver(), 0),
    ] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Exile, "{id:?}");
        assert_eq!(counters_on(&runner, id, &kind), expected, "{id:?}");
    }
}

/// B — one eligible card: it moves without a prompt and arrives with no counter.
#[test]
fn minus_one_moves_the_only_eligible_card_without_a_new_counter() {
    let (mut scenario, karn) = karn_in_play();
    let bolt = in_exile(&mut scenario, P0, "Lightning Bolt", Some(silver()));
    let opt = in_exile(&mut scenario, P0, "Opt", None);
    let counterspell = in_exile(&mut scenario, P1, "Counterspell", Some(silver()));
    let mut runner = scenario.build();

    let outcome = runner.activate(karn, 1).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "{:?}",
        outcome.final_waiting_for()
    );
    assert!(outcome.state().stack.is_empty());
    assert_eq!(
        moves_of(outcome.events(), bolt),
        vec![(Some(Zone::Exile), Zone::Hand)]
    );
    assert!(outcome.state().players[0].hand.contains(&bolt));
    // CR 122.2: its silver counter ceased to exist and nothing replaces it.
    assert!(
        outcome.state().objects[&bolt]
            .counters(Reader::Outside)
            .is_empty(),
        "the card in hand has {} silver counter(s)",
        outcome.counters(bolt, silver())
    );
    assert_eq!(outcome.zone_of(opt), Zone::Exile);
    assert_eq!(outcome.zone_of(counterspell), Zone::Exile);
    assert_eq!(outcome.counters(counterspell, silver()), 1);
}

/// C — CR 101.3 + CR 609.3: with no eligible card the ability resolves and moves nothing.
#[test]
fn minus_one_with_no_eligible_card_moves_nothing() {
    let (mut scenario, karn) = karn_in_play();
    let opt = in_exile(&mut scenario, P0, "Opt", None);
    let counterspell = in_exile(&mut scenario, P1, "Counterspell", Some(silver()));
    let mut runner = scenario.build();
    let hand_sizes = |state: &engine::types::game_state::GameState| -> Vec<usize> {
        state
            .players
            .iter()
            .map(|player| player.hand.len())
            .collect()
    };
    let hands_before = hand_sizes(runner.state());

    let outcome = runner.activate(karn, 1).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "{:?}",
        outcome.final_waiting_for()
    );
    assert!(outcome.state().stack.is_empty());
    // Reach guard: the −1 resolved.
    assert!(
        outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::ChangeZone,
                source_id,
                ..
            } if *source_id == karn
        )),
        "{:?}",
        outcome.events()
    );
    assert_eq!(hand_sizes(outcome.state()), hands_before);
    for id in [opt, counterspell] {
        assert_eq!(outcome.zone_of(id), Zone::Exile, "{id:?}");
        assert!(moves_of(outcome.events(), id).is_empty(), "{id:?}");
    }
    assert_eq!(outcome.counters(counterspell, silver()), 1);
}

/// D — CR 701.20b + CR 608.2d + CR 122.1: the +1's revealed cards wait in the
/// library while P1 chooses; the chosen card goes to P0's hand and the other is
/// exiled with exactly one silver counter.
#[test]
fn plus_one_opponent_chooses_among_cards_still_in_the_library() {
    let (mut scenario, karn) = karn_in_play();
    for name in ["Divination", "Shock", "Opt"] {
        scenario.add_spell_to_library_top(P0, name, true);
    }
    let mut runner = scenario.build();
    let library: Vec<ObjectId> = runner.state().players[0]
        .library
        .iter()
        .take(3)
        .copied()
        .collect();
    let &[chosen, other, below] = library.as_slice() else {
        panic!("three library cards, got {library:?}");
    };

    let outcome = runner.activate(karn, 0).resolve();
    let mut events = outcome.events().to_vec();
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        count,
        ..
    } = outcome.final_waiting_for().clone()
    else {
        panic!(
            "expected ChooseFromZoneChoice, got {:?}",
            outcome.final_waiting_for()
        );
    };
    assert_eq!((player, count), (P1, 1));
    let mut offered = cards;
    offered.sort();
    let mut top_two = vec![chosen, other];
    top_two.sort();
    assert_eq!(offered, top_two);
    let mut revealed: Vec<ObjectId> = events
        .iter()
        .filter_map(|event| {
            let GameEvent::CardsRevealed {
                player, card_ids, ..
            } = event
            else {
                return None;
            };
            (*player == P0).then(|| card_ids.clone())
        })
        .flatten()
        .collect();
    revealed.sort();
    assert_eq!(revealed, top_two, "{events:?}");
    for id in [chosen, other, below] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Library, "{id:?}");
        assert!(moves_of(&events, id).is_empty(), "{id:?}");
    }

    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: vec![chosen],
            })
            .expect("P1 chooses")
            .events,
    );
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        moves_of(&events, chosen),
        vec![(Some(Zone::Library), Zone::Hand)]
    );
    assert!(runner.state().players[0].hand.contains(&chosen));
    assert!(runner.state().objects[&chosen]
        .counters(Reader::Outside)
        .is_empty());
    assert_eq!(
        moves_of(&events, other),
        vec![(Some(Zone::Library), Zone::Exile)]
    );
    assert_eq!(counters_on(&runner, other, &silver()), 1);
    assert_eq!(runner.state().objects[&below].zone, Zone::Library);
}

fn chain(def: &AbilityDefinition) -> impl Iterator<Item = &AbilityDefinition> {
    std::iter::successors(Some(def), |link| link.sub_ability.as_deref())
}

/// E — SHAPE (exported face): Imbraham, Dean of Theory's "Then you may put a card
/// you own in exile with a study counter on it into your hand." carries the
/// study-counter qualifier and no entry rider (CR 109.2a). Reads the committed
/// fixture, so it also fails while that record is stale.
#[test]
fn imbraham_exported_put_has_the_qualifier_and_no_entry_rider() {
    let db = shared_card_db().expect("integration fixture");
    let face = db
        .get_face_by_name("Imbraham, Dean of Theory")
        .expect("fixture face");
    let (target, riders) = face
        .abilities
        .iter()
        .flat_map(chain)
        .find_map(|def| {
            let Effect::ChangeZone {
                destination: Zone::Hand,
                target,
                enter_with_counters,
                ..
            } = &*def.effect
            else {
                return None;
            };
            Some((target, enter_with_counters.len()))
        })
        .expect("reach guard: the put-into-hand instruction");
    let TargetFilter::Typed(typed) = target else {
        panic!("expected a typed card filter, got {target:?}");
    };
    assert!(
        typed.properties.iter().any(|prop| matches!(
            prop,
            FilterProp::Counters {
                counters: CounterMatch::OfType(CounterType::Generic(name)),
                ..
            } if name == "study"
        )),
        "{:?}",
        typed.properties
    );
    assert_eq!(riders, 0);
}
