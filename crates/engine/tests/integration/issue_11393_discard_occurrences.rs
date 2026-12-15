//! Discard occurrences during spell resolution, driven through casts and reducer actions.

use crate::support::shared_card_db;
use engine::game::game_object::ObjectIncarnationRefExt;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::PendingTriggerContext;
use engine::types::ability::{Effect, ObjectSelectionCardinality, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastOfferKind, DiscardBatchCursor, DiscardCause, DiscardOccurrenceOwner, GameRng, GameState,
    PendingDiscardBatchCompletion, PersistedGameState, PersistedRestoreFinalization, RandomDraw,
    ReplacementChoiceKind, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::proposed_event::ProposedEvent;
use engine::types::zones::Zone;
use rand::Rng;

const SEED: u64 = 42;
const DRASTIC_REVELATION: &str =
    "Discard your hand. Draw seven cards, then discard three cards at random.";
// MTGJSON 5.3.0+20261123. Rielle is absent from the curated integration database.
const RIELLE: &str = "Rielle gets +1/+0 for each instant and sorcery card in your graveyard.\nWhenever you discard one or more cards for the first time each turn, draw that many cards.";

type Discard = (PlayerId, ObjectId, Option<ObjectId>);
type ObserverContext = (ObjectId, PlayerId, Vec<Discard>);

fn main_phase(mana: &[ManaType]) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(2, SEED);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        mana.iter()
            .map(|&color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect(),
    );
    scenario
}

fn act(runner: &mut GameRunner, action: GameAction) -> Vec<GameEvent> {
    let result = runner
        .act(action.clone())
        .unwrap_or_else(|error| panic!("expected {action:?} to succeed, got {error:?}"));
    assert_eq!(result.waiting_for, runner.state().waiting_for);
    assert!(
        result.disposition.is_applied(),
        "expected {action:?} to be applied, got {:?}",
        result.disposition
    );
    result.events
}

fn pass_to_resolve(runner: &mut GameRunner) -> Vec<GameEvent> {
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    let mut events = act(runner, GameAction::PassPriority);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    events.extend(act(runner, GameAction::PassPriority));
    events
}

fn discards(events: &[GameEvent]) -> Vec<Discard> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::Discarded {
                player_id,
                object_id,
                source_id,
                ..
            } => Some((*player_id, *object_id, *source_id)),
            _ => None,
        })
        .collect()
}

fn drawn_by(events: &[GameEvent], player: PlayerId) -> Vec<ObjectId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CardDrawn {
                player_id,
                object_id,
                ..
            } if *player_id == player => Some(*object_id),
            _ => None,
        })
        .collect()
}

fn tinybones_hits(events: &[GameEvent], tinybones: ObjectId) -> Vec<(TargetRef, u32, bool)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                is_combat,
                ..
            } if *source_id == tinybones => Some((target.clone(), *amount, *is_combat)),
            _ => None,
        })
        .collect()
}

fn discard_context(context: &PendingTriggerContext) -> ObserverContext {
    let events = if context.trigger_events.is_empty() {
        context.pending.trigger_event.as_slice()
    } else {
        &context.trigger_events
    };
    (
        context.pending.source_id,
        context.pending.controller,
        discards(events),
    )
}

fn deferred_discards(state: &GameState) -> Vec<ObserverContext> {
    let mut contexts: Vec<_> = state
        .deferred_triggers
        .iter()
        .map(discard_context)
        .collect();
    contexts.sort_unstable();
    contexts
}

fn placed_discards(state: &GameState) -> Vec<ObserverContext> {
    let mut entry_ids = Vec::new();
    let contexts = state
        .stack
        .iter()
        .map(|entry| {
            let StackEntryKind::TriggeredAbility { trigger_event, .. } = &entry.kind else {
                panic!("expected only placed discard observers, got {entry:?}");
            };
            entry_ids.push(entry.id);
            let events = state
                .stack_trigger_event_batches
                .get(&entry.id)
                .map_or(trigger_event.as_slice(), Vec::as_slice);
            (entry.source_id, entry.controller, discards(events))
        })
        .collect();
    entry_ids.sort_unstable();
    assert!(entry_ids.windows(2).all(|ids| ids[0] != ids[1]));
    contexts
}

fn stack_discards(state: &GameState) -> Vec<ObserverContext> {
    let mut contexts = placed_discards(state);
    contexts.sort_unstable();
    contexts
}

fn order_observer_if_offered(
    runner: &mut GameRunner,
    player: PlayerId,
    source: ObjectId,
) -> Vec<GameEvent> {
    if let WaitingFor::OrderTriggers {
        player: chooser,
        triggers,
    } = &runner.state().waiting_for
    {
        assert_eq!(*chooser, player, "unexpected trigger ordering seat");
        assert_eq!(
            triggers
                .iter()
                .map(|trigger| trigger.source_id)
                .collect::<Vec<_>>(),
            [source; 2],
            "this order must concern the two occurrences of the same printed observer"
        );
        return act(runner, GameAction::OrderTriggers { order: vec![0, 1] });
    }
    Vec::new()
}

fn resolve_observers(
    runner: &mut GameRunner,
    grimoire: Option<(ObjectId, PlayerId)>,
) -> Vec<GameEvent> {
    let ordered: Vec<_> = runner
        .state()
        .stack
        .iter()
        .rev()
        .map(|entry| (entry.id, entry.source_id))
        .collect();
    let mut events = Vec::new();
    for (entry, source_id) in ordered {
        assert_eq!(
            runner.state().stack.last().map(|entry| entry.id),
            Some(entry)
        );
        events.extend(pass_to_resolve(runner));
        if let Some((grimoire, controller)) = grimoire.filter(|(id, _)| *id == source_id) {
            let WaitingFor::OptionalEffectChoice {
                player,
                source_id: offered,
                ..
            } = runner.state().waiting_for
            else {
                panic!(
                    "expected Geth's Grimoire's draw offer, got {:?}",
                    runner.state().waiting_for
                );
            };
            assert_eq!((offered, player), (grimoire, controller));
            events.extend(act(
                runner,
                GameAction::DecideOptionalEffect { accept: false },
            ));
        }
    }
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().deferred_triggers.is_empty());
    assert!(runner.state().pending_trigger_order.is_none());
    events
}

/// CR 608.2c and CR 603.2c: the old hand and three newly drawn cards
/// are discarded in two written instructions.
#[test]
fn drastic_revelation_two_discard_instructions_fire_tinybones_twice() {
    let mut game =
        resolve_drastic_revelation(&[("Island", Zone::Graveyard), ("Mountain", Zone::Graveyard)]);
    game.events.extend(order_observer_if_offered(
        &mut game.runner,
        P0,
        game.tinybones,
    ));
    let resolved = game
        .events
        .iter()
        .position(|event| matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == game.spell))
        .expect("Drastic Revelation must finish resolving");
    // CR 603.3: each Tinybones trigger waits for the next priority boundary.
    for entry in &game.runner.state().stack {
        let pushes: Vec<_> = game
            .events
            .iter()
            .enumerate()
            .filter(|(_, event)| matches!(event, GameEvent::StackPushed { object_id } if *object_id == entry.id))
            .map(|(position, _)| position)
            .collect();
        assert!(
            matches!(pushes.as_slice(), [position] if *position > resolved),
            "Tinybones entry {:?} must be pushed once after Drastic Revelation resolves, got {pushes:?} with resolution at {resolved}",
            entry.id,
        );
    }
    let placed = stack_discards(game.runner.state());
    let effects = resolve_observers(&mut game.runner, None);

    assert_eq!(
        tinybones_hits(&effects, game.tinybones),
        vec![(TargetRef::Player(P1), 1, false); 2],
        "each written discard instruction must deal one Tinybones hit after its own placement"
    );
    assert_eq!(game.runner.state().players[1].life, 18);
    let mut expected = [
        (game.tinybones, P0, game.first),
        (game.tinybones, P0, game.second),
    ];
    expected.sort_unstable();
    assert_eq!(placed, expected);
}

#[test]
fn drastic_revelation_empty_old_hand_only_fires_tinybones_for_the_random_discard() {
    let mut game = resolve_drastic_revelation(&[]);
    assert!(game.first.is_empty());
    assert_eq!(
        stack_discards(game.runner.state()),
        [(game.tinybones, P0, game.second)]
    );
    let effects = resolve_observers(&mut game.runner, None);
    assert_eq!(
        tinybones_hits(&effects, game.tinybones),
        [(TargetRef::Player(P1), 1, false)]
    );
}

struct DrasticResolution {
    runner: GameRunner,
    spell: ObjectId,
    tinybones: ObjectId,
    events: Vec<GameEvent>,
    first: Vec<Discard>,
    second: Vec<Discard>,
}

fn resolve_drastic_revelation(old_cards: &[(&str, Zone)]) -> DrasticResolution {
    let db = shared_card_db().expect("integration card database containing Tinybones");
    let mut scenario = main_phase(&[
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Colorless,
        ManaType::Colorless,
    ]);
    let tinybones = scenario.add_real_card(P0, "Tinybones, Pocket Nuisance", Zone::Battlefield, db);
    let old_hand: Vec<_> = old_cards
        .iter()
        .map(|(name, _)| scenario.add_real_card(P0, name, Zone::Hand, db))
        .collect();
    scenario.with_library_top(
        P0,
        &[
            "Draw 1", "Draw 2", "Draw 3", "Draw 4", "Draw 5", "Draw 6", "Draw 7",
        ],
    );
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Drastic Revelation", false, DRASTIC_REVELATION)
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![
                ManaCostShard::Blue,
                ManaCostShard::Black,
                ManaCostShard::Red,
            ],
        })
        .id();
    let mut runner = scenario.build();
    let library: Vec<_> = runner.state().players[0].library.iter().copied().collect();
    assert_eq!(library.len(), 7);
    runner.cast(spell).commit();
    assert_eq!(
        runner.state().players[0]
            .hand
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        old_hand
    );
    let events = pass_to_resolve(&mut runner);

    let first: Vec<_> = old_hand.iter().map(|&id| (P0, id, Some(spell))).collect();
    let first_draw = events
        .iter()
        .position(|event| matches!(event, GameEvent::CardDrawn { player_id: P0, .. }))
        .expect("the first actual Drastic draw");
    let last_draw = events
        .iter()
        .rposition(|event| matches!(event, GameEvent::CardDrawn { player_id: P0, .. }))
        .expect("the last actual Drastic draw");
    assert_eq!(drawn_by(&events, P0), library);
    assert_eq!(discards(&events[..first_draw]), first);
    assert!(discards(&events[first_draw..=last_draw]).is_empty());
    let second = discards(&events[last_draw + 1..]);
    assert_eq!(
        second.len(),
        3,
        "exactly three random discards after all seven draws"
    );

    for (index, &(player, id, source)) in second.iter().enumerate() {
        assert_eq!((player, source), (P0, Some(spell)));
        assert!(library.contains(&id));
        assert!(!second[..index].contains(&(player, id, source)));
        assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
    }
    for (&id, &(_, destination)) in old_hand.iter().zip(old_cards) {
        assert_eq!(runner.state().objects[&id].zone, destination);
        if destination == Zone::Exile {
            let before_draw = &events[..first_draw];
            let prefix: Vec<_> = before_draw
                .iter()
                .filter(|event| matches!(
                    event,
                    GameEvent::ZoneChanged { object_id, .. } | GameEvent::Discarded { object_id, .. }
                        if *object_id == id
                ))
                .collect();
            assert!(matches!(
                prefix.as_slice(),
                [
                    GameEvent::ZoneChanged { from: Some(Zone::Hand), to: Zone::Exile, .. },
                    GameEvent::Discarded { player_id: P0, source_id: Some(source), .. },
                ] if *source == spell
            ), "expected exactly the real Hand-to-Exile move followed by its raw discard: {prefix:?}");
        }
    }

    let mut remaining: Vec<_> = library
        .into_iter()
        .filter(|id| !second.contains(&(P0, *id, Some(spell))))
        .collect();
    let mut hand: Vec<_> = runner.state().players[0].hand.iter().copied().collect();
    remaining.sort_unstable();
    hand.sort_unstable();
    assert_eq!(remaining.len(), 4);
    assert_eq!(hand, remaining);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert!(runner.state().resolving_stack_entry.is_none());
    assert!(runner.state().pending_discard_batch.is_none());

    DrasticResolution {
        runner,
        spell,
        tinybones,
        events,
        first,
        second,
    }
}

/// CR 702.35a: Rootwalla's mandatory redirect still reports a discard and
/// offers the separate Madness cast after Drastic has finished resolving.
#[test]
fn drastic_revelation_madness_redirect_keeps_its_own_tinybones_occurrence() {
    let mut game = resolve_drastic_revelation(&[("Basking Rootwalla", Zone::Exile)]);
    let rootwalla = game.first[0].1;
    let [old, random, madness] = {
        let state = game.runner.state();
        let WaitingFor::OrderTriggers {
            player: P0,
            triggers,
        } = &state.waiting_for
        else {
            panic!(
                "expected P0 to order Tinybones and Madness, got {:?}",
                state.waiting_for
            );
        };
        let order = state
            .pending_trigger_order
            .as_ref()
            .expect("live order group");
        let [group] = order.groups.as_slice() else {
            panic!("expected exactly one controller's order group: {order:?}");
        };
        assert_eq!(group.controller, P0);
        assert!(!group.ordered);
        let contexts: Vec<_> = group.triggers.iter().map(discard_context).collect();
        assert_eq!(
            triggers
                .iter()
                .map(|summary| summary.source_id)
                .collect::<Vec<_>>(),
            contexts.iter().map(|context| context.0).collect::<Vec<_>>()
        );
        let old = contexts
            .iter()
            .position(|context| context.0 == game.tinybones && context.2.contains(&game.first[0]))
            .expect("Tinybones witnessed the redirected old card");
        assert_eq!(
            contexts[old],
            (game.tinybones, P0, game.first.clone()),
            "the Tinybones context containing Rootwalla must be a singleton before group counts are checked"
        );
        assert_eq!(contexts.len(), 3);
        let random = contexts
            .iter()
            .position(|context| *context == (game.tinybones, P0, game.second.clone()))
            .expect("Tinybones also witnessed the exact random group");
        let madness = contexts
            .iter()
            .position(|context| *context == (rootwalla, P0, game.first.clone()))
            .expect("Rootwalla witnessed its own redirected discard");
        assert!(matches!(
            &group.triggers[madness].pending.ability.effect,
            Effect::MadnessCast { .. }
        ));
        [old, random, madness]
    };
    act(
        &mut game.runner,
        GameAction::OrderTriggers {
            order: vec![old, random, madness],
        },
    );
    assert_eq!(
        placed_discards(game.runner.state()),
        [
            (game.tinybones, P0, game.first.clone()),
            (game.tinybones, P0, game.second),
            (rootwalla, P0, game.first),
        ]
    );
    pass_to_resolve(&mut game.runner);
    assert_eq!(
        game.runner.state().waiting_for,
        WaitingFor::CastOffer {
            player: P0,
            kind: CastOfferKind::Madness {
                object_id: rootwalla,
                cost: ManaCost::Cost {
                    shards: vec![],
                    generic: 0
                },
            },
        }
    );
    assert_eq!(game.runner.state().objects[&rootwalla].zone, Zone::Exile);
    let declined = act(
        &mut game.runner,
        GameAction::DecideOptionalEffect { accept: false },
    );
    let moves: Vec<_> = declined
        .iter()
        .filter_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                from,
                to,
                ..
            } if *object_id == rootwalla => Some((*from, *to)),
            _ => None,
        })
        .collect();
    assert_eq!(moves, [(Some(Zone::Exile), Zone::Graveyard)]);
    assert!(discards(&declined).is_empty());
    assert_eq!(
        game.runner.state().objects[&rootwalla].zone,
        Zone::Graveyard
    );
    let effects = resolve_observers(&mut game.runner, None);
    assert_eq!(
        tinybones_hits(&effects, game.tinybones),
        vec![(TargetRef::Player(P1), 1, false); 2]
    );
}

struct OpponentDiscards {
    runner: GameRunner,
    spell: ObjectId,
    tinybones: ObjectId,
    rielle: ObjectId,
    dryad: ObjectId,
    leyline: ObjectId,
    land: ObjectId,
    instant: ObjectId,
    next_draw: ObjectId,
}

fn add_rielle(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P1, "Rielle, the Everwise", 0, 3, RIELLE)
        .as_legendary()
        .with_subtypes(vec!["Human", "Wizard"])
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Blue, ManaCostShard::Red],
        })
        .id()
}

fn opponent_discards(spell_name: &str, generic_cost: usize) -> OpponentDiscards {
    let db = shared_card_db().expect("integration card database for the printed discard board");
    let mut mana = vec![ManaType::Colorless; generic_cost];
    mana.push(ManaType::Black);
    let mut scenario = main_phase(&mana);
    let dryad = scenario.add_real_card(P0, "Dryad Militant", Zone::Battlefield, db);
    let leyline = scenario.add_real_card(P0, "Leyline of the Void", Zone::Battlefield, db);
    let tinybones = scenario.add_real_card(P0, "Tinybones, Pocket Nuisance", Zone::Battlefield, db);
    let rielle = add_rielle(&mut scenario);
    // Arrange the hand so the first real random outcome picks the land in Stupor.
    // The actual cast uses its untouched RNG, and the emitted discard verifies the pick.
    let mut preview_rng = GameRng::seed_from_u64(SEED);
    let first_index = preview_rng
        .draw(RandomDraw::Outcome)
        .random_range(0usize..2);
    let names = if first_index == 0 {
        ["Island", "Lightning Bolt"]
    } else {
        ["Lightning Bolt", "Island"]
    };
    let hand = names.map(|name| scenario.add_real_card(P1, name, Zone::Hand, db));
    let land = hand[first_index];
    let instant = hand[1 - first_index];
    let next_draw = scenario.add_real_card(P1, "Mountain", Zone::Library, db);
    let spell = scenario.add_real_card(P0, spell_name, Zone::Hand, db);
    let mut runner = scenario.build();
    assert_eq!(
        runner.state().objects[&rielle].trigger_definitions.len(),
        1,
        "Rielle's printed first-discard ability must parse"
    );
    runner.cast(spell).target_player(P1).commit();
    OpponentDiscards {
        runner,
        spell,
        tinybones,
        rielle,
        dryad,
        leyline,
        land,
        instant,
        next_draw,
    }
}

fn replacement_options(
    state: &GameState,
    who: PlayerId,
    kind: ReplacementChoiceKind,
    sources: [ObjectId; 2],
) -> [usize; 2] {
    let WaitingFor::ReplacementChoice {
        player,
        kind: offered,
        candidate_count,
        candidates,
        ..
    } = &state.waiting_for
    else {
        panic!(
            "expected {kind:?} replacement for {who:?}, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!((*player, *offered, *candidate_count), (who, kind, 2));
    assert_eq!(candidates.len(), 2);
    let [first, second] = sources;
    assert_ne!(first, second);
    sources.map(|source| {
        candidates
            .iter()
            .position(|candidate| candidate.source_id == source)
            .unwrap_or_else(|| panic!("expected replacement source {source:?} in {candidates:?}"))
    })
}

fn assert_zone_proposal(state: &GameState, card: ObjectId, from: Zone, source: Option<ObjectId>) {
    let pending = state
        .pending_replacement
        .as_ref()
        .expect("live zone replacement proposal");
    assert!(!pending.is_optional);
    assert!(
        matches!(
            &pending.proposed,
            ProposedEvent::ZoneChange {
                object_id,
                from: origin,
                to: Zone::Graveyard,
                cause,
                ..
            } if (*object_id, *origin, *cause) == (card, from, source)
        ),
        "wrong object or origin in the pending zone proposal: {:?}",
        pending.proposed
    );
}

fn assert_no_placement(state: &GameState) {
    assert!(
        state.stack.is_empty(),
        "trigger placement cannot occur mid-resolution"
    );
    assert!(state.pending_trigger_order.is_none());
}

fn finish_opponent_discards(mut board: OpponentDiscards, before_pause: &[GameEvent]) {
    let OpponentDiscards {
        ref mut runner,
        spell,
        tinybones,
        rielle,
        dryad,
        leyline,
        land,
        instant,
        next_draw,
    } = board;
    let land_report = (P1, land, Some(spell));
    let instant_report = (P1, instant, Some(spell));
    assert_eq!(discards(before_pause), [land_report]);
    assert_eq!(runner.state().objects[&land].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&instant].zone, Zone::Hand);
    assert_eq!(
        runner.state().players[1]
            .hand
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        [instant]
    );
    let [select_leyline, _] = replacement_options(
        runner.state(),
        P1,
        ReplacementChoiceKind::Order,
        [leyline, dryad],
    );
    assert_zone_proposal(runner.state(), instant, Zone::Hand, Some(spell));
    let pending = runner
        .state()
        .pending_discard_batch
        .as_ref()
        .expect("the second instruction owns its parked instant");
    assert_eq!(
        (pending.player, pending.source_id, pending.paused_card),
        (
            P1,
            spell,
            ObjectIncarnationRef::from_object(&runner.state().objects[&instant])
        )
    );
    assert_eq!(pending.completion, PendingDiscardBatchCompletion::Standard);
    assert_eq!(pending.cause, DiscardCause::Effect);
    assert!(discards(&pending.preceding_events).is_empty());
    assert_eq!(
        runner
            .state()
            .resolving_stack_entry
            .as_ref()
            .map(|entry| entry.id),
        Some(spell)
    );
    assert_no_placement(runner.state());
    let deferred = deferred_discards(runner.state());

    let answer = act(
        runner,
        GameAction::ChooseReplacement {
            index: select_leyline,
        },
    );
    assert_eq!(discards(&answer), [instant_report]);
    assert_eq!(runner.state().objects[&instant].zone, Zone::Exile);
    assert_eq!(
        runner.state().objects[&spell].zone,
        Zone::Exile,
        "Dryad Militant applies to the caster's spell"
    );
    assert!(runner.state().pending_replacement.is_none());
    assert!(runner.state().pending_discard_batch.is_none());
    assert!(runner.state().resolving_stack_entry.is_none());
    order_observer_if_offered(runner, P0, tinybones);
    let mut placed = placed_discards(runner.state());
    assert_eq!(
        placed
            .iter()
            .filter(|(_, _, causes)| causes.as_slice() == [land_report])
            .map(|(_, controller, _)| *controller)
            .collect::<Vec<_>>(),
        [P0, P1],
        "the first-discard triggers must be placed bottom to top in APNAP order"
    );
    placed.sort_unstable();
    let effects = resolve_observers(runner, None);

    let mut expected_prefix = vec![
        (tinybones, P0, vec![land_report]),
        (rielle, P1, vec![land_report]),
    ];
    expected_prefix.sort_unstable();
    assert_eq!(
        deferred, expected_prefix,
        "both observers must see the earlier land during this pause"
    );
    let mut expected_placed = expected_prefix;
    expected_placed.push((tinybones, P0, vec![instant_report]));
    expected_placed.sort_unstable();
    assert_eq!(
        placed, expected_placed,
        "Rielle's first-discard cadence must retain the land"
    );
    assert_eq!(drawn_by(&effects, P1), [next_draw]);
    assert_eq!(
        runner.state().players[1]
            .hand
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        [next_draw]
    );
    assert_eq!(
        tinybones_hits(&effects, tinybones),
        vec![(TargetRef::Player(P1), 1, false); 2]
    );
    assert_eq!(runner.state().players[1].life, 18);
}

/// CR 608.2c and CR 616.1: the first written discard has already happened
/// when the second instruction asks which effect replaces the instant's move.
#[test]
fn stupor_queues_the_land_before_the_forced_instant_replacement() {
    let mut board = opponent_discards("Stupor", 2);
    let events = pass_to_resolve(&mut board.runner);
    assert!(
        matches!(
            board.runner.state().pending_discard_batch.as_deref().map(|batch| &batch.cursor),
            Some(DiscardBatchCursor::All { remaining }) if remaining.is_empty()
        ),
        "one card remains after the real random discard, so Stupor's second discard is forced"
    );
    finish_opponent_discards(board, &events);
}

/// CR 603.2c and CR 608.2c: the selected discard occurs before the
/// random discard started by the same answer. "That player discards that
/// card, then discards a card at random" is two written instructions, so
/// each one's discard is its own occurrence: Rielle's first-discard trigger
/// sees only the land and draws one card, and Tinybones fires once per
/// instruction.
#[test]
fn tourachs_canticle_preserves_rielles_first_discard_when_both_finish_in_the_reveal_answer() {
    let db = shared_card_db().expect("integration card database for Tourach's Canticle");
    let mut scenario = main_phase(&[
        ManaType::Black,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
    ]);
    let spell = scenario.add_real_card(P0, "Tourach's Canticle", Zone::Hand, db);
    let tinybones = scenario.add_real_card(P0, "Tinybones, Pocket Nuisance", Zone::Battlefield, db);
    let rielle = add_rielle(&mut scenario);
    let land = scenario.add_real_card(P1, "Island", Zone::Hand, db);
    let instant = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    // Two library cards, so drawing two instead of one stays observable.
    for name in ["Mountain", "Forest"] {
        scenario.add_real_card(P1, name, Zone::Library, db);
    }
    let mut runner = scenario.build();
    runner.cast(spell).target_player(P1).commit();
    let reveal = pass_to_resolve(&mut runner);
    assert!(discards(&reveal).is_empty());
    let WaitingFor::RevealChoice {
        player: P0,
        cards,
        optional: false,
        cardinality,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected P0 to select one revealed card: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*cardinality, ObjectSelectionCardinality::single());
    let mut offered = cards.clone();
    offered.sort_unstable();
    let mut expected = [land, instant];
    expected.sort_unstable();
    assert_eq!(offered, expected);
    let revealed: Vec<_> = reveal
        .iter()
        .filter_map(|event| match event {
            GameEvent::CardsRevealed {
                player, card_ids, ..
            } => Some((*player, card_ids)),
            _ => None,
        })
        .collect();
    assert_eq!(revealed, [(P1, cards)]);
    assert_no_placement(runner.state());

    let answer = act(&mut runner, GameAction::SelectCards { cards: vec![land] });
    let land_report = (P1, land, Some(spell));
    let instant_report = (P1, instant, Some(spell));
    assert_eq!(discards(&answer), [land_report, instant_report]);
    for id in [land, instant, spell] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
    }
    assert!(runner.state().resolving_stack_entry.is_none());
    assert!(runner.state().pending_replacement.is_none());
    assert!(runner.state().pending_discard_batch.is_none());
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    order_observer_if_offered(&mut runner, P0, tinybones);
    let placed = stack_discards(runner.state());
    let mut expected = vec![
        (rielle, P1, vec![land_report]),
        (tinybones, P0, vec![land_report]),
        (tinybones, P0, vec![instant_report]),
    ];
    expected.sort_unstable();
    assert_eq!(
        placed, expected,
        "each written discard instruction is its own occurrence; the earlier \
         revealed land alone owns Rielle's first-discard allowance"
    );

    let effects = resolve_observers(&mut runner, None);
    // Rielle: "draw that many cards" — that many is the one card the first
    // instruction discarded.
    assert_eq!(
        drawn_by(&effects, P1).len(),
        1,
        "Rielle must draw exactly one card for the first instruction's discard"
    );
    assert_eq!(runner.state().players[1].hand.len(), 1);
    assert_eq!(
        tinybones_hits(&effects, tinybones),
        vec![(TargetRef::Player(P1), 1, false); 2],
        "Tinybones fires once per written discard instruction"
    );
    assert_eq!(runner.state().players[1].life, 18);
}

/// Cast Tourach's Canticle at P1, who controls Rielle and holds `hand`; P0 answers
/// the reveal by choosing `chosen`. Returns the runner after that answer.
fn canticle_reveal_answered(
    mut scenario: GameScenario,
    hand: &[&str],
    chosen_name: &str,
) -> (GameRunner, ObjectId, ObjectId, ObjectId, Vec<ObjectId>) {
    let db = shared_card_db().expect("integration card database for Tourach's Canticle");
    let spell = scenario.add_real_card(P0, "Tourach's Canticle", Zone::Hand, db);
    let rielle = add_rielle(&mut scenario);
    let cards: Vec<_> = hand
        .iter()
        .map(|name| scenario.add_real_card(P1, name, Zone::Hand, db))
        .collect();
    for name in ["Mountain", "Forest"] {
        scenario.add_real_card(P1, name, Zone::Library, db);
    }
    let mut runner = scenario.build();
    runner.cast(spell).target_player(P1).commit();
    pass_to_resolve(&mut runner);
    let chosen = cards[hand.iter().position(|name| *name == chosen_name).unwrap()];
    act(
        &mut runner,
        GameAction::SelectCards {
            cards: vec![chosen],
        },
    );
    (runner, spell, rielle, chosen, cards)
}

/// CR 608.2c + CR 603.2c: the selected card's discard is its own occurrence even
/// when its replacement prompt pauses the instruction — the random discard that
/// follows on the resume never joins Rielle's firing, so she draws one.
#[test]
fn tourachs_canticle_replacement_prompt_keeps_the_selected_discard_its_own_rielle_occurrence() {
    let db = shared_card_db().expect("integration card database containing Dryad Militant");
    let mut scenario = main_phase(&[
        ManaType::Black,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
    ]);
    let dryad = scenario.add_real_card(P0, "Dryad Militant", Zone::Battlefield, db);
    let leyline = scenario.add_real_card(P0, "Leyline of the Void", Zone::Battlefield, db);
    let (mut runner, spell, rielle, bolt, cards) =
        canticle_reveal_answered(scenario, &["Island", "Lightning Bolt"], "Lightning Bolt");
    let island = cards[0];
    let [select_leyline, _] = replacement_options(
        runner.state(),
        P1,
        ReplacementChoiceKind::Order,
        [leyline, dryad],
    );
    act(
        &mut runner,
        GameAction::ChooseReplacement {
            index: select_leyline,
        },
    );
    for id in [bolt, island] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Exile);
    }
    order_observer_if_offered(&mut runner, P0, rielle);
    let rielle_firings: Vec<_> = stack_discards(runner.state())
        .into_iter()
        .filter(|context| context.0 == rielle)
        .collect();
    assert_eq!(
        rielle_firings,
        [(rielle, P1, vec![(P1, bolt, Some(spell))])],
        "only the selected card belongs to Rielle's first-discard firing"
    );
    let effects = resolve_observers(&mut runner, None);
    assert_eq!(drawn_by(&effects, P1).len(), 1);
}

/// CR 702.35a + CR 608.2c: a Madness redirect of the selected card is likewise
/// its own occurrence: it is exiled, then the random discard follows. The
/// Madness trigger still offers its own cast, and Rielle draws exactly one.
#[test]
fn tourachs_canticle_madness_redirect_keeps_the_selected_discard_its_own_rielle_occurrence() {
    let scenario = main_phase(&[
        ManaType::Black,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
    ]);
    let (mut runner, spell, rielle, rootwalla, cards) = canticle_reveal_answered(
        scenario,
        &["Island", "Basking Rootwalla"],
        "Basking Rootwalla",
    );
    let island = cards[0];
    assert_eq!(runner.state().objects[&rootwalla].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&island].zone, Zone::Graveyard);
    assert!(runner.state().players[1].hand.is_empty());
    // The Madness trigger and Rielle share P1's order group.
    let [rielle_index, madness_index] = {
        let state = runner.state();
        let WaitingFor::OrderTriggers {
            player: P1,
            triggers,
        } = &state.waiting_for
        else {
            panic!(
                "expected P1 to order Madness and Rielle, got {:?}",
                state.waiting_for
            );
        };
        let order = state
            .pending_trigger_order
            .as_ref()
            .expect("P1 orders Rootwalla's Madness trigger and Rielle");
        let [group] = order.groups.as_slice() else {
            panic!("expected exactly one controller's order group: {order:?}");
        };
        assert_eq!(group.controller, P1);
        let contexts: Vec<_> = group.triggers.iter().map(discard_context).collect();
        assert_eq!(
            triggers
                .iter()
                .map(|summary| summary.source_id)
                .collect::<Vec<_>>(),
            contexts.iter().map(|context| context.0).collect::<Vec<_>>()
        );
        let rootwalla_report = (P1, rootwalla, Some(spell));
        let rielle_firings: Vec<_> = contexts
            .iter()
            .filter(|context| context.0 == rielle)
            .cloned()
            .collect();
        assert_eq!(
            rielle_firings,
            [(rielle, P1, vec![rootwalla_report])],
            "only the Madness-redirected card belongs to Rielle's firing"
        );
        assert_eq!(contexts.len(), 2);
        let rielle_index = contexts
            .iter()
            .position(|context| context.0 == rielle)
            .expect("Rielle's firing is in the order group");
        let madness_index = contexts
            .iter()
            .position(|context| *context == (rootwalla, P1, vec![rootwalla_report]))
            .expect("Rootwalla witnessed its own redirected discard");
        assert!(matches!(
            &group.triggers[madness_index].pending.ability.effect,
            Effect::MadnessCast { .. }
        ));
        [rielle_index, madness_index]
    };
    // Bottom to top: Rielle resolves first, then the Madness trigger.
    act(
        &mut runner,
        GameAction::OrderTriggers {
            order: vec![madness_index, rielle_index],
        },
    );
    let rielle_resolution = pass_to_resolve(&mut runner);
    // Rielle: "draw that many cards" — one, the selected card alone.
    assert_eq!(
        drawn_by(&rielle_resolution, P1).len(),
        1,
        "Rielle must draw exactly one card for the selected card's discard"
    );
    assert_eq!(runner.state().stack.len(), 1);
    pass_to_resolve(&mut runner);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::CastOffer {
            player: P1,
            kind: CastOfferKind::Madness {
                object_id: rootwalla,
                cost: ManaCost::Cost {
                    shards: vec![],
                    generic: 0
                },
            },
        }
    );
    assert_eq!(runner.state().objects[&rootwalla].zone, Zone::Exile);
    act(
        &mut runner,
        GameAction::DecideOptionalEffect { accept: false },
    );
    assert_eq!(runner.state().objects[&rootwalla].zone, Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().players[1].hand.len(), 1);
}

struct MindRot {
    runner: GameRunner,
    spell: ObjectId,
    grimoire: ObjectId,
    leyline: ObjectId,
    land: ObjectId,
    instant: ObjectId,
}

fn cast_mind_rot(mut scenario: GameScenario) -> MindRot {
    let db = shared_card_db().expect("integration card database for Mind Rot");
    let spell = scenario.add_real_card(P0, "Mind Rot", Zone::Hand, db);
    let grimoire = scenario.add_real_card(P0, "Geth's Grimoire", Zone::Battlefield, db);
    let leyline = scenario.add_real_card(P0, "Leyline of the Void", Zone::Battlefield, db);
    let land = scenario.add_real_card(P1, "Island", Zone::Hand, db);
    let instant = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.cast(spell).target_player(P1).commit();
    assert_eq!(
        runner.state().players[1]
            .hand
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        [land, instant]
    );
    MindRot {
        runner,
        spell,
        grimoire,
        leyline,
        land,
        instant,
    }
}

/// CR 603.2c: the one grouped observer sees both discards together, while
/// the per-card observer still sees two individual discards into exile.
#[test]
fn mind_rot_delivers_one_tinybones_group_and_two_grimoire_singletons() {
    let db = shared_card_db().expect("integration card database containing Tinybones");
    let mut scenario = main_phase(&[ManaType::Black, ManaType::Colorless, ManaType::Colorless]);
    let tinybones = scenario.add_real_card(P1, "Tinybones, Pocket Nuisance", Zone::Battlefield, db);
    let MindRot {
        mut runner,
        spell,
        grimoire,
        land,
        instant,
        ..
    } = cast_mind_rot(scenario);
    let events = pass_to_resolve(&mut runner);
    let reports = [(P1, land, Some(spell)), (P1, instant, Some(spell))];
    assert_eq!(discards(&events), reports);
    for id in [land, instant] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Exile);
    }
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert!(runner.state().resolving_stack_entry.is_none());
    assert!(runner.state().pending_replacement.is_none());
    assert!(runner.state().pending_discard_batch.is_none());
    order_observer_if_offered(&mut runner, P0, grimoire);
    let mut placed = placed_discards(runner.state());
    assert_eq!(
        placed
            .iter()
            .map(|(_, controller, _)| *controller)
            .collect::<Vec<_>>(),
        [P0, P0, P1],
        "discard triggers must be placed bottom to top in APNAP order"
    );
    placed.sort_unstable();
    let mut expected = [
        (tinybones, P1, reports.to_vec()),
        (grimoire, P0, vec![reports[0]]),
        (grimoire, P0, vec![reports[1]]),
    ];
    expected.sort_unstable();
    assert_eq!(placed, expected);
    let effects = resolve_observers(&mut runner, Some((grimoire, P0)));
    assert_eq!(
        tinybones_hits(&effects, tinybones),
        [(TargetRef::Player(P0), 1, false)]
    );
}

#[test]
fn mind_rot_retains_grimoires_first_card_while_the_second_card_chooses_a_replacement() {
    let db = shared_card_db().expect("integration card database containing Dryad Militant");
    let mut scenario = main_phase(&[ManaType::Black, ManaType::Colorless, ManaType::Colorless]);
    let dryad = scenario.add_real_card(P0, "Dryad Militant", Zone::Battlefield, db);
    let MindRot {
        mut runner,
        spell,
        grimoire,
        leyline,
        land,
        instant,
    } = cast_mind_rot(scenario);
    let before_pause = pass_to_resolve(&mut runner);
    let land_report = (P1, land, Some(spell));
    let instant_report = (P1, instant, Some(spell));
    assert_eq!(discards(&before_pause), [land_report]);
    let state = runner.state();
    assert_eq!(state.objects[&land].zone, Zone::Exile);
    assert_eq!(state.objects[&instant].zone, Zone::Hand);
    assert_eq!(
        state.players[1].hand.iter().copied().collect::<Vec<_>>(),
        [instant]
    );
    let [select_leyline, _] =
        replacement_options(state, P1, ReplacementChoiceKind::Order, [leyline, dryad]);
    assert_zone_proposal(state, instant, Zone::Hand, Some(spell));
    let pending = state
        .pending_discard_batch
        .as_ref()
        .expect("the original forced discard loop is parked");
    assert_eq!(
        (pending.player, pending.source_id, pending.paused_card),
        (
            P1,
            spell,
            ObjectIncarnationRef::from_object(&state.objects[&instant])
        )
    );
    assert_eq!(pending.completion, PendingDiscardBatchCompletion::Standard);
    assert_eq!(pending.cause, DiscardCause::Effect);
    assert!(
        matches!(&pending.cursor, DiscardBatchCursor::All { remaining } if remaining.is_empty()),
        "the replacement choice owns the last card of the forced pool"
    );
    assert_eq!(discards(&pending.preceding_events), [land_report]);
    assert_eq!(
        state.resolving_stack_entry.as_ref().map(|entry| entry.id),
        Some(spell)
    );
    assert_no_placement(state);
    // CR 608.2f: Mind Rot is one standalone instruction whose two cards are
    // discarded simultaneously, so the land's report is held — not lost —
    // until the instant's replacement is chosen.
    assert!(deferred_discards(state).is_empty());

    let answer = act(
        &mut runner,
        GameAction::ChooseReplacement {
            index: select_leyline,
        },
    );
    assert_eq!(discards(&answer), [instant_report]);
    let state = runner.state();
    assert_eq!(state.objects[&instant].zone, Zone::Exile);
    assert_eq!(
        state.objects[&spell].zone,
        Zone::Exile,
        "Dryad Militant applies to the spell"
    );
    assert!(state.pending_replacement.is_none());
    assert!(state.pending_discard_batch.is_none());
    assert!(state.resolving_stack_entry.is_none());
    order_observer_if_offered(&mut runner, P0, grimoire);
    assert_eq!(
        stack_discards(runner.state()),
        [
            (grimoire, P0, vec![land_report]),
            (grimoire, P0, vec![instant_report])
        ]
    );
    resolve_observers(&mut runner, Some((grimoire, P0)));
}

/// Answer the live Library of Leng prompt with "Decline" — the card goes to
/// its owner's graveyard. Returns the answer's events.
fn decline_library_of_leng(runner: &mut GameRunner) -> Vec<GameEvent> {
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected Library of Leng's offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P1, "Library of Leng's controller chooses");
    let index = candidates
        .iter()
        .position(|candidate| candidate.description == "Decline")
        .expect("Library of Leng's offer can be declined");
    act(runner, GameAction::ChooseReplacement { index })
}

const MIND_ROT_MANA: [ManaType; 3] = [ManaType::Black, ManaType::Colorless, ManaType::Colorless];
const HYMN_MANA: [ManaType; 2] = [ManaType::Black, ManaType::Black];

/// P0 casts `spell` ("Target player discards two cards", optionally "at
/// random") at P1, who controls Magmakin Artillerist and Library of Leng and
/// holds `hand`. Returns the runner once the spell has started resolving,
/// Magmakin, and P1's hand.
fn leng_magmakin_board(
    spell: &str,
    mana: &[ManaType],
    hand: &[&str],
) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let db = shared_card_db().expect("integration card database for the discard spells");
    let mut scenario = main_phase(mana);
    let spell = scenario.add_real_card(P0, spell, Zone::Hand, db);
    let magmakin = scenario.add_real_card(P1, "Magmakin Artillerist", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Library of Leng", Zone::Battlefield, db);
    let hand: Vec<_> = hand
        .iter()
        .map(|name| scenario.add_real_card(P1, name, Zone::Hand, db))
        .collect();
    let mut runner = scenario.build();
    runner.cast(spell).target_player(P1).commit();
    let resolution = pass_to_resolve(&mut runner);
    assert!(
        discards(&resolution).is_empty(),
        "nothing is discarded before the first card is offered or chosen"
    );
    (runner, magmakin, hand)
}

/// How a two-card discard instruction picks its cards (CR 701.9b). Each Leng
/// regression names the path its card must take, so a test cannot pass by
/// reaching a different selection path than the one its card prints.
#[derive(Clone, Copy, Debug)]
enum TwoCardDiscardPath {
    /// "Discards two cards" from a hand of exactly two: no choice is offered
    /// and both cards are discarded in hand order.
    Forced,
    /// "Discards two cards" from a larger hand: the discarding player chooses.
    Selected,
    /// "Discards two cards at random": no player chooses.
    Random,
}

/// From the resolving spell, require the selection path `path`, decline both
/// Library of Leng offers, and require the two discards to reach Magmakin
/// Artillerist as one firing that deals two damage.
fn finish_leng_magmakin(
    mut runner: GameRunner,
    magmakin: ObjectId,
    hand: &[ObjectId],
    path: TwoCardDiscardPath,
) {
    // CR 701.9b: only the default discard lets the affected player choose;
    // a random discard, or a hand no larger than the count, offers no choice.
    match (path, runner.state().waiting_for.clone()) {
        (
            TwoCardDiscardPath::Selected,
            WaitingFor::DiscardChoice {
                player: P1,
                count: 2,
                cards,
                ..
            },
        ) => {
            let chosen: Vec<_> = cards.into_iter().take(2).collect();
            act(&mut runner, GameAction::SelectCards { cards: chosen });
        }
        (
            TwoCardDiscardPath::Forced | TwoCardDiscardPath::Random,
            WaitingFor::ReplacementChoice { player: P1, .. },
        ) => {}
        (path, other) => panic!("{path:?} discard opened with {other:?}"),
    }
    // The first card's offer is open; the instruction is parked on the
    // cursor of the path it took.
    let opening = runner
        .state()
        .pending_discard_batch
        .as_ref()
        .expect("the first card's offer parks the instruction");
    match (path, &opening.cursor, &opening.completion) {
        (
            TwoCardDiscardPath::Forced,
            DiscardBatchCursor::All { remaining },
            PendingDiscardBatchCompletion::Standard,
        ) => assert_eq!(
            remaining[..],
            hand[1..],
            "the second hand card is still due"
        ),
        (
            TwoCardDiscardPath::Selected,
            DiscardBatchCursor::Ordered { remaining },
            PendingDiscardBatchCompletion::DiscardChoice { chosen, filter: _ },
        ) => {
            assert_eq!(chosen.len(), 2, "both selected cards are held");
            assert_eq!(
                remaining[..],
                chosen[1..],
                "the second selection is still due"
            );
        }
        (
            TwoCardDiscardPath::Random,
            DiscardBatchCursor::Random { pool, remaining: 1 },
            PendingDiscardBatchCompletion::Standard,
        ) => assert_eq!(pool.len(), hand.len() - 1, "one more pick from the rest"),
        (path, cursor, completion) => {
            panic!("{path:?} discard parked as {cursor:?} / {completion:?}")
        }
    }
    let first = decline_library_of_leng(&mut runner);
    let [first_report] = discards(&first)[..] else {
        panic!("the first answer discards one card: {first:?}");
    };
    // The second card's offer is open: the first card's discard is held,
    // not queued as an occurrence of its own.
    let pending = runner
        .state()
        .pending_discard_batch
        .as_ref()
        .expect("the second card's offer parks the instruction");
    assert_eq!(discards(&pending.preceding_events), [first_report]);
    assert!(
        deferred_discards(runner.state()).is_empty(),
        "the first card's report must wait for the rest of its instruction"
    );
    assert_no_placement(runner.state());

    let second = decline_library_of_leng(&mut runner);
    let [second_report] = discards(&second)[..] else {
        panic!("the second answer discards one card: {second:?}");
    };
    assert_ne!(first_report.1, second_report.1);
    for report in [first_report, second_report] {
        assert!(hand.contains(&report.1), "{report:?} came from P1's hand");
        assert_eq!(runner.state().objects[&report.1].zone, Zone::Graveyard);
    }
    assert_eq!(runner.state().players[1].hand.len(), hand.len() - 2);
    assert!(runner.state().pending_discard_batch.is_none());
    assert_eq!(
        stack_discards(runner.state()),
        [(magmakin, P1, vec![first_report, second_report])],
        "one Magmakin firing holds both cards of the one instruction"
    );
    let effects = resolve_observers(&mut runner, None);
    let magmakin_damage: Vec<_> = effects
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                ..
            } if *source_id == magmakin => Some((target.clone(), *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(magmakin_damage, [(TargetRef::Player(P0), 2)]);
    assert_eq!(runner.state().players[0].life, 18);
}

/// CR 608.2f + CR 603.2c: Mind Rot's two cards are one simultaneous discard,
/// even when Library of Leng asks about each card in turn. The first card's
/// report is held while the second card's offer is open, then both reach
/// Magmakin Artillerist as one firing: "deals that much damage" is two.
/// P1 holds exactly two cards, so the discard is forced: no choice is offered.
#[test]
fn mind_rot_library_of_leng_prompts_keep_both_discards_one_magmakin_occurrence() {
    let (runner, magmakin, hand) =
        leng_magmakin_board("Mind Rot", &MIND_ROT_MANA, &["Island", "Forest"]);
    finish_leng_magmakin(runner, magmakin, &hand, TwoCardDiscardPath::Forced);
}

/// CR 701.9b + CR 608.2f: when P1 holds more cards than Mind Rot takes, P1
/// selects the two, and the selected cards are still one simultaneous
/// discard across both Library of Leng offers.
#[test]
fn mind_rot_selected_cards_library_of_leng_prompts_keep_one_magmakin_occurrence() {
    let (runner, magmakin, hand) =
        leng_magmakin_board("Mind Rot", &MIND_ROT_MANA, &["Island", "Forest", "Swamp"]);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DiscardChoice {
                player: P1,
                count: 2,
                ..
            }
        ),
        "P1 chooses two of three cards, got {:?}",
        runner.state().waiting_for
    );
    finish_leng_magmakin(runner, magmakin, &hand, TwoCardDiscardPath::Selected);
}

/// CR 701.9a + CR 608.2f: Hymn to Tourach's two random cards are one
/// simultaneous discard across both Library of Leng offers.
#[test]
fn hymn_to_tourach_library_of_leng_prompts_keep_one_magmakin_occurrence() {
    let (runner, magmakin, hand) = leng_magmakin_board(
        "Hymn to Tourach",
        &HYMN_MANA,
        &["Island", "Forest", "Swamp"],
    );
    finish_leng_magmakin(runner, magmakin, &hand, TwoCardDiscardPath::Random);
}

/// Remove `occurrence_owner` from every serialized paused discard batch, as a
/// writer from before the field existed would have left it.
fn strip_discard_occurrence_owner(value: &mut serde_json::Value) -> usize {
    match value {
        serde_json::Value::Object(object) => {
            let own = object
                .get_mut("pending_discard_batch")
                .and_then(serde_json::Value::as_object_mut)
                .and_then(|batch| batch.remove("occurrence_owner"))
                .map_or(0, |_| 1);
            own + object
                .values_mut()
                .map(strip_discard_occurrence_owner)
                .sum::<usize>()
        }
        serde_json::Value::Array(values) => {
            values.iter_mut().map(strip_discard_occurrence_owner).sum()
        }
        _ => 0,
    }
}

fn restore(json: &serde_json::Value) -> Result<GameState, String> {
    serde_json::from_value::<PersistedGameState>(json.clone())
        .map_err(|error| error.to_string())?
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .map_err(|error| error.to_string())?
        .finalize_after_rehydration(|_| Ok(()))
        .map_err(|error| error.to_string())
}

/// CR 608.2c + CR 603.2c: a save taken at Tourach's Canticle's first
/// replacement prompt resumes with the selected card as its own occurrence
/// (Rielle draws one). The same save without the paused batch's occurrence
/// owner — the shape a released writer produced — cannot tell its discard from
/// the random discard that follows, so restore refuses it explicitly.
#[test]
fn tourachs_canticle_paused_save_restores_only_with_its_occurrence_owner() {
    let db = shared_card_db().expect("integration card database containing Dryad Militant");
    let mut scenario = main_phase(&[
        ManaType::Black,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
    ]);
    let dryad = scenario.add_real_card(P0, "Dryad Militant", Zone::Battlefield, db);
    let leyline = scenario.add_real_card(P0, "Leyline of the Void", Zone::Battlefield, db);
    let (runner, spell, rielle, bolt, cards) =
        canticle_reveal_answered(scenario, &["Island", "Lightning Bolt"], "Lightning Bolt");
    assert!(runner.state().pending_discard_batch.is_some());
    let save = serde_json::to_value(PersistedGameState::Raw(Box::new(runner.state().clone())))
        .expect("the paused discard serializes");

    let mut legacy = save.clone();
    assert_eq!(strip_discard_occurrence_owner(&mut legacy), 1);
    let refused = restore(&legacy).expect_err("an unowned paused discard is refused");
    assert!(
        refused.contains("RESTORE_INCOMPATIBLE_DISCARD_OCCURRENCE"),
        "unexpected refusal: {refused}"
    );

    let mut runner = GameRunner::from_state(restore(&save).expect("a current save restores"));
    let [select_leyline, _] = replacement_options(
        runner.state(),
        P1,
        ReplacementChoiceKind::Order,
        [leyline, dryad],
    );
    act(
        &mut runner,
        GameAction::ChooseReplacement {
            index: select_leyline,
        },
    );
    for id in [bolt, cards[0]] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Exile);
    }
    order_observer_if_offered(&mut runner, P0, rielle);
    let rielle_firings: Vec<_> = stack_discards(runner.state())
        .into_iter()
        .filter(|context| context.0 == rielle)
        .collect();
    assert_eq!(
        rielle_firings,
        [(rielle, P1, vec![(P1, bolt, Some(spell))])]
    );
    let effects = resolve_observers(&mut runner, None);
    assert_eq!(drawn_by(&effects, P1).len(), 1);
}

/// Remove `occurrence_owner` from every serialized `DiscardChoice` prompt, as
/// a writer from before the prompt recorded it would have left it.
fn strip_discard_choice_occurrence_owner(value: &mut serde_json::Value) -> usize {
    match value {
        serde_json::Value::Object(object) => {
            let own = if object.get("type").and_then(serde_json::Value::as_str)
                == Some("DiscardChoice")
            {
                object
                    .get_mut("data")
                    .and_then(serde_json::Value::as_object_mut)
                    .and_then(|data| data.remove("occurrence_owner"))
                    .map_or(0, |_| 1)
            } else {
                0
            };
            own + object
                .values_mut()
                .map(strip_discard_choice_occurrence_owner)
                .sum::<usize>()
        }
        serde_json::Value::Array(values) => values
            .iter_mut()
            .map(strip_discard_choice_occurrence_owner)
            .sum(),
        _ => 0,
    }
}

/// CR 608.2f + CR 603.2c: a save taken while P1 chooses Mind Rot's two cards
/// resumes with the selected cards as one occurrence across Library of Leng's
/// offers. The same prompt without its occurrence owner — the shape a released
/// writer produced — cannot tell a standalone instruction's choice from an
/// enclosing action's, so restore refuses it explicitly.
#[test]
fn mind_rot_discard_choice_save_restores_only_with_its_occurrence_owner() {
    let (runner, magmakin, hand) =
        leng_magmakin_board("Mind Rot", &MIND_ROT_MANA, &["Island", "Forest", "Swamp"]);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DiscardChoice { player: P1, .. }
    ));
    let save = serde_json::to_value(PersistedGameState::Raw(Box::new(runner.state().clone())))
        .expect("the discard prompt serializes");

    let mut legacy = save.clone();
    assert_eq!(
        strip_discard_choice_occurrence_owner(&mut legacy),
        2,
        "the live prompt and the journal's record of its publication"
    );
    let refused = restore(&legacy).expect_err("an unowned resolving discard prompt is refused");
    assert!(
        refused.contains("RESTORE_INCOMPATIBLE_DISCARD_CHOICE_OCCURRENCE"),
        "unexpected refusal: {refused}"
    );

    let restored = GameRunner::from_state(restore(&save).expect("a current save restores"));
    finish_leng_magmakin(restored, magmakin, &hand, TwoCardDiscardPath::Selected);
}

/// CR 101.4: "Each player discards a card" (Liliana of the Veil) asks each
/// seat through the scoped-clause carrier, which delivers every seat's pick
/// itself. A released save at that prompt carries no occurrence owner, but
/// the carrier shows the prompt belongs to the clause, so restore rebuilds it
/// and the clause finishes.
#[test]
fn liliana_scoped_discard_choice_legacy_save_rebuilds_its_occurrence_owner() {
    let db = shared_card_db().expect("integration card database for Liliana of the Veil");
    let mut scenario = main_phase(&[]);
    let liliana = scenario.add_real_card(P0, "Liliana of the Veil", Zone::Battlefield, db);
    let hands: Vec<Vec<ObjectId>> = [P0, P1]
        .into_iter()
        .map(|seat| {
            ["Island", "Forest"]
                .iter()
                .map(|name| scenario.add_real_card(seat, name, Zone::Hand, db))
                .collect()
        })
        .collect();
    let mut runner = scenario.build();
    act(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: liliana,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        },
    );
    pass_to_resolve(&mut runner);
    let WaitingFor::DiscardChoice {
        player,
        effect_kind,
        discard_frame,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the first seat's discard choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "the active player chooses first");
    assert_ne!(effect_kind, engine::types::ability::EffectKind::PayCost);
    assert_eq!(discard_frame, None, "only the carrier marks this prompt");

    let mut legacy =
        serde_json::to_value(PersistedGameState::Raw(Box::new(runner.state().clone())))
            .expect("the discard prompt serializes");
    assert_eq!(
        strip_discard_choice_occurrence_owner(&mut legacy),
        2,
        "the live prompt and the journal's record of its publication"
    );
    let mut runner = GameRunner::from_state(
        restore(&legacy).expect("a scoped seat's legacy prompt is rebuilt, not refused"),
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DiscardChoice {
            occurrence_owner: Some(DiscardOccurrenceOwner::EnclosingAction),
            ..
        }
    ));

    let mut reports = Vec::new();
    for (seat, cards) in [P0, P1].into_iter().zip(&hands) {
        let WaitingFor::DiscardChoice { player, .. } = runner.state().waiting_for else {
            panic!(
                "expected {seat:?}'s discard choice, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(player, seat);
        reports.extend(discards(&act(
            &mut runner,
            GameAction::SelectCards {
                cards: vec![cards[0]],
            },
        )));
    }
    assert_eq!(
        reports.iter().map(|report| report.1).collect::<Vec<_>>(),
        [hands[0][0], hands[1][0]]
    );
    for cards in &hands {
        assert_eq!(runner.state().objects[&cards[0]].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&cards[1]].zone, Zone::Hand);
    }
}
