//! Nicanzil, Current Conductor {G}{U} Legendary Creature — Merfolk Scout 2/3:
//! "Whenever a creature you control explores a land card, you may put a land
//! card from your hand onto the battlefield tapped.
//! Whenever a creature you control explores a nonland card, put a +1/+1
//! counter on Nicanzil."
//!
//! CR 701.44a: to explore, the permanent's controller reveals the top card of
//! their library; a land card goes to hand, otherwise the explorer gets a
//! +1/+1 counter and the card may go to the graveyard. CR 701.44b: the
//! permanent "explores" once that process completes, even if some or all of
//! it was impossible, so a nonland explore is published only after the
//! revealed card's disposition (put back, or put into the graveyard after any
//! CR 616.1 choice), never at the reveal. Each explore completion carries the
//! branch its revealed card took (bound at reveal), and Nicanzil's two
//! triggers each fire only on their own branch. CR 603.2g: a replaced explore triggers nothing; the
//! replacement's own explores do. CR 701.44c: an explorer that ceased to
//! exist before its explore completed still explores for observers through
//! its last known information. A player leaving the game does not stop a
//! started explore (CR 608.2m): it completes and publishes once, unless the
//! departure ends the game (CR 104.1).

use std::collections::BTreeSet;

use engine::game::combat::AttackTarget;
use engine::game::game_object::ObjectIncarnationRefExt;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_events_for_viewer, filter_state_for_viewer};
use engine::types::ability::EffectKind;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::{EventObjectSnapshot, GameEvent};
use engine::types::game_state::{ExploreCompletion, StackEntryKind, WaitingFor};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::ExploredCard;
use engine::types::zones::Zone;
use engine::types::ProposedEvent;

use crate::support::shared_card_db;

/// Nicanzil, Current Conductor — verbatim Oracle text.
const NICANZIL: &str = "Whenever a creature you control explores a land card, you may put a land card from your hand onto the battlefield tapped.\nWhenever a creature you control explores a nonland card, put a +1/+1 counter on Nicanzil.";

/// Merfolk Branchwalker {1}{G} Creature — Merfolk Scout 2/1 — verbatim Oracle
/// text.
const MERFOLK_BRANCHWALKER: &str = "When this creature enters, it explores. (Reveal the top card of your library. Put that card into your hand if it's a land. Otherwise, put a +1/+1 counter on this creature, then put the card back or put it into your graveyard.)";

/// Wildgrowth Walker {1}{G} Creature — Elemental 1/3 — verbatim Oracle text.
const WILDGROWTH_WALKER: &str = "Whenever a creature you control explores, put a +1/+1 counter on this creature and you gain 3 life.";

/// Topography Tracker {2}{G} Creature — Merfolk Scout 2/2 — verbatim Oracle
/// text.
const TOPOGRAPHY_TRACKER: &str = "When this creature enters, create a Map token. (It's an artifact with \"{1}, {T}, Sacrifice this token: Target creature you control explores. Activate only as a sorcery.\")\nIf a creature you control would explore, instead it explores, then it explores again.";

/// Cackling Counterpart {1}{U}{U} Instant — verbatim Oracle text.
const CACKLING_COUNTERPART: &str = "Create a token that's a copy of target creature you control.\nFlashback {5}{U}{U} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";

/// Unsummon {U} Instant — verbatim Oracle text.
const UNSUMMON: &str = "Return target creature to its owner's hand.";

/// Rest in Peace {1}{W} Enchantment — verbatim Oracle text.
const REST_IN_PEACE: &str = "When this enchantment enters, exile all graveyards.\nIf a card or token would be put into a graveyard from anywhere, exile it instead.";

/// Leyline of the Void {2}{B}{B} Enchantment — verbatim Oracle text.
const LEYLINE_OF_THE_VOID: &str = "If this card is in your opening hand, you may begin the game with it on the battlefield.\nIf a card would be put into an opponent's graveyard from anywhere, exile it instead.";

/// The board every row shares: Nicanzil on the battlefield and Merfolk
/// Branchwalker in hand at zero cost (its ETB explore is the production
/// explore instruction).
struct Board {
    scenario: GameScenario,
    nicanzil: ObjectId,
    branchwalker: ObjectId,
}

fn board() -> Board {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let nicanzil = scenario
        .add_creature_from_oracle(P0, "Nicanzil, Current Conductor", 2, 3, NICANZIL)
        .id();
    let branchwalker = scenario
        .add_creature_to_hand_from_oracle(P0, "Merfolk Branchwalker", 2, 1, MERFOLK_BRANCHWALKER)
        .with_mana_cost(ManaCost::zero())
        .id();
    Board {
        scenario,
        nicanzil,
        branchwalker,
    }
}

/// Commit the Branchwalker cast, collecting its events.
fn cast(runner: &mut GameRunner, spell: ObjectId, events: &mut Vec<GameEvent>) {
    let committed = runner.cast(spell).commit();
    events.extend(committed.events().iter().cloned());
}

fn act(runner: &mut GameRunner, action: GameAction, events: &mut Vec<GameEvent>) {
    let result = runner
        .act(action.clone())
        .unwrap_or_else(|error| panic!("{action:?} must be accepted: {error:?}"));
    events.extend(result.events);
}

/// Pass priority (answering trigger ordering with the identity order) until
/// either the stack is empty under a Priority window — returned as `None` —
/// or any other prompt parks, which is returned for the test to assert
/// exactly.
fn advance(runner: &mut GameRunner, events: &mut Vec<GameEvent>) -> Option<WaitingFor> {
    for _ in 0..48 {
        let waiting_for = runner.state().waiting_for.clone();
        match waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return None,
            WaitingFor::Priority { .. } => act(runner, GameAction::PassPriority, events),
            WaitingFor::OrderTriggers { triggers, .. } => act(
                runner,
                GameAction::OrderTriggers {
                    order: (0..triggers.len()).collect(),
                },
                events,
            ),
            other => return Some(other),
        }
    }
    panic!(
        "resolution never settled or parked, at {:?}",
        runner.state().waiting_for
    );
}

/// Advance to settlement; any parked prompt is a failure.
fn settle(runner: &mut GameRunner, events: &mut Vec<GameEvent>, why: &str) {
    if let Some(prompt) = advance(runner, events) {
        panic!("{why}: expected the stack to settle, got {prompt:?}");
    }
}

/// Advance to the explore's nonland `DigChoice` and assert it exactly.
fn expect_dig_choice(runner: &mut GameRunner, events: &mut Vec<GameEvent>, revealed: ObjectId) {
    match advance(runner, events) {
        Some(WaitingFor::DigChoice { player, cards, .. }) => {
            assert_eq!(player, P0, "the explorer's controller decides");
            assert_eq!(cards, vec![revealed], "the revealed card is offered");
        }
        other => panic!("expected the explore DigChoice, got {other:?}"),
    }
}

/// Advance to Nicanzil's land trigger's "you may" and assert it exactly.
fn expect_optional(runner: &mut GameRunner, events: &mut Vec<GameEvent>, nicanzil: ObjectId) {
    match advance(runner, events) {
        Some(WaitingFor::OptionalEffectChoice {
            player, source_id, ..
        }) => {
            assert_eq!(player, P0, "Nicanzil's controller decides the \"may\"");
            assert_eq!(source_id, nicanzil, "the optional is Nicanzil's trigger");
        }
        other => panic!("expected Nicanzil's OptionalEffectChoice, got {other:?}"),
    }
}

fn counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn explored_events(events: &[GameEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, GameEvent::Explored { .. }))
        .count()
}

/// CR 701.44b: every authoritative `Explored`, as (explorer snapshot,
/// revealed branch), asserting it carries a snapshot and is immediately
/// followed by its paired `EffectResolved { kind: Explore }` naming the same
/// explorer.
fn explore_pairs(events: &[GameEvent]) -> Vec<(EventObjectSnapshot, Option<ExploredCard>)> {
    events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| {
            let GameEvent::Explored { explorer, revealed } = event else {
                return None;
            };
            let snapshot = explorer
                .as_deref()
                .cloned()
                .unwrap_or_else(|| panic!("an authoritative Explored carries its snapshot"));
            assert!(
                matches!(
                    events.get(index + 1),
                    Some(GameEvent::EffectResolved {
                        kind: EffectKind::Explore,
                        source_id,
                        subject: None,
                    }) if *source_id == snapshot.identity.object_id
                ),
                "Explored must be followed by its paired EffectResolved, events: {events:?}"
            );
            Some((snapshot, *revealed))
        })
        .collect()
}

/// Every `EffectResolved { kind: Explore }`, paired or not.
fn explore_resolutions(events: &[GameEvent]) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::Explore,
                    ..
                }
            )
        })
        .count()
}

/// No explore completion at all: neither half of an `Explored` pair.
fn assert_zero_pair(events: &[GameEvent], why: &str) {
    assert_eq!(explored_events(events), 0, "{why}: events: {events:?}");
    assert_eq!(explore_resolutions(events), 0, "{why}: events: {events:?}");
}

/// The explore carrier the open nonland prompt must hold for `explorer`.
fn nonland_carrier(runner: &GameRunner, explorer: ObjectId) -> Option<ExploreCompletion> {
    Some(ExploreCompletion {
        explorer: ObjectIncarnationRef::from_object(&runner.state().objects[&explorer]),
        revealed: Some(ExploredCard::Nonland),
    })
}

/// The open prompt's explore carrier; panics unless a `DigChoice` is open.
fn open_carrier(runner: &GameRunner) -> Option<ExploreCompletion> {
    match &runner.state().waiting_for {
        WaitingFor::DigChoice {
            explore_completion, ..
        } => *explore_completion,
        other => panic!("expected the explore DigChoice, got {other:?}"),
    }
}

/// Index of the `CardsRevealed` that reveals exactly `card`.
fn reveal_index(events: &[GameEvent], card: ObjectId) -> Option<usize> {
    events.iter().position(|event| {
        matches!(event, GameEvent::CardsRevealed { card_ids, .. } if card_ids == &vec![card])
    })
}

/// Advance to the graveyard move's CR 616.1 ordering prompt and assert P0
/// (the card's owner) decides between both enchantments.
fn expect_redirect_order(
    runner: &mut GameRunner,
    events: &mut Vec<GameEvent>,
    sources: [ObjectId; 2],
) {
    match advance(runner, events) {
        Some(WaitingFor::ReplacementChoice {
            player, candidates, ..
        }) => {
            assert_eq!(player, P0, "CR 616.1: the library card's owner orders");
            for source in sources {
                assert!(
                    candidates
                        .iter()
                        .any(|candidate| candidate.source_id == source),
                    "both redirects are offered, got {candidates:?}"
                );
            }
        }
        other => panic!("expected the redirect ReplacementChoice, got {other:?}"),
    }
}

/// Sources of the triggers collected and waiting to be put on the stack.
fn deferred_sources(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .deferred_triggers
        .iter()
        .map(|deferred| deferred.pending.source_id)
        .collect()
}

/// `EffectResolved { kind: Explore }` events that are not the second half of
/// an `Explored` pair: a replaced explore's bookkeeping (CR 603.2g).
fn unpaired_explore_resolutions(events: &[GameEvent]) -> usize {
    events
        .iter()
        .enumerate()
        .filter(|(index, event)| {
            matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::Explore,
                    ..
                }
            ) && !matches!(
                index.checked_sub(1).and_then(|prior| events.get(prior)),
                Some(GameEvent::Explored { .. })
            )
        })
        .count()
}

/// CR 701.44a (land branch) + CR 603.5 + CR 305.4: a revealed land fires only
/// the land trigger, whose "you may" puts a land card from hand — here the
/// explored Forest itself (ruling: "including the land card you explored") —
/// onto the battlefield tapped.
#[test]
fn nicanzil_land_reveal_puts_a_land_from_hand_onto_battlefield_tapped() {
    let Board {
        mut scenario,
        nicanzil,
        branchwalker,
    } = board();
    let island = scenario.add_land_to_hand(P0, "Island").id();
    let forest = scenario.add_land_to_library_top(P0, "Forest").id();
    let mut runner = scenario.build();
    let mut events = Vec::new();

    cast(&mut runner, branchwalker, &mut events);
    expect_optional(&mut runner, &mut events, nicanzil);

    // Reach: the explore took the land branch.
    assert_eq!(
        zone(&runner, forest),
        Zone::Hand,
        "the revealed land went to hand"
    );
    assert_eq!(
        counters(&runner, branchwalker),
        0,
        "a land reveal adds no counter"
    );

    act(
        &mut runner,
        GameAction::DecideOptionalEffect { accept: true },
        &mut events,
    );
    match runner.state().waiting_for.clone() {
        WaitingFor::EffectZoneChoice {
            player,
            cards,
            zone: from,
            ..
        } => {
            assert_eq!(player, P0);
            assert_eq!(from, Zone::Hand, "the land is chosen from hand");
            assert!(
                cards.contains(&forest) && cards.contains(&island),
                "every land card in hand is offered, got {cards:?}"
            );
        }
        other => panic!("expected the land-from-hand EffectZoneChoice, got {other:?}"),
    }
    act(
        &mut runner,
        GameAction::SelectCards {
            cards: vec![forest],
        },
        &mut events,
    );
    settle(&mut runner, &mut events, "after putting the land");

    // DISCRIMINATING: without the qualified trigger no prompt appears and the
    // Forest stays in hand.
    assert_eq!(
        zone(&runner, forest),
        Zone::Battlefield,
        "the chosen land was put onto the battlefield"
    );
    assert!(
        runner.state().objects[&forest].tapped,
        "the land enters tapped"
    );
    // Negative siblings: the nonland trigger did not fire, and only the chosen
    // land moved.
    assert_eq!(
        counters(&runner, nicanzil),
        0,
        "the nonland trigger stays silent"
    );
    assert_eq!(
        zone(&runner, island),
        Zone::Hand,
        "the unchosen land stays in hand"
    );
    let pairs = explore_pairs(&events);
    assert_eq!(pairs.len(), 1, "one completion, events: {events:?}");
    assert_eq!(pairs[0].0.identity.object_id, branchwalker);
    assert_eq!(pairs[0].1, Some(ExploredCard::Land));
    assert_eq!(unpaired_explore_resolutions(&events), 0);
}

/// CR 603.5: the land trigger's "you may" can be declined; nothing moves.
#[test]
fn nicanzil_land_trigger_may_be_declined() {
    let Board {
        mut scenario,
        nicanzil,
        branchwalker,
    } = board();
    let island = scenario.add_land_to_hand(P0, "Island").id();
    let forest = scenario.add_land_to_library_top(P0, "Forest").id();
    let mut runner = scenario.build();
    let mut events = Vec::new();

    cast(&mut runner, branchwalker, &mut events);
    // Reach: the optional was offered (absent before the qualified trigger).
    expect_optional(&mut runner, &mut events, nicanzil);
    let battlefield_before = runner.state().battlefield.len();

    act(
        &mut runner,
        GameAction::DecideOptionalEffect { accept: false },
        &mut events,
    );
    settle(&mut runner, &mut events, "after declining");

    assert_eq!(zone(&runner, forest), Zone::Hand);
    assert_eq!(zone(&runner, island), Zone::Hand);
    assert_eq!(
        runner.state().battlefield.len(),
        battlefield_before,
        "declining puts nothing onto the battlefield"
    );
    assert_eq!(counters(&runner, nicanzil), 0);
}

/// CR 701.44a (nonland branch): a revealed nonland card fires only the
/// nonland trigger. Ruling: the triggers "care about the characteristics of
/// the card as it was revealed … It doesn't matter what happened to the card
/// after that", so both dispositions of the revealed card give one counter.
/// CR 701.44b: the explore completes only after that disposition, so nothing
/// is published at the reveal and exactly one pair in the answering action.
/// The hostile row puts Rest in Peace (one redirect, no ordering prompt) on
/// the graveyard disposition: the move settles synchronously into exile.
#[test]
fn nicanzil_nonland_reveal_puts_a_counter_on_nicanzil() {
    // (keep the revealed card on top?, Rest in Peace under P1?, its zone afterwards)
    for (keep_on_top, rest_in_peace, expected_zone) in [
        (true, false, Zone::Library),
        (false, false, Zone::Graveyard),
        (false, true, Zone::Exile),
    ] {
        let row = format!("keep_on_top={keep_on_top} rest_in_peace={rest_in_peace}");
        let Board {
            mut scenario,
            nicanzil,
            branchwalker,
        } = board();
        let walker = scenario
            .add_creature_from_oracle(P0, "Wildgrowth Walker", 1, 3, WILDGROWTH_WALKER)
            .id();
        if rest_in_peace {
            scenario.add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE);
        }
        let island = scenario.add_land_to_hand(P0, "Island").id();
        let bolt = scenario
            .add_spell_to_library_top(P0, "Lightning Bolt", true)
            .id();
        let mut runner = scenario.build();
        let life_before = runner.state().players[0].life;
        let mut events = Vec::new();

        cast(&mut runner, branchwalker, &mut events);
        expect_dig_choice(&mut runner, &mut events, bolt);
        let open = events.len();
        // Reach: the reveal happened and the explorer got its counter.
        assert_eq!(counters(&runner, branchwalker), 1, "{row}");
        // DISCRIMINATING (CR 701.44b): the reveal publishes no completion.
        assert_zero_pair(&events[..open], &format!("at the open prompt, {row}"));
        assert_eq!(counters(&runner, nicanzil), 0, "{row}");
        assert!(
            runner.state().stack.is_empty(),
            "{row}: no trigger waits yet"
        );
        // The prompt carries the explorer and the reveal-time branch.
        assert_eq!(
            open_carrier(&runner),
            nonland_carrier(&runner, branchwalker),
            "{row}"
        );
        // V7 (CR 701.44a + CR 701.20a): the opponent's copy keeps the carrier;
        // the rebuild ran (card identities blanked).
        match filter_state_for_viewer(runner.state(), P1).waiting_for {
            WaitingFor::DigChoice {
                cards,
                explore_completion,
                ..
            } => {
                assert_eq!(cards, vec![ObjectId(0)], "{row}: the rebuild ran");
                assert_eq!(explore_completion, open_carrier(&runner), "{row}");
            }
            other => panic!("{row}: expected P1's DigChoice copy, got {other:?}"),
        }

        let cards = if keep_on_top { vec![bolt] } else { vec![] };
        act(&mut runner, GameAction::SelectCards { cards }, &mut events);
        let answer = events.len();
        // DISCRIMINATING: the disposition publishes exactly one pair.
        let answered = explore_pairs(&events[open..answer]);
        assert_eq!(
            answered.len(),
            1,
            "{row}: events: {:?}",
            &events[open..answer]
        );
        assert_eq!(answered[0].0.identity.object_id, branchwalker, "{row}");
        assert_eq!(answered[0].1, Some(ExploredCard::Nonland), "{row}");
        // Negative: no optional (land-trigger) prompt is ever offered.
        settle(&mut runner, &mut events, "the nonland branch has no prompt");

        assert_eq!(counters(&runner, branchwalker), 1, "{row}");
        assert_eq!(zone(&runner, bolt), expected_zone, "{row}");
        // The nonland trigger put its counter on Nicanzil.
        assert_eq!(
            counters(&runner, nicanzil),
            1,
            "the nonland trigger fires once whatever happens to the card, {row}"
        );
        assert_eq!(counters(&runner, walker), 1, "{row}: Walker triggered");
        assert_eq!(runner.state().players[0].life, life_before + 3, "{row}");
        assert_eq!(
            zone(&runner, island),
            Zone::Hand,
            "the land trigger stays silent"
        );
        // CR 701.44b: exactly one completion, published under the new shape
        // with its paired `EffectResolved { Explore }` and nothing else.
        let pairs = explore_pairs(&events);
        assert_eq!(pairs.len(), 1, "{row}");
        assert_eq!(unpaired_explore_resolutions(&events), 0, "{row}");
    }
}

/// CR 701.44b + CR 616.1 + CR 616.1e + CR 616.1f: Rest in Peace and Leyline
/// of the Void (both under P1) both apply to the graveyard disposition, so
/// P0, the card's owner, orders them. The explore is complete only once that
/// paused move settles: nothing is published at the reveal or by the
/// `SelectCards` that pauses, and exactly one pair by the choice, in either
/// order. Ruling: the nonland trigger fires although the card was exiled.
#[test]
fn nicanzil_nonland_graveyard_redirect_publishes_after_replacement_choice() {
    for index in [0, 1] {
        let Board {
            mut scenario,
            nicanzil,
            branchwalker,
        } = board();
        let rest_in_peace = scenario
            .add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE)
            .id();
        let leyline = scenario
            .add_enchantment_from_oracle(P1, "Leyline of the Void", LEYLINE_OF_THE_VOID)
            .id();
        let walker = scenario
            .add_creature_from_oracle(P0, "Wildgrowth Walker", 1, 3, WILDGROWTH_WALKER)
            .id();
        let bolt = scenario
            .add_spell_to_library_top(P0, "Lightning Bolt", true)
            .id();
        let mut runner = scenario.build();
        let life_before = runner.state().players[0].life;
        let mut events = Vec::new();

        cast(&mut runner, branchwalker, &mut events);
        expect_dig_choice(&mut runner, &mut events, bolt);
        let open = events.len();
        assert_zero_pair(
            &events[..open],
            &format!("at the open prompt, index={index}"),
        );

        act(
            &mut runner,
            GameAction::SelectCards { cards: vec![] },
            &mut events,
        );
        let paused = events.len();
        expect_redirect_order(&mut runner, &mut events, [rest_in_peace, leyline]);
        assert_eq!(
            events.len(),
            paused,
            "the pause is the SelectCards' own prompt"
        );
        // DISCRIMINATING: the paused disposition publishes nothing yet.
        assert_zero_pair(
            &events[open..paused],
            &format!("at the pause, index={index}"),
        );
        assert_eq!(counters(&runner, nicanzil), 0, "index={index}");
        // Reach: the card was revealed, has not moved, and its graveyard move
        // is the pending proposal the ordering choice will settle.
        assert!(
            reveal_index(&events[..open], bolt).is_some(),
            "the explore revealed bolt, index={index}"
        );
        assert_eq!(zone(&runner, bolt), Zone::Library, "index={index}");
        assert!(
            matches!(
                runner.state().pending_replacement.as_ref().map(|pending| &pending.proposed),
                Some(ProposedEvent::ZoneChange {
                    object_id,
                    from: Zone::Library,
                    to: Zone::Graveyard,
                    ..
                }) if *object_id == bolt
            ),
            "the paused proposal is bolt's graveyard move, index={index}"
        );

        act(
            &mut runner,
            GameAction::ChooseReplacement { index },
            &mut events,
        );
        let chosen = events.len();
        // DISCRIMINATING: the settled move completes the explore, once.
        let published = explore_pairs(&events[paused..chosen]);
        assert_eq!(
            published.len(),
            1,
            "index={index}: events: {:?}",
            &events[paused..chosen]
        );
        assert_eq!(published[0].0.identity.object_id, branchwalker);
        assert_eq!(published[0].1, Some(ExploredCard::Nonland));
        assert_eq!(zone(&runner, bolt), Zone::Exile, "index={index}");

        settle(&mut runner, &mut events, "after the redirect choice");
        assert_eq!(counters(&runner, nicanzil), 1, "index={index}");
        assert_eq!(counters(&runner, walker), 1, "index={index}");
        assert_eq!(runner.state().players[0].life, life_before + 3);
        assert_eq!(explore_pairs(&events).len(), 1, "index={index}");
        assert_eq!(unpaired_explore_resolutions(&events), 0, "index={index}");
    }
}

/// CR 701.44a + CR 701.44b (ruling: "If no card is revealed … the exploring
/// creature receives a +1/+1 counter"): an explore of an empty library still
/// happens, so the unqualified Wildgrowth Walker trigger fires, but it
/// revealed neither a land nor a nonland card, so neither Nicanzil trigger does.
#[test]
fn nicanzil_empty_library_explore_fires_neither_qualified_trigger() {
    let Board {
        mut scenario,
        nicanzil,
        branchwalker,
    } = board();
    let walker = scenario
        .add_creature_from_oracle(P0, "Wildgrowth Walker", 1, 3, WILDGROWTH_WALKER)
        .id();
    let island = scenario.add_land_to_hand(P0, "Island").id();
    let mut runner = scenario.build();
    assert!(
        runner.state().players[0].library.is_empty(),
        "fixture: P0's library is empty"
    );
    let life_before = runner.state().players[0].life;
    let mut events = Vec::new();

    cast(&mut runner, branchwalker, &mut events);
    // Negative: no optional prompt is offered.
    settle(
        &mut runner,
        &mut events,
        "an empty-library explore has no prompt",
    );

    assert_eq!(
        counters(&runner, branchwalker),
        1,
        "the explorer gets its counter"
    );
    // Positive reach-guard: the unqualified trigger saw the explore.
    assert_eq!(counters(&runner, walker), 1, "Wildgrowth Walker triggered");
    assert_eq!(runner.state().players[0].life, life_before + 3);
    // Neither qualified trigger fires.
    assert_eq!(
        counters(&runner, nicanzil),
        0,
        "no nonland card was revealed"
    );
    assert_eq!(
        zone(&runner, island),
        Zone::Hand,
        "no land card was revealed"
    );
    // CR 701.44b: exactly one completion, revealing nothing, with its paired
    // `EffectResolved { Explore }` and nothing else.
    let pairs = explore_pairs(&events);
    assert_eq!(pairs.len(), 1, "events: {events:?}");
    assert_eq!(pairs[0].0.identity.object_id, branchwalker);
    assert_eq!(pairs[0].1, None);
    assert_eq!(unpaired_explore_resolutions(&events), 0);
}

/// CR 603.2g + CR 614.6: under Topography Tracker ("If a creature you control
/// would explore, instead it explores, then it explores again") the replaced
/// explore never happens, so only the two performed explores trigger. Ruling:
/// a nonland card left on top is revealed again by the next explore, and each
/// explore of it fires the nonland trigger. CR 701.44b + CR 608.2c: the first
/// explore completes (after its disposition) before the second one reveals.
#[test]
fn nicanzil_replaced_explore_counts_only_performed_explores() {
    let Board {
        mut scenario,
        nicanzil,
        branchwalker,
    } = board();
    scenario.add_creature_from_oracle(P0, "Topography Tracker", 2, 2, TOPOGRAPHY_TRACKER);
    let walker = scenario
        .add_creature_from_oracle(P0, "Wildgrowth Walker", 1, 3, WILDGROWTH_WALKER)
        .id();
    let bolt = scenario
        .add_spell_to_library_top(P0, "Lightning Bolt", true)
        .id();
    let mut runner = scenario.build();
    let life_before = runner.state().players[0].life;
    let mut events = Vec::new();

    cast(&mut runner, branchwalker, &mut events);
    expect_dig_choice(&mut runner, &mut events, bolt);
    let open = events.len();
    // DISCRIMINATING: before the first disposition, only the replaced
    // explore's unpaired bookkeeping exists (CR 603.2g).
    assert_eq!(explored_events(&events[..open]), 0, "events: {events:?}");
    assert_eq!(explore_resolutions(&events[..open]), 1);
    assert_eq!(unpaired_explore_resolutions(&events[..open]), 1);

    act(
        &mut runner,
        GameAction::SelectCards { cards: vec![bolt] },
        &mut events,
    );
    let first = events.len();
    // Reach: the second explore revealed and opened its own prompt in the
    // same action, carrying its own completion.
    assert_eq!(
        open_carrier(&runner),
        nonland_carrier(&runner, branchwalker),
        "the second explore's prompt is open"
    );
    let slice = &events[open..first];
    let second_reveal = reveal_index(slice, bolt).expect("the second explore revealed bolt");
    // DISCRIMINATING: explore #1 is published before explore #2 reveals.
    assert_eq!(explored_events(slice), 1, "slice: {slice:?}");
    let explored_at = slice
        .iter()
        .position(|event| matches!(event, GameEvent::Explored { .. }))
        .unwrap();
    assert!(
        explored_at < second_reveal,
        "explore #1 completes before explore #2 reveals, slice: {slice:?}"
    );

    expect_dig_choice(&mut runner, &mut events, bolt);
    act(
        &mut runner,
        GameAction::SelectCards { cards: vec![bolt] },
        &mut events,
    );
    assert_eq!(
        explore_pairs(&events[first..]).len(),
        1,
        "the second disposition publishes explore #2"
    );
    settle(&mut runner, &mut events, "after both explores");

    assert_eq!(
        counters(&runner, branchwalker),
        2,
        "two explores were performed"
    );
    assert_eq!(
        zone(&runner, bolt),
        Zone::Library,
        "the card was kept on top"
    );
    assert_eq!(
        explored_events(&events),
        2,
        "one completion per performed explore"
    );
    let pairs = explore_pairs(&events);
    assert!(
        pairs.iter().all(|(snapshot, revealed)| {
            snapshot.identity.object_id == branchwalker && *revealed == Some(ExploredCard::Nonland)
        }),
        "both performed explores name Branchwalker's nonland reveal"
    );
    // CR 603.2g: the replaced explore's bookkeeping is the one unpaired
    // `EffectResolved { Explore }`.
    assert_eq!(unpaired_explore_resolutions(&events), 1);
    // The replaced explore triggers nothing.
    assert_eq!(
        counters(&runner, nicanzil),
        2,
        "one counter per nonland explore"
    );
    assert_eq!(
        counters(&runner, walker),
        2,
        "one trigger per performed explore"
    );
    assert_eq!(runner.state().players[0].life, life_before + 6);
}

/// CR 701.44b + CR 608.2c + CR 616.1: the Topography Tracker chain with both
/// graveyard dispositions paused on Rest in Peace + Leyline of the Void
/// ordering. Explore #1 is published by its own `ChooseReplacement`, before
/// explore #2 reveals the next card; explore #2 is published by the second.
#[test]
fn nicanzil_replaced_explore_paused_dispositions_keep_their_order() {
    let Board {
        mut scenario,
        nicanzil,
        branchwalker,
    } = board();
    scenario.add_creature_from_oracle(P0, "Topography Tracker", 2, 2, TOPOGRAPHY_TRACKER);
    let walker = scenario
        .add_creature_from_oracle(P0, "Wildgrowth Walker", 1, 3, WILDGROWTH_WALKER)
        .id();
    let rest_in_peace = scenario
        .add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE)
        .id();
    let leyline = scenario
        .add_enchantment_from_oracle(P1, "Leyline of the Void", LEYLINE_OF_THE_VOID)
        .id();
    // Added second-from-top first, so Bolt ends on top.
    let growth = scenario
        .add_spell_to_library_top(P0, "Giant Growth", true)
        .id();
    let bolt = scenario
        .add_spell_to_library_top(P0, "Lightning Bolt", true)
        .id();
    let mut runner = scenario.build();
    let life_before = runner.state().players[0].life;
    let mut events = Vec::new();

    cast(&mut runner, branchwalker, &mut events);
    expect_dig_choice(&mut runner, &mut events, bolt);
    act(
        &mut runner,
        GameAction::SelectCards { cards: vec![] },
        &mut events,
    );
    expect_redirect_order(&mut runner, &mut events, [rest_in_peace, leyline]);
    assert_eq!(
        explored_events(&events),
        0,
        "nothing completes before the choice"
    );
    let paused = events.len();

    act(
        &mut runner,
        GameAction::ChooseReplacement { index: 0 },
        &mut events,
    );
    let first = events.len();
    // DISCRIMINATING (CR 603.2 + CR 603.3b): this answer ends on explore #2's
    // prompt, so explore #1's observers are collected by the answer itself:
    // Wildgrowth Walker's and Nicanzil's triggers wait to be put on the stack.
    let deferred = deferred_sources(&runner);
    assert_eq!(deferred.len(), 2, "deferred sources: {deferred:?}");
    assert_eq!(
        deferred.iter().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([walker, nicanzil]),
        "explore #1's observers are deferred"
    );
    let slice = &events[paused..first];
    // Reach: explore #2 revealed the next card and opened its prompt.
    let second_reveal = reveal_index(slice, growth).expect("explore #2 revealed the next card");
    assert_eq!(
        open_carrier(&runner),
        nonland_carrier(&runner, branchwalker),
        "explore #2's prompt is open"
    );
    // DISCRIMINATING: explore #1's pair precedes explore #2's reveal, and
    // explore #2 is not published here.
    let pairs = explore_pairs(slice);
    assert_eq!(pairs.len(), 1, "slice: {slice:?}");
    assert_eq!(pairs[0].1, Some(ExploredCard::Nonland));
    let explored_at = slice
        .iter()
        .position(|event| matches!(event, GameEvent::Explored { .. }))
        .unwrap();
    assert!(explored_at < second_reveal, "slice: {slice:?}");
    assert_eq!(zone(&runner, bolt), Zone::Exile);

    act(
        &mut runner,
        GameAction::SelectCards { cards: vec![] },
        &mut events,
    );
    expect_redirect_order(&mut runner, &mut events, [rest_in_peace, leyline]);
    let paused_again = events.len();
    assert_eq!(explore_pairs(&events[first..paused_again]).len(), 0);
    act(
        &mut runner,
        GameAction::ChooseReplacement { index: 0 },
        &mut events,
    );
    assert_eq!(
        explore_pairs(&events[paused_again..]).len(),
        1,
        "the second choice publishes explore #2"
    );
    settle(&mut runner, &mut events, "after both paused explores");

    assert_eq!(counters(&runner, branchwalker), 2);
    assert_eq!(counters(&runner, nicanzil), 2);
    assert_eq!(counters(&runner, walker), 2);
    assert_eq!(runner.state().players[0].life, life_before + 6);
    assert_eq!(explore_pairs(&events).len(), 2);
    assert_eq!(unpaired_explore_resolutions(&events), 1);
    assert_eq!(zone(&runner, bolt), Zone::Exile);
    assert_eq!(zone(&runner, growth), Zone::Exile);
}

/// Three players: Nicanzil and a zero-cost Branchwalker in P0's hand, Bolt on
/// top of P0's library, and optionally both graveyard redirects under P1.
fn three_player_board(redirects: bool) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Nicanzil, Current Conductor", 2, 3, NICANZIL);
    let branchwalker = scenario
        .add_creature_to_hand_from_oracle(P0, "Merfolk Branchwalker", 2, 1, MERFOLK_BRANCHWALKER)
        .with_mana_cost(ManaCost::zero())
        .id();
    if redirects {
        scenario.add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE);
        scenario.add_enchantment_from_oracle(P1, "Leyline of the Void", LEYLINE_OF_THE_VOID);
    }
    let bolt = scenario
        .add_spell_to_library_top(P0, "Lightning Bolt", true)
        .id();
    (scenario.build(), branchwalker, bolt)
}

/// Concede for `player`, returning the Concede act's slice bounds
/// `(conceded, conceded_end)` after asserting nothing was published before it.
fn concede(
    runner: &mut GameRunner,
    events: &mut Vec<GameEvent>,
    player: PlayerId,
) -> (usize, usize) {
    let conceded = events.len();
    assert_zero_pair(
        &events[..conceded],
        "nothing is published before the departure",
    );
    act(runner, GameAction::Concede { player_id: player }, events);
    (conceded, events.len())
}

/// Answer every remaining prompt the plain way (keep nothing, the first
/// replacement, the identity trigger order) until the stack is empty under
/// priority and nothing is resolving.
fn drive_to_settlement(runner: &mut GameRunner, events: &mut Vec<GameEvent>) {
    for _ in 0..30 {
        let state = runner.state();
        let action = match state.waiting_for.clone() {
            WaitingFor::Priority { .. }
                if state.stack.is_empty() && state.resolving_stack_entry.is_none() =>
            {
                return;
            }
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DigChoice { .. } => GameAction::SelectCards { cards: vec![] },
            WaitingFor::ReplacementChoice { .. } => GameAction::ChooseReplacement { index: 0 },
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            other => panic!("unexpected prompt while settling: {other:?}"),
        };
        act(runner, action, events);
    }
    panic!(
        "the departure run never settled, at {:?}",
        runner.state().waiting_for
    );
}

/// CR 701.44b: exactly one explore completed over the whole run, and no
/// completion was published twice.
fn assert_one_pair(events: &[GameEvent]) {
    assert_eq!(explore_pairs(events).len(), 1, "events: {events:?}");
    assert_eq!(explore_resolutions(events), 1, "events: {events:?}");
    assert_eq!(
        unpaired_explore_resolutions(events),
        0,
        "events: {events:?}"
    );
}

/// The Concede act's slice holds the one pair, naming `explorer`'s nonland
/// reveal.
fn assert_pair_in_concession(events: &[GameEvent], explorer: ObjectId) {
    let pairs = explore_pairs(events);
    assert_eq!(pairs.len(), 1, "Concede slice: {events:?}");
    assert_eq!(pairs[0].0.identity.object_id, explorer);
    assert_eq!(pairs[0].1, Some(ExploredCard::Nonland));
}

/// CR 608.2m + CR 800.4a + CR 701.44b: the explore's controller concedes at
/// the open prompt. Branchwalker's trigger has started to resolve, so it keeps
/// resolving. The revealed card left the game with its owner (CR 800.4a), so
/// the put-back-or-graveyard step is impossible (CR 609.3) and the explore
/// still completes: exactly one pair.
#[test]
fn explore_prompt_controllers_concession_still_completes_the_explore() {
    let (mut runner, branchwalker, bolt) = three_player_board(false);
    let mut events = Vec::new();

    cast(&mut runner, branchwalker, &mut events);
    expect_dig_choice(&mut runner, &mut events, bolt);
    // Reach: the prompt is open with its carrier, after the reveal.
    assert!(open_carrier(&runner).is_some());
    assert_eq!(counters(&runner, branchwalker), 1);

    let (conceded, conceded_end) = concede(&mut runner, &mut events, P0);
    assert!(runner.state().players[0].is_eliminated, "P0 left the game");
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::DigChoice { .. }),
        "the departure answered the prompt, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        zone(&runner, bolt),
        Zone::Exile,
        "CR 800.4a: the card left the game with its owner"
    );
    // DISCRIMINATING: the departure's answer completes the explore.
    assert_pair_in_concession(&events[conceded..conceded_end], branchwalker);

    drive_to_settlement(&mut runner, &mut events);
    assert_one_pair(&events);
}

/// CR 800.4a: a bystander's concession leaves the explore prompt and its
/// carrier intact; the controller's answer then publishes exactly one pair.
#[test]
fn explore_prompt_bystander_concession_keeps_the_prompt() {
    let (mut runner, branchwalker, bolt) = three_player_board(false);
    let mut events = Vec::new();

    cast(&mut runner, branchwalker, &mut events);
    expect_dig_choice(&mut runner, &mut events, bolt);
    let carrier = open_carrier(&runner);
    assert_eq!(carrier, nonland_carrier(&runner, branchwalker));

    act(
        &mut runner,
        GameAction::Concede {
            player_id: PlayerId(2),
        },
        &mut events,
    );
    assert!(runner.state().players[2].is_eliminated, "P2 left the game");
    assert_eq!(open_carrier(&runner), carrier, "the prompt survives intact");
    assert_zero_pair(&events, "nothing is published before the answer");

    let answered = events.len();
    act(
        &mut runner,
        GameAction::SelectCards { cards: vec![bolt] },
        &mut events,
    );
    let pairs = explore_pairs(&events[answered..]);
    assert_eq!(pairs.len(), 1, "events: {:?}", &events[answered..]);
    assert_eq!(pairs[0].0.identity.object_id, branchwalker);
}

/// CR 608.2m + CR 800.4a + CR 701.44b: the explore's controller concedes
/// while the graveyard disposition waits on the CR 616.1 redirect order. The
/// resolution keeps going, the card left the game with its owner (CR 800.4a),
/// and the explore completes when the departure settles the parked move:
/// exactly one pair.
#[test]
fn explore_paused_disposition_survives_its_controllers_concession() {
    let (mut runner, branchwalker, bolt) = three_player_board(true);
    let mut events = Vec::new();

    cast(&mut runner, branchwalker, &mut events);
    expect_dig_choice(&mut runner, &mut events, bolt);
    act(
        &mut runner,
        GameAction::SelectCards { cards: vec![] },
        &mut events,
    );
    // Reach: the move is parked on P0's ordering choice.
    match &runner.state().waiting_for {
        WaitingFor::ReplacementChoice { player, .. } => assert_eq!(*player, P0),
        other => panic!("expected the redirect ReplacementChoice, got {other:?}"),
    }

    let (conceded, conceded_end) = concede(&mut runner, &mut events, P0);
    let slice = &events[conceded..conceded_end];
    assert!(runner.state().players[0].is_eliminated, "P0 left the game");
    // CR 800.4a: the card left the game with its owner, once, without any
    // redirect applying, between the loss and the elimination.
    let moves: Vec<usize> = slice
        .iter()
        .enumerate()
        .filter(|(_, event)| {
            matches!(
                event,
                GameEvent::ZoneChanged {
                    object_id,
                    from: Some(Zone::Library),
                    to: Zone::Exile,
                    ..
                } if *object_id == bolt
            )
        })
        .map(|(index, _)| index)
        .collect();
    assert_eq!(moves.len(), 1, "Concede slice: {slice:?}");
    let lost = slice
        .iter()
        .position(
            |event| matches!(event, GameEvent::PlayerLost { player_id, .. } if *player_id == P0),
        )
        .expect("P0 lost the game");
    let eliminated = slice
        .iter()
        .position(
            |event| matches!(event, GameEvent::PlayerEliminated { player_id } if *player_id == P0),
        )
        .expect("P0 was eliminated");
    assert!(
        lost < moves[0] && moves[0] < eliminated,
        "Concede slice: {slice:?}"
    );
    assert!(
        !slice
            .iter()
            .any(|event| matches!(event, GameEvent::ReplacementApplied { .. })),
        "no redirect applied, Concede slice: {slice:?}"
    );
    assert!(runner.state().pending_replacement.is_none());
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "the parked move settled, got {:?}",
        runner.state().waiting_for
    );
    // DISCRIMINATING: the settled move completes the explore.
    assert_pair_in_concession(slice, branchwalker);

    drive_to_settlement(&mut runner, &mut events);
    assert_one_pair(&events);
}

/// CR 104.1: in a duel the concession ends the game at once, before the
/// explore's process completes, so nothing is published.
#[test]
fn explore_prompt_duel_concession_ends_the_game_unpublished() {
    let Board {
        mut scenario,
        branchwalker,
        ..
    } = board();
    let bolt = scenario
        .add_spell_to_library_top(P0, "Lightning Bolt", true)
        .id();
    let mut runner = scenario.build();
    let mut events = Vec::new();

    cast(&mut runner, branchwalker, &mut events);
    expect_dig_choice(&mut runner, &mut events, bolt);
    assert!(open_carrier(&runner).is_some());

    act(
        &mut runner,
        GameAction::Concede { player_id: P0 },
        &mut events,
    );
    // Reach: the game is over.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::GameOver { winner: Some(P1) }
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    assert_zero_pair(&events, "the game ended before the explore completed");
}

/// The ceased-token run: everything V1 and its opponent-observer sibling
/// assert on.
struct CeasedTokenRun {
    runner: GameRunner,
    events: Vec<GameEvent>,
    token: ObjectId,
    forest: ObjectId,
    walker: ObjectId,
    /// Nicanzil "you may" prompts offered over the whole run.
    nicanzil_optionals: usize,
    /// The Forest's zone when Nicanzil's optional was first offered.
    forest_zone_at_optional: Option<Zone>,
    life_before: [i32; 2],
}

/// CR 701.44c + CR 111.7 + CR 704.5d: Nicanzil and Merfolk Branchwalker are on
/// the battlefield with a Forest on top of P0's library and Wildgrowth Walker
/// under `walker_controller`. Cackling Counterpart copies Branchwalker; with
/// the token's ETB explore trigger on the stack, Unsummon bounces the token,
/// which then ceases to exist. The trigger resolves: the token explores
/// through its last known information. Nicanzil's optional is accepted and the
/// explored Forest is put onto the battlefield.
fn run_ceased_token_explore(walker_controller: engine::types::player::PlayerId) -> CeasedTokenRun {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let nicanzil = scenario
        .add_creature_from_oracle(P0, "Nicanzil, Current Conductor", 2, 3, NICANZIL)
        .id();
    let branchwalker = scenario
        .add_creature_from_oracle(P0, "Merfolk Branchwalker", 2, 1, MERFOLK_BRANCHWALKER)
        .id();
    let walker = scenario
        .add_creature_from_oracle(
            walker_controller,
            "Wildgrowth Walker",
            1,
            3,
            WILDGROWTH_WALKER,
        )
        .id();
    let forest = scenario.add_land_to_library_top(P0, "Forest").id();
    let counterpart = scenario
        .add_spell_to_hand_from_oracle(P0, "Cackling Counterpart", true, CACKLING_COUNTERPART)
        .with_mana_cost(ManaCost::zero())
        .id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    let life_before = [
        runner.state().players[0].life,
        runner.state().players[1].life,
    ];
    let mut events = Vec::new();

    let committed = runner
        .cast(counterpart)
        .target_objects(&[branchwalker])
        .commit();
    events.extend(committed.events().iter().cloned());

    // Pass until the token's own ETB explore trigger waits on the stack.
    let mut token = None;
    for _ in 0..16 {
        token = token.or_else(|| {
            events.iter().find_map(|event| match event {
                GameEvent::TokenCreated { object_id, .. } => Some(*object_id),
                _ => None,
            })
        });
        let trigger_up = token.is_some_and(|token| {
            runner.state().stack.iter().any(|entry| {
                entry.source_id == token
                    && matches!(
                        entry.kind,
                        engine::types::game_state::StackEntryKind::TriggeredAbility { .. }
                    )
            })
        });
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if trigger_up => break,
            WaitingFor::Priority { .. } => act(&mut runner, GameAction::PassPriority, &mut events),
            WaitingFor::OrderTriggers { triggers, .. } => act(
                &mut runner,
                GameAction::OrderTriggers {
                    order: (0..triggers.len()).collect(),
                },
                &mut events,
            ),
            other => panic!("unexpected prompt before the token's trigger: {other:?}"),
        }
    }
    let token = token.expect("Cackling Counterpart created a token");
    // REACH: the token is on the battlefield and its explore trigger waits.
    assert_eq!(
        zone(&runner, token),
        Zone::Battlefield,
        "reach: token entered"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach: only the token's trigger is on the stack"
    );

    let committed = runner.cast(unsummon).target_objects(&[token]).commit();
    events.extend(committed.events().iter().cloned());
    for _ in 0..8 {
        if runner.state().stack.len() == 1 {
            break;
        }
        act(&mut runner, GameAction::PassPriority, &mut events);
    }
    // REACH: Unsummon resolved while the trigger waits, and the bounced
    // token ceased to exist (CR 111.7 + CR 704.5d).
    assert_eq!(runner.state().stack.len(), 1, "reach: Unsummon resolved");
    assert!(
        !runner.state().objects.contains_key(&token),
        "reach: the bounced token ceased to exist"
    );

    let mut nicanzil_optionals = 0;
    let mut forest_zone_at_optional = None;
    for _ in 0..8 {
        match advance(&mut runner, &mut events) {
            None => break,
            Some(WaitingFor::OptionalEffectChoice { source_id, .. }) if source_id == nicanzil => {
                nicanzil_optionals += 1;
                forest_zone_at_optional.get_or_insert(zone(&runner, forest));
                act(
                    &mut runner,
                    GameAction::DecideOptionalEffect { accept: true },
                    &mut events,
                );
            }
            Some(WaitingFor::EffectZoneChoice { cards, .. }) if cards.contains(&forest) => act(
                &mut runner,
                GameAction::SelectCards {
                    cards: vec![forest],
                },
                &mut events,
            ),
            Some(other) => panic!("unexpected prompt resolving the explore: {other:?}"),
        }
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty(),
        "resolution must settle, got {:?}",
        runner.state().waiting_for
    );

    CeasedTokenRun {
        runner,
        events,
        token,
        forest,
        walker,
        nicanzil_optionals,
        forest_zone_at_optional,
        life_before,
    }
}

/// Assert the run's one explore completion names the ceased token through its
/// last known information, and that P1's viewer copy keeps the snapshot (the
/// token was never a hidden library occurrence).
fn assert_ceased_token_completion(run: &CeasedTokenRun) {
    let pairs = explore_pairs(&run.events);
    assert_eq!(pairs.len(), 1, "one completion, events: {:?}", run.events);
    let (snapshot, revealed) = &pairs[0];
    assert_eq!(snapshot.identity.object_id, run.token);
    assert!(snapshot.is_token, "LKI records the explorer was a token");
    assert_eq!(snapshot.controller, P0, "LKI controller is P0");
    assert_eq!(snapshot.zone, Zone::Battlefield, "LKI is the battlefield");
    assert_eq!(*revealed, Some(ExploredCard::Land));
    assert_eq!(unpaired_explore_resolutions(&run.events), 0);

    let viewer_copy = filter_events_for_viewer(&run.events, run.runner.state(), P1);
    assert!(
        viewer_copy.iter().any(|event| matches!(
            event,
            GameEvent::Explored {
                explorer: Some(explorer),
                ..
            } if explorer.identity.object_id == run.token
        )),
        "the opponent's copy keeps a public explorer's snapshot"
    );
}

/// CR 701.44c (ruling: "a creature that left the battlefield before it
/// explores still explores; 'whenever a creature you control explores'
/// triggers as appropriate") + CR 111.7 + CR 704.5d: a token copy of Merfolk
/// Branchwalker bounced in response to its own ETB explore ceases to exist,
/// yet its explore reveals the Forest, and Nicanzil's land trigger — matched
/// on the token's last known information — offers its land placement exactly
/// once. Wildgrowth Walker's unqualified trigger fires too.
#[test]
fn nicanzil_ceased_token_explorer_offers_land_placement_once() {
    let run = run_ceased_token_explore(P0);

    assert!(
        !run.runner.state().objects.contains_key(&run.token),
        "the token ceased to exist"
    );
    assert_eq!(
        run.forest_zone_at_optional,
        Some(Zone::Hand),
        "the explore delivered the Forest to hand before Nicanzil's prompt"
    );
    assert_ceased_token_completion(&run);
    // DISCRIMINATING: matching the live object at the token's id finds nothing,
    // so neither trigger fires without the LKI snapshot.
    assert_eq!(
        run.nicanzil_optionals, 1,
        "Nicanzil's land placement is offered exactly once"
    );
    assert_eq!(
        zone(&run.runner, run.forest),
        Zone::Battlefield,
        "the explored Forest was put onto the battlefield"
    );
    assert!(run.runner.state().objects[&run.forest].tapped);
    assert_eq!(counters(&run.runner, run.walker), 1, "Walker triggered");
    assert_eq!(run.runner.state().players[0].life, run.life_before[0] + 3);
}

/// CR 701.44c: the ceased token's last known controller is P0, so an
/// opponent's Wildgrowth Walker ("a creature you control") must not fire.
#[test]
fn nicanzil_ceased_token_explorer_spares_opponent_walker() {
    let run = run_ceased_token_explore(P1);

    // Positive reach-guard: the snapshot matched P0's observer, so the P1
    // negative below is not an upstream short-circuit.
    assert_eq!(run.nicanzil_optionals, 1, "Nicanzil (P0) still fires");
    assert_ceased_token_completion(&run);
    assert_eq!(
        counters(&run.runner, run.walker),
        0,
        "P1's Walker sees no creature it controls explore"
    );
    assert_eq!(
        run.runner.state().players[1].life,
        run.life_before[1],
        "P1 gains no life"
    );
}

/// Enduring Scalelord {4}{G}{W} Creature — Dragon 4/4 — verbatim Oracle text.
const ENDURING_SCALELORD: &str = "Flying\nWhenever one or more +1/+1 counters are put on another creature you control, you may put a +1/+1 counter on this creature.";

/// CR 603.2 + CR 603.3b: on the paused Topography Tracker chain, the first
/// `ChooseReplacement` completes explore #1 and explore #2 then reveals and
/// puts its counter on Branchwalker before its own prompt opens. That answer
/// ends on a prompt, so it collects its own observers: Enduring Scalelord
/// triggers for both explores' counters.
#[test]
fn nicanzil_paused_chain_answer_collects_its_counter_observers() {
    let Board {
        mut scenario,
        branchwalker,
        ..
    } = board();
    scenario.add_creature_from_oracle(P0, "Topography Tracker", 2, 2, TOPOGRAPHY_TRACKER);
    let scalelord = scenario
        .add_creature_from_oracle(P0, "Enduring Scalelord", 4, 4, ENDURING_SCALELORD)
        .id();
    let rest_in_peace = scenario
        .add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE)
        .id();
    let leyline = scenario
        .add_enchantment_from_oracle(P1, "Leyline of the Void", LEYLINE_OF_THE_VOID)
        .id();
    // Added second-from-top first, so Bolt ends on top.
    let growth = scenario
        .add_spell_to_library_top(P0, "Giant Growth", true)
        .id();
    let bolt = scenario
        .add_spell_to_library_top(P0, "Lightning Bolt", true)
        .id();
    let mut runner = scenario.build();
    let mut events = Vec::new();

    cast(&mut runner, branchwalker, &mut events);
    expect_dig_choice(&mut runner, &mut events, bolt);
    act(
        &mut runner,
        GameAction::SelectCards { cards: vec![] },
        &mut events,
    );
    expect_redirect_order(&mut runner, &mut events, [rest_in_peace, leyline]);
    let paused = events.len();
    act(
        &mut runner,
        GameAction::ChooseReplacement { index: 0 },
        &mut events,
    );
    // Reach: explore #2 revealed the next card, countered Branchwalker again
    // and opened its prompt.
    assert!(reveal_index(&events[paused..], growth).is_some());
    assert_eq!(counters(&runner, branchwalker), 2);
    assert_eq!(
        open_carrier(&runner),
        nonland_carrier(&runner, branchwalker),
        "explore #2's prompt is open"
    );
    // DISCRIMINATING: both counter placements have Scalelord's trigger
    // waiting, the second collected by the answer itself.
    let scalelord_triggers = deferred_sources(&runner)
        .into_iter()
        .filter(|source| *source == scalelord)
        .count();
    assert_eq!(
        scalelord_triggers,
        2,
        "deferred sources: {:?}",
        deferred_sources(&runner)
    );
}

/// Leisure Bicycle {2} Artifact — Vehicle 2/1 — verbatim Oracle text (the
/// card comes from the card database).
const LEISURE_BICYCLE: &str = "Whenever Leisure Bicycle attacks, target creature that crewed it this turn explores.\nCrew 1\nCycling {2}";

/// Ray of Command {3}{U} Instant — verbatim Oracle text (the card comes from
/// the card database).
const RAY_OF_COMMAND: &str = "Untap target creature an opponent controls and gain control of it until end of turn. That creature gains haste until end of turn. When you lose control of the creature, tap it.";

/// Enter the Unknown {G} Sorcery — verbatim Oracle text. Built from its Oracle
/// text because the card is absent from the integration card fixture.
const ENTER_THE_UNKNOWN: &str = "Target creature you control explores. (Reveal the top card of your library. Put that card into your hand if it's a land. Otherwise, put a +1/+1 counter on the creature, then put the card back or put it into your graveyard.)\nYou may play an additional land this turn.";

/// The Leisure Bicycle board at the open explore prompt.
struct BicycleBoard {
    runner: GameRunner,
    events: Vec<GameEvent>,
    crewer: ObjectId,
    bolt: ObjectId,
    rest_in_peace: ObjectId,
    leyline: ObjectId,
}

/// Three players. P0 crews Leisure Bicycle (`LEISURE_BICYCLE`) with a 2/2 and
/// attacks P1; with the attack trigger on the stack, P1 takes the crewer with
/// Ray of Command (`RAY_OF_COMMAND`). The trigger, controlled by P0, then
/// makes the crewer explore under P1's control: P1 reveals Bolt from the top
/// of P1's library and decides (CR 701.44a). Rest in Peace and Leyline of the
/// Void under P0 both redirect a graveyard move of P1's card. `None` when the
/// card database is unavailable.
fn bicycle_board() -> Option<BicycleBoard> {
    let db = shared_card_db()?;
    // Fixture: the database cards carry the printed Oracle text.
    for (name, text) in [
        ("Leisure Bicycle", LEISURE_BICYCLE),
        ("Ray of Command", RAY_OF_COMMAND),
    ] {
        let face = db
            .get_face_by_name(name)
            .expect("the card is in the database");
        assert_eq!(face.oracle_text.as_deref(), Some(text), "{name}");
    }
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let bike = scenario.add_real_card(P0, "Leisure Bicycle", Zone::Battlefield, db);
    let crewer = scenario.add_creature(P0, "Crewer", 2, 2).id();
    let rest_in_peace = scenario
        .add_enchantment_from_oracle(P0, "Rest in Peace", REST_IN_PEACE)
        .id();
    let leyline = scenario
        .add_enchantment_from_oracle(P0, "Leyline of the Void", LEYLINE_OF_THE_VOID)
        .id();
    scenario.with_library_top(P0, &["Forest", "Forest", "Forest", "Forest", "Forest"]);
    for _ in 0..4 {
        scenario.add_basic_land(P1, ManaColor::Blue);
    }
    let ray = scenario.add_real_card(P1, "Ray of Command", Zone::Hand, db);
    let bolt = scenario
        .add_spell_to_library_top(P1, "Lightning Bolt", true)
        .id();
    let mut runner = scenario.build();
    let mut events = Vec::new();

    act(
        &mut runner,
        GameAction::CrewVehicle {
            vehicle_id: bike,
            creature_ids: vec![],
        },
        &mut events,
    );
    act(
        &mut runner,
        GameAction::CrewVehicle {
            vehicle_id: bike,
            creature_ids: vec![crewer],
        },
        &mut events,
    );
    settle(&mut runner, &mut events, "the crew ability resolves");

    for _ in 0..20 {
        match runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => break,
            WaitingFor::Priority { .. } => act(&mut runner, GameAction::PassPriority, &mut events),
            ref other => panic!("expected to reach attackers, got {other:?}"),
        }
    }
    let declared = runner
        .declare_attackers(&[(bike, AttackTarget::Player(P1))])
        .expect("the crewed Bicycle attacks");
    events.extend(declared.events);
    for _ in 0..20 {
        let state = runner.state();
        let trigger_on_stack = state.stack.iter().any(|entry| {
            matches!(entry.kind, StackEntryKind::TriggeredAbility { source_id, .. } if source_id == bike)
        });
        match state.waiting_for {
            WaitingFor::Priority { player } if player == P1 && trigger_on_stack => break,
            WaitingFor::TriggerTargetSelection { .. } => {
                let chosen = runner
                    .choose_first_legal_target()
                    .expect("the crewer is the legal target");
                events.extend(chosen.events);
            }
            WaitingFor::Priority { .. } => act(&mut runner, GameAction::PassPriority, &mut events),
            ref other => panic!("expected P1's priority over the trigger, got {other:?}"),
        }
    }

    let committed = runner.cast(ray).target_object(crewer).commit();
    events.extend(committed.events().iter().cloned());
    for _ in 0..20 {
        match runner.state().waiting_for {
            WaitingFor::DigChoice { .. } => break,
            WaitingFor::Priority { .. } => act(&mut runner, GameAction::PassPriority, &mut events),
            WaitingFor::ReplacementChoice { .. } => act(
                &mut runner,
                GameAction::ChooseReplacement { index: 0 },
                &mut events,
            ),
            ref other => panic!("expected the explore DigChoice, got {other:?}"),
        }
    }

    // Reach: P1 controls the crewer, P1 decides about the top of P1's library,
    // and the resolving trigger is P0's: the two authorities differ.
    let state = runner.state();
    assert_eq!(state.objects[&crewer].controller, P1);
    match &state.waiting_for {
        WaitingFor::DigChoice {
            player,
            library_owner,
            cards,
            explore_completion,
            ..
        } => {
            assert_eq!(*player, P1);
            assert_eq!(*library_owner, P1);
            assert_eq!(cards, &vec![bolt]);
            assert!(explore_completion.is_some());
        }
        other => panic!("expected the explore DigChoice, got {other:?}"),
    }
    let resolving = state
        .resolving_stack_entry
        .as_ref()
        .expect("the attack trigger is resolving");
    assert!(
        matches!(resolving.kind, StackEntryKind::TriggeredAbility { source_id, .. } if source_id == bike),
        "got {resolving:?}"
    );
    assert_eq!(resolving.controller, P0);

    Some(BicycleBoard {
        runner,
        events,
        crewer,
        bolt,
        rest_in_peace,
        leyline,
    })
}

/// From the Bicycle board's open prompt, P1 sends Bolt toward the graveyard,
/// which parks on P1's CR 616.1 order between both redirects.
fn bicycle_paused_disposition(board: &mut BicycleBoard) {
    act(
        &mut board.runner,
        GameAction::SelectCards { cards: vec![] },
        &mut board.events,
    );
    match &board.runner.state().waiting_for {
        WaitingFor::ReplacementChoice {
            player, candidates, ..
        } => {
            assert_eq!(*player, P1, "CR 616.1: the library card's owner orders");
            for source in [board.rest_in_peace, board.leyline] {
                assert!(
                    candidates
                        .iter()
                        .any(|candidate| candidate.source_id == source),
                    "both redirects are offered, got {candidates:?}"
                );
            }
        }
        other => panic!("expected the redirect ReplacementChoice, got {other:?}"),
    }
}

/// CR 608.2m + CR 800.4a + CR 701.44b: P1, who decides the explore and owns
/// the revealed card but does not control the attack trigger, concedes while
/// the graveyard disposition waits on the redirect order. The trigger keeps
/// resolving, the card left the game with P1 (CR 800.4a), and the departure's
/// settlement of the parked move completes the explore: exactly one pair.
#[test]
fn explore_paused_disposition_survives_the_choosers_departure() {
    let Some(mut board) = bicycle_board() else {
        eprintln!("skipping: card database unavailable");
        return;
    };
    bicycle_paused_disposition(&mut board);
    let BicycleBoard {
        mut runner,
        mut events,
        crewer,
        ..
    } = board;

    let (conceded, conceded_end) = concede(&mut runner, &mut events, P1);
    assert!(runner.state().players[1].is_eliminated, "P1 left the game");
    // DISCRIMINATING: the departure's settlement completes the explore.
    assert_pair_in_concession(&events[conceded..conceded_end], crewer);

    drive_to_settlement(&mut runner, &mut events);
    assert_one_pair(&events);
}

/// CR 608.2m + CR 800.4a + CR 701.44b: P0, who controls the attack trigger but
/// neither decides the explore nor owns the revealed card, concedes while the
/// graveyard disposition waits on the redirect order. P0's redirects leave the
/// game with P0, the move is consulted again and settles, and the explore
/// completes: exactly one pair.
#[test]
fn explore_paused_disposition_survives_its_abilitys_controller_leaving() {
    let Some(mut board) = bicycle_board() else {
        eprintln!("skipping: card database unavailable");
        return;
    };
    bicycle_paused_disposition(&mut board);
    let BicycleBoard {
        mut runner,
        mut events,
        crewer,
        ..
    } = board;

    let (conceded, conceded_end) = concede(&mut runner, &mut events, P0);
    assert!(runner.state().players[0].is_eliminated, "P0 left the game");
    // DISCRIMINATING: the started resolution completes the explore.
    assert_pair_in_concession(&events[conceded..conceded_end], crewer);

    drive_to_settlement(&mut runner, &mut events);
    assert_one_pair(&events);
}

/// CR 608.2m + CR 800.4a + CR 701.44b: P1, the chooser and the revealed card's
/// owner, concedes at the open prompt. Ray of Command's control effect ends
/// (CR 800.4a), the revealed card left the game with P1, so the disposition is
/// impossible (CR 609.3) and the explore still completes: exactly one pair.
#[test]
fn explore_prompt_survives_the_choosers_departure_and_completes() {
    let Some(board) = bicycle_board() else {
        eprintln!("skipping: card database unavailable");
        return;
    };
    let BicycleBoard {
        mut runner,
        mut events,
        crewer,
        ..
    } = board;

    let (conceded, conceded_end) = concede(&mut runner, &mut events, P1);
    assert!(runner.state().players[1].is_eliminated, "P1 left the game");
    let state = runner.state();
    assert_eq!(state.objects[&crewer].zone, Zone::Battlefield);
    assert_eq!(
        state.objects[&crewer].controller, P0,
        "CR 800.4a: the control effect ended"
    );
    // DISCRIMINATING: the departure's answer completes the explore.
    assert_pair_in_concession(&events[conceded..conceded_end], crewer);

    drive_to_settlement(&mut runner, &mut events);
    assert_one_pair(&events);
}

/// CR 608.2m + CR 701.44b: P0, the attack trigger's controller, concedes at
/// P1's open prompt. The explorer, owned by P0, leaves the game, but the
/// revealed card is still in P1's library, so the prompt stays with P1, whose
/// answer completes the explore: exactly one pair, none at the concession.
#[test]
fn explore_prompt_survives_its_abilitys_controller_leaving() {
    let Some(board) = bicycle_board() else {
        eprintln!("skipping: card database unavailable");
        return;
    };
    let BicycleBoard {
        mut runner,
        mut events,
        crewer,
        bolt,
        ..
    } = board;

    let (conceded, conceded_end) = concede(&mut runner, &mut events, P0);
    assert!(runner.state().players[0].is_eliminated, "P0 left the game");
    assert_eq!(
        zone(&runner, crewer),
        Zone::Exile,
        "CR 800.4a: the explorer left the game with its owner"
    );
    match &runner.state().waiting_for {
        WaitingFor::DigChoice {
            player,
            cards,
            explore_completion,
            ..
        } => {
            assert_eq!(*player, P1);
            assert_eq!(cards, &vec![bolt]);
            assert!(explore_completion.is_some(), "the carrier survives");
        }
        other => panic!("expected P1's explore DigChoice to survive, got {other:?}"),
    }
    assert_zero_pair(
        &events[conceded..conceded_end],
        "the surviving prompt has not been answered",
    );

    let answered = events.len();
    act(
        &mut runner,
        GameAction::SelectCards { cards: vec![] },
        &mut events,
    );
    // DISCRIMINATING: P1's answer completes the explore.
    assert_pair_in_concession(&events[answered..], crewer);

    drive_to_settlement(&mut runner, &mut events);
    assert_one_pair(&events);
}

/// The Enter the Unknown board at the open explore prompt: three players, P0
/// casts Enter the Unknown (`ENTER_THE_UNKNOWN`, zero cost) on a 2/2 with Bolt
/// on top of P0's library; Rest in Peace and Leyline of the Void under P1.
/// Returns `(runner, events, explorer, spell, bolt, rest_in_peace, leyline)`.
fn enter_the_unknown_board() -> (
    GameRunner,
    Vec<GameEvent>,
    ObjectId,
    ObjectId,
    ObjectId,
    ObjectId,
    ObjectId,
) {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let explorer = scenario.add_creature(P0, "Explorer", 2, 2).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Enter the Unknown", false, ENTER_THE_UNKNOWN)
        .with_mana_cost(ManaCost::zero())
        .id();
    let bolt = scenario
        .add_spell_to_library_top(P0, "Lightning Bolt", true)
        .id();
    let rest_in_peace = scenario
        .add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE)
        .id();
    let leyline = scenario
        .add_enchantment_from_oracle(P1, "Leyline of the Void", LEYLINE_OF_THE_VOID)
        .id();
    let mut runner = scenario.build();
    let mut events = Vec::new();

    let committed = runner.cast(spell).target_object(explorer).commit();
    events.extend(committed.events().iter().cloned());
    expect_dig_choice(&mut runner, &mut events, bolt);
    // Reach: the resolving object is P0's spell, and the explorer has its
    // counter.
    let state = runner.state();
    assert!(open_carrier(&runner).is_some());
    let resolving = state
        .resolving_stack_entry
        .as_ref()
        .expect("Enter the Unknown is resolving");
    assert!(
        matches!(resolving.kind, StackEntryKind::Spell { .. }),
        "got {resolving:?}"
    );
    assert_eq!(resolving.controller, P0);
    assert_eq!(counters(&runner, explorer), 1);
    (
        runner,
        events,
        explorer,
        spell,
        bolt,
        rest_in_peace,
        leyline,
    )
}

/// CR 608.2m + CR 800.4a + CR 701.44b: Enter the Unknown's caster, who decides
/// the explore, concedes at the open prompt. The spell has started to resolve,
/// so its instructions go on after the spell leaves the game with its owner. The
/// revealed card left the game too (CR 800.4a), so the disposition is
/// impossible (CR 609.3) and the explore still completes: exactly one pair.
#[test]
fn explore_spell_prompt_survives_its_casters_concession() {
    let (mut runner, mut events, explorer, spell, _bolt, _rip, _leyline) =
        enter_the_unknown_board();

    let (conceded, conceded_end) = concede(&mut runner, &mut events, P0);
    assert!(runner.state().players[0].is_eliminated, "P0 left the game");
    assert_eq!(zone(&runner, spell), Zone::Exile);
    // DISCRIMINATING: the departure's answer completes the explore.
    assert_pair_in_concession(&events[conceded..conceded_end], explorer);

    drive_to_settlement(&mut runner, &mut events);
    assert_one_pair(&events);
}

/// CR 608.2m + CR 800.4a + CR 701.44b: Enter the Unknown's caster concedes
/// while the graveyard disposition waits on the CR 616.1 redirect order. The
/// spell's resolution keeps going, and the departure's settlement of the
/// parked move completes the explore: exactly one pair.
#[test]
fn explore_spell_paused_disposition_survives_its_casters_concession() {
    let (mut runner, mut events, explorer, spell, _bolt, rest_in_peace, leyline) =
        enter_the_unknown_board();
    act(
        &mut runner,
        GameAction::SelectCards { cards: vec![] },
        &mut events,
    );
    expect_redirect_order(&mut runner, &mut events, [rest_in_peace, leyline]);

    let (conceded, conceded_end) = concede(&mut runner, &mut events, P0);
    assert!(runner.state().players[0].is_eliminated, "P0 left the game");
    assert_eq!(zone(&runner, spell), Zone::Exile);
    // DISCRIMINATING: the departure's settlement completes the explore.
    assert_pair_in_concession(&events[conceded..conceded_end], explorer);

    drive_to_settlement(&mut runner, &mut events);
    assert_one_pair(&events);
}
