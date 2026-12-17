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
//! it was impossible. Each explore completion carries the branch its revealed
//! card took (bound at reveal), and Nicanzil's two triggers each fire only on
//! their own branch. CR 603.2g: a replaced explore triggers nothing; the
//! replacement's own explores do. CR 701.44c: an explorer that ceased to
//! exist before its explore completed still explores for observers through
//! its last known information.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::filter_events_for_viewer;
use engine::types::ability::EffectKind;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::{EventObjectSnapshot, GameEvent};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::triggers::ExploredCard;
use engine::types::zones::Zone;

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
        .counters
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
#[test]
fn nicanzil_nonland_reveal_puts_a_counter_on_nicanzil() {
    // (keep the revealed card on top?, its zone afterwards)
    for (keep_on_top, expected_zone) in [(true, Zone::Library), (false, Zone::Graveyard)] {
        let Board {
            mut scenario,
            nicanzil,
            branchwalker,
        } = board();
        let island = scenario.add_land_to_hand(P0, "Island").id();
        let bolt = scenario
            .add_spell_to_library_top(P0, "Lightning Bolt", true)
            .id();
        let mut runner = scenario.build();
        let mut events = Vec::new();

        cast(&mut runner, branchwalker, &mut events);
        expect_dig_choice(&mut runner, &mut events, bolt);
        let cards = if keep_on_top { vec![bolt] } else { vec![] };
        act(&mut runner, GameAction::SelectCards { cards }, &mut events);
        // Negative: no optional (land-trigger) prompt is ever offered.
        settle(&mut runner, &mut events, "the nonland branch has no prompt");

        // Reach: the explore took the nonland branch.
        assert_eq!(
            counters(&runner, branchwalker),
            1,
            "keep_on_top={keep_on_top}"
        );
        assert_eq!(
            zone(&runner, bolt),
            expected_zone,
            "keep_on_top={keep_on_top}"
        );
        // DISCRIMINATING: the nonland trigger put its counter on Nicanzil.
        assert_eq!(
            counters(&runner, nicanzil),
            1,
            "the nonland trigger fires once whatever happens to the card, keep_on_top={keep_on_top}"
        );
        assert_eq!(
            zone(&runner, island),
            Zone::Hand,
            "the land trigger stays silent"
        );
        // CR 701.44b: exactly one completion, published under the new shape
        // with its paired `EffectResolved { Explore }` and nothing else.
        let pairs = explore_pairs(&events);
        assert_eq!(pairs.len(), 1, "keep_on_top={keep_on_top}");
        assert_eq!(pairs[0].0.identity.object_id, branchwalker);
        assert_eq!(pairs[0].1, Some(ExploredCard::Nonland));
        assert_eq!(unpaired_explore_resolutions(&events), 0);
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
/// explore of it fires the nonland trigger.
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
    // Reach: both performed explores pause on their DigChoice.
    for _ in 0..2 {
        expect_dig_choice(&mut runner, &mut events, bolt);
        act(
            &mut runner,
            GameAction::SelectCards { cards: vec![bolt] },
            &mut events,
        );
    }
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
    // DISCRIMINATING: the replaced explore triggers nothing.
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
