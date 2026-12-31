//! Retention of completed observers across production reveal-choice answers.

use crate::support::shared_card_db;
use engine::game::game_object::ObjectIncarnationRefExt;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::PendingTriggerDispatchOrigin;
use engine::types::ability::{
    DelayedTriggerCondition, Effect, EffectKind, ObjectSelectionCardinality, StackAbilityKind,
    TargetRef, WheneverEventExpiry,
};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::{AbilityTargeter, GameEvent, PlayerActionKind, Targeter};
use engine::types::game_state::{
    DelayedTrigger, DiscardBatchCursor, DiscardCause, GameRng, GameState,
    PendingDiscardBatchCompletion, PersistedGameState, RandomDraw, ReplacementChoiceKind,
    StackEntryKind, WaitingFor,
};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::proposed_event::ProposedEvent;
use engine::types::zones::Zone;
use rand::Rng;
use std::path::PathBuf;

const SEED: u64 = 42;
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

fn deferred_discards(state: &GameState) -> Vec<ObserverContext> {
    let mut contexts: Vec<_> = state
        .deferred_triggers
        .iter()
        .map(|context| {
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
        })
        .collect();
    contexts.sort_unstable();
    contexts
}

fn stack_discards(state: &GameState) -> Vec<ObserverContext> {
    let mut entry_ids = Vec::new();
    let mut contexts: Vec<_> = state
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
    contexts.sort_unstable();
    contexts
}

fn order_observer_if_offered(runner: &mut GameRunner, player: PlayerId, source: ObjectId) {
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
        act(runner, GameAction::OrderTriggers { order: vec![0, 1] });
    }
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
    if kind == ReplacementChoiceKind::OptionalBranch {
        assert_eq!(sources[0], sources[1]);
        assert_eq!([candidates[0].source_id, candidates[1].source_id], sources);
        assert_ne!(candidates[0].description, "Decline");
        assert_eq!(candidates[1].description, "Decline");
        return [0, 1];
    }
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

fn finish_opponent_discards(mut board: OpponentDiscards, before_pause: &[GameEvent], case: &str) {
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
    let mut expected_prefix = vec![
        (tinybones, P0, vec![land_report]),
        (rielle, P1, vec![land_report]),
    ];
    expected_prefix.sort_unstable();
    *runner = round_trip_checkpoint(runner, case);
    assert_eq!(
        replacement_options(
            runner.state(),
            P1,
            ReplacementChoiceKind::Order,
            [leyline, dryad],
        ),
        [select_leyline, 1 - select_leyline]
    );
    assert_zone_proposal(runner.state(), instant, Zone::Hand, Some(spell));
    assert_eq!(
        deferred_discards(runner.state()),
        expected_prefix,
        "both observers must see the earlier land during this pause",
    );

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
    let placed = stack_discards(runner.state());
    assert_eq!(
        runner.state().stack.last().unwrap().source_id,
        rielle,
        "APNAP places P1's Rielle above P0's Tinybones"
    );
    let mut effects = Vec::new();
    for source in [rielle, tinybones, tinybones] {
        assert_eq!(runner.state().stack.last().unwrap().source_id, source);
        effects.extend(pass_to_resolve(runner));
    }
    assert_settled(runner);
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
    finish_opponent_discards(board, &events, "stupor-replacement");
}

/// The same two written instructions can start during the answer to a
/// real post-reveal selection rather than during a priority pass.
#[test]
fn tourachs_canticle_queues_the_chosen_land_before_random_instant_replacement() {
    let mut board = opponent_discards("Tourach's Canticle", 3);
    let events = pass_to_resolve(&mut board.runner);
    assert!(discards(&events).is_empty());
    let WaitingFor::RevealChoice {
        player: P0,
        cards,
        optional: false,
        cardinality,
        ..
    } = &board.runner.state().waiting_for
    else {
        panic!(
            "expected Tourach's Canticle to ask P0 to select a revealed card, got {:?}",
            board.runner.state().waiting_for
        );
    };
    assert_eq!(*cardinality, ObjectSelectionCardinality::single());
    let mut revealed = cards.clone();
    revealed.sort_unstable();
    let mut expected = [board.land, board.instant];
    expected.sort_unstable();
    assert_eq!(revealed, expected);
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::CardsRevealed { player: P1, card_ids, .. }
                if card_ids == cards
        )),
        "P1's actual hand was revealed"
    );
    assert_eq!(
        board
            .runner
            .state()
            .resolving_stack_entry
            .as_ref()
            .map(|entry| entry.id),
        Some(board.spell)
    );
    board.runner = round_trip_checkpoint(&board.runner, "canticle-reveal");
    let events = act(
        &mut board.runner,
        GameAction::SelectCards {
            cards: vec![board.land],
        },
    );
    assert!(
        matches!(
            board.runner.state().pending_discard_batch.as_deref().map(|batch| &batch.cursor),
            Some(DiscardBatchCursor::Random { pool, remaining: 0 }) if pool.is_empty()
        ),
        "the instant is the only possible random discard after P0 selects the land"
    );
    finish_opponent_discards(board, &events, "canticle-replacement");
}

fn assert_settled(runner: &GameRunner) {
    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert_no_placement(state);
    assert!(state.deferred_triggers.is_empty());
    assert!(state.pending_trigger_event_batch.is_empty());
    assert!(state.pending_trigger.is_none());
    assert!(state.resolving_stack_entry.is_none());
}

fn round_trip_checkpoint(runner: &GameRunner, checkpoint: &str) -> GameRunner {
    let state = runner.state();
    let bytes = serde_json::to_vec(&PersistedGameState::capture(state.clone()))
        .expect("capture this actual engine checkpoint");
    if let Some(dir) = std::env::var_os("PHASE_11393_REVEAL_CHECKPOINT_DIR") {
        let dir = PathBuf::from(dir)
            .canonicalize()
            .expect("existing checkpoint directory");
        assert!(
            dir.starts_with("/tmp"),
            "baseline capture only belongs in a temporary directory"
        );
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(format!("{checkpoint}.json")))
            .and_then(|mut file| std::io::Write::write_all(&mut file, &bytes))
            .expect("capture the actual writer without replacing any prior evidence");
    }
    let current = load_checkpoint(state, &bytes);
    // Reuse the same production action assertions with an authentic predecessor
    // writer when its two known-good checkpoints are explicitly supplied. The
    // predecessor's Canticle replacement checkpoint already lost both observers.
    if matches!(checkpoint, "canticle-reveal" | "stupor-replacement") {
        if let Some(dir) = std::env::var_os("PHASE_11393_REVEAL_PREDECESSOR_DIR") {
            let path = PathBuf::from(dir).join(format!("{checkpoint}.json"));
            let bytes = std::fs::read(&path).expect("read the original predecessor checkpoint");
            eprintln!("restoring predecessor checkpoint {}", path.display());
            return load_checkpoint(state, &bytes);
        }
    }
    current
}

fn load_checkpoint(state: &GameState, bytes: &[u8]) -> GameRunner {
    let persisted: PersistedGameState =
        serde_json::from_slice(bytes).expect("decode the engine save");
    let restored = persisted
        .into_game_state()
        .expect("load this real saved checkpoint");
    assert_eq!(restored.waiting_for, state.waiting_for);
    assert_eq!(
        restored
            .resolving_stack_entry
            .as_ref()
            .map(|entry| entry.id),
        state.resolving_stack_entry.as_ref().map(|entry| entry.id)
    );
    assert_eq!(deferred_discards(&restored), deferred_discards(state));
    GameRunner::from_state(restored)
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

fn paused_at_source(state: &GameState, source: ObjectId) {
    assert_no_placement(state);
    assert_eq!(
        state
            .resolving_stack_entry
            .as_ref()
            .map(|entry| entry.source_id),
        Some(source)
    );
    assert_eq!((state.players[0].life, state.players[1].life), (20, 20));
}

fn reveal_choice(state: &GameState, choices: &[ObjectId], optional: bool) {
    let WaitingFor::RevealChoice {
        player: P0,
        cards,
        cardinality,
        optional: offered_optional,
        decline_runs_continuation: false,
        pending_mana_ability: None,
        ..
    } = &state.waiting_for
    else {
        panic!(
            "expected P0's fixed reveal selection, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*cardinality, ObjectSelectionCardinality::single());
    assert_eq!(*offered_optional, optional);
    same_ids(cards, choices);
}

fn same_ids(actual: &[ObjectId], expected: &[ObjectId]) {
    let mut actual = actual.to_vec();
    let mut expected = expected.to_vec();
    actual.sort_unstable();
    expected.sort_unstable();
    assert_eq!(actual, expected);
}

fn public_hand(events: &[GameEvent], hand: &[ObjectId]) {
    let revealed = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CardsRevealed {
                player: P1,
                card_ids,
                ..
            } => Some(card_ids.as_slice()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        revealed.len(),
        1,
        "one public revelation of P1's whole hand"
    );
    same_ids(revealed[0], hand);
}

fn assert_scry_choice(state: &GameState, top: ObjectId) {
    assert_eq!(
        state.waiting_for,
        WaitingFor::ScryChoice {
            player: P0,
            cards: vec![top]
        }
    );
}

fn assert_discard(events: &[GameEvent], card: ObjectId, spell: ObjectId) -> &GameEvent {
    let mut raw = events
        .iter()
        .filter(|event| matches!(event, GameEvent::Discarded { .. }));
    let event = raw.next().expect("the selected card was discarded");
    assert_eq!(
        discards(std::slice::from_ref(event)),
        [(P1, card, Some(spell))]
    );
    assert!(raw.next().is_none(), "only one discard in this step");
    event
}

fn zone_move(events: &[GameEvent], card: ObjectId, destination: Zone) -> &GameEvent {
    let matches = events
        .iter()
        .filter(|event| {
            matches!(event,
                GameEvent::ZoneChanged { object_id, from: Some(Zone::Hand), to, .. }
                    if (*object_id, *to) == (card, destination)
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(matches.len(), 1, "one exact hand departure");
    matches[0]
}

fn assert_parked(
    state: &GameState,
    expected: &[(ObjectId, PlayerId, PendingTriggerDispatchOrigin, &GameEvent)],
) {
    assert_eq!(
        state.deferred_triggers.len(),
        expected.len(),
        "the completed instruction must park its observers during the later question",
    );
    for &(source, player, origin, event) in expected {
        let matches = state
            .deferred_triggers
            .iter()
            .filter(|context| context.pending.source_id == source)
            .collect::<Vec<_>>();
        assert_eq!(matches.len(), 1, "one parked occurrence for {source:?}");
        let context = matches[0];
        assert_eq!(
            (context.pending.controller, context.dispatch_origin),
            (player, origin)
        );
        assert_eq!(context.pending.trigger_event.as_ref(), Some(event));
        if !context.trigger_events.is_empty() {
            assert_eq!(
                context.trigger_events.as_slice(),
                std::slice::from_ref(event)
            );
        }
    }
}

fn stack_sources(state: &GameState) -> Vec<ObjectId> {
    state
        .stack
        .iter()
        .map(|entry| {
            assert!(matches!(
                &entry.kind,
                StackEntryKind::TriggeredAbility { .. }
            ));
            entry.source_id
        })
        .collect()
}

fn assert_stack_event(state: &GameState, source: ObjectId, player: PlayerId, event: &GameEvent) {
    let entry = state
        .stack
        .iter()
        .find(|entry| entry.source_id == source)
        .expect("exact observer on the stack");
    assert_eq!(entry.controller, player);
    let StackEntryKind::TriggeredAbility { trigger_event, .. } = &entry.kind else {
        panic!("expected a triggered stack entry for {source:?}");
    };
    assert_eq!(trigger_event.as_ref(), Some(event));
    if let Some(batch) = state.stack_trigger_event_batches.get(&entry.id) {
        assert_eq!(batch.as_slice(), std::slice::from_ref(event));
    }
}

fn resolve_single_discard_pair(
    runner: &mut GameRunner,
    tinybones: ObjectId,
    rielle: ObjectId,
    next_draw: ObjectId,
    discard: &GameEvent,
) {
    assert_eq!(stack_sources(runner.state()), [tinybones, rielle]);
    assert_stack_event(runner.state(), tinybones, P0, discard);
    assert_stack_event(runner.state(), rielle, P1, discard);
    let draw_events = pass_to_resolve(runner);
    assert_eq!(drawn_by(&draw_events, P1), [next_draw]);
    assert!(discards(&draw_events).is_empty());
    assert!(tinybones_hits(&draw_events, tinybones).is_empty());
    let damage_events = pass_to_resolve(runner);
    assert_eq!(
        tinybones_hits(&damage_events, tinybones),
        [(TargetRef::Player(P1), 1, false)]
    );
    assert!(discards(&damage_events).is_empty());
    assert_eq!(runner.state().players[1].life, 19);
    assert_settled(runner);
}

const HARSH_SCRUTINY: &str = "Target opponent reveals their hand. You choose a creature card from it. That player discards that card. Scry 1.";
const EGO_DRAIN: &str = "Target opponent reveals their hand. You choose a nonland card from it. That player discards that card. If you don't control a Faerie, exile a card from your hand.";

struct HarshBoard {
    runner: GameRunner,
    spell: ObjectId,
    tinybones: ObjectId,
    rielle: ObjectId,
    creature: Option<ObjectId>,
    noncreature: ObjectId,
    scry_cards: Option<[ObjectId; 2]>,
    next_draw: ObjectId,
    guildmage: Option<ObjectId>,
}

fn harsh_board(
    creature_present: bool,
    library_present: bool,
    install_guildmage: bool,
) -> HarshBoard {
    let db = shared_card_db().expect("integration database for Harsh Scrutiny's observers");
    let mana = if install_guildmage {
        vec![
            ManaType::Blue,
            ManaType::Black,
            ManaType::Colorless,
            ManaType::Black,
        ]
    } else {
        vec![ManaType::Black]
    };
    let mut scenario = main_phase(&mana);
    let tinybones = scenario.add_real_card(P0, "Tinybones, Pocket Nuisance", Zone::Battlefield, db);
    let rielle = add_rielle(&mut scenario);
    let creature =
        creature_present.then(|| scenario.add_real_card(P1, "Grizzly Bears", Zone::Hand, db));
    let noncreature = scenario.add_real_card(P1, "Island", Zone::Hand, db);
    let next_draw = scenario.add_real_card(P1, "Mountain", Zone::Library, db);
    let scry_cards = library_present.then(|| {
        let second = scenario.add_card_to_library_top(P0, "Scry bottom");
        let top = scenario.add_card_to_library_top(P0, "Scry top");
        [top, second]
    });
    let guildmage = install_guildmage
        .then(|| scenario.add_real_card(P0, "Duskmantle Guildmage", Zone::Battlefield, db));
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Harsh Scrutiny", false, HARSH_SCRUTINY)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Black],
        })
        .id();
    HarshBoard {
        runner: scenario.build(),
        spell,
        tinybones,
        rielle,
        creature,
        noncreature,
        scry_cards,
        next_draw,
        guildmage,
    }
}

fn select_harsh_creature(
    board: &mut HarshBoard,
    reject_noncreature_first: bool,
) -> (ObjectIncarnationRef, Vec<GameEvent>) {
    let creature = board
        .creature
        .expect("the control has a creature in P1's hand");
    board.runner.cast(board.spell).target_player(P1).commit();
    let reveal_events = pass_to_resolve(&mut board.runner);
    assert!(discards(&reveal_events).is_empty());
    public_hand(&reveal_events, &[creature, board.noncreature]);
    reveal_choice(board.runner.state(), &[creature], false);
    paused_at_source(board.runner.state(), board.spell);
    if reject_noncreature_first {
        let before = board.runner.state().waiting_for.clone();
        assert!(board
            .runner
            .act(GameAction::SelectCards {
                cards: vec![board.noncreature]
            })
            .is_err());
        assert_eq!(board.runner.state().waiting_for, before);
        assert_eq!(board.runner.state().objects[&creature].zone, Zone::Hand);
        assert_eq!(
            board.runner.state().objects[&board.noncreature].zone,
            Zone::Hand
        );
        assert_no_placement(board.runner.state());
    }
    let departure = ObjectIncarnationRef::from_object(&board.runner.state().objects[&creature]);
    let events = act(
        &mut board.runner,
        GameAction::SelectCards {
            cards: vec![creature],
        },
    );
    assert_discard(&events, creature, board.spell);
    assert_eq!(
        board.runner.state().objects[&creature].zone,
        Zone::Graveyard
    );
    assert_eq!(
        board.runner.state().objects[&board.noncreature].zone,
        Zone::Hand
    );
    (departure, events)
}

fn bottom_harsh_top(board: &mut HarshBoard) -> Vec<GameEvent> {
    let [top, second] = board.scry_cards.expect("two distinct library cards");
    assert_scry_choice(board.runner.state(), top);
    let events = act(&mut board.runner, GameAction::SelectCards { cards: vec![] });
    assert_eq!(
        board
            .runner
            .state()
            .library_of(P0)
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        [second, top]
    );
    assert!(
        discards(&events).is_empty(),
        "the scry action cannot replay the earlier discard"
    );
    events
}

/// CR 608.2c, CR 603.2c, and CR 701.22a: the creature was already discarded
/// when P0 receives the subsequent scry choice. Both observers wait for placement.
#[test]
fn harsh_scrutiny_retains_both_discard_observers_during_scry() {
    let mut board = harsh_board(true, true, false);
    let creature = board.creature.unwrap();
    let (_, events) = select_harsh_creature(&mut board, true);
    let discard = assert_discard(&events, creature, board.spell);
    assert_scry_choice(board.runner.state(), board.scry_cards.unwrap()[0]);
    paused_at_source(board.runner.state(), board.spell);
    assert_parked(
        board.runner.state(),
        &[
            (
                board.tinybones,
                P0,
                PendingTriggerDispatchOrigin::Normal,
                discard,
            ),
            (
                board.rielle,
                P1,
                PendingTriggerDispatchOrigin::Normal,
                discard,
            ),
        ],
    );
    bottom_harsh_top(&mut board);
    resolve_single_discard_pair(
        &mut board.runner,
        board.tinybones,
        board.rielle,
        board.next_draw,
        discard,
    );
    assert_eq!(
        board.runner.state().objects[&board.spell].zone,
        Zone::Graveyard
    );
}

#[test]
fn harsh_scrutiny_with_empty_library_completes_scry_without_a_prompt() {
    let mut board = harsh_board(true, false, false);
    let creature = board.creature.unwrap();
    let (_, events) = select_harsh_creature(&mut board, false);
    let discard = assert_discard(&events, creature, board.spell);
    let scries = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::PlayerPerformedAction {
                player_id: P0,
                action: PlayerActionKind::Scry,
                look_count,
                scry_bottom_count,
                scry_top_count,
            } => Some((*look_count, *scry_bottom_count, *scry_top_count)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(scries, [(Some(0), Some(0), Some(0))]);
    assert_eq!(
        board.runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    resolve_single_discard_pair(
        &mut board.runner,
        board.tinybones,
        board.rielle,
        board.next_draw,
        discard,
    );
}

#[test]
fn harsh_scrutiny_with_no_eligible_creature_still_opens_the_real_scry() {
    let mut board = harsh_board(false, true, false);
    board.runner.cast(board.spell).target_player(P1).commit();
    let events = pass_to_resolve(&mut board.runner);
    public_hand(&events, &[board.noncreature]);
    assert!(discards(&events).is_empty());
    assert_scry_choice(board.runner.state(), board.scry_cards.unwrap()[0]);
    paused_at_source(board.runner.state(), board.spell);
    assert!(board.runner.state().deferred_triggers.is_empty());
    bottom_harsh_top(&mut board);
    assert_settled(&board.runner);
    assert_eq!(
        board.runner.state().objects[&board.noncreature].zone,
        Zone::Hand
    );
    assert_eq!(
        board.runner.state().objects[&board.next_draw].zone,
        Zone::Library
    );
}

fn install_guildmage_watcher(board: &mut HarshBoard) -> DelayedTrigger {
    let guildmage = board.guildmage.expect("Duskmantle Guildmage on the board");
    let ability = board.runner.state().objects[&guildmage]
        .abilities
        .iter()
        .position(|ability| matches!(*ability.effect, Effect::CreateDelayedTrigger { .. }))
        .expect("the printed {1}{U}{B} activation creates a delayed watcher");
    board.runner.activate(guildmage, ability).resolve();
    assert_settled(&board.runner);
    let [watcher] = board.runner.state().delayed_triggers.as_slice() else {
        panic!("the activation must install exactly one real recurring watcher");
    };
    assert_eq!(
        (watcher.source_id, watcher.controller, watcher.one_shot),
        (guildmage, P0, false)
    );
    assert!(matches!(
        &watcher.condition,
        DelayedTriggerCondition::WheneverEvent {
            expiry: WheneverEventExpiry::EndOfTurn,
            ..
        }
    ));
    assert_eq!(
        (
            board.runner.state().players[0].life,
            board.runner.state().players[1].life
        ),
        (20, 20)
    );
    watcher.clone()
}

/// CR 603.7b and CR 603.3b: the recurring delayed observer and the ordinary
/// observers keep the original event, then choose and place in APNAP order.
#[test]
fn harsh_scrutiny_retains_the_guildmage_and_apnap_places_the_original_events() {
    let mut board = harsh_board(true, true, true);
    let guildmage = board.guildmage.unwrap();
    let watcher = install_guildmage_watcher(&mut board);
    let creature = board.creature.unwrap();
    let (hand_incarnation, events) = select_harsh_creature(&mut board, false);
    let discard = assert_discard(&events, creature, board.spell);
    let movement = zone_move(&events, creature, Zone::Graveyard);
    let GameEvent::ZoneChanged { record, .. } = movement else {
        unreachable!()
    };
    assert_eq!(
        (record.object_id, record.owner, record.from_zone),
        (creature, P1, Some(Zone::Hand))
    );
    let departed = &record
        .trigger_source_context
        .as_ref()
        .expect("the pre-move hand snapshot")
        .identity;
    assert_eq!(
        (departed.reference, departed.expected_zone),
        (hand_incarnation, Zone::Hand)
    );
    assert_scry_choice(board.runner.state(), board.scry_cards.unwrap()[0]);
    paused_at_source(board.runner.state(), board.spell);
    assert_eq!(
        board.runner.state().delayed_triggers.as_slice(),
        std::slice::from_ref(&watcher)
    );
    assert_parked(
        board.runner.state(),
        &[
            (
                board.tinybones,
                P0,
                PendingTriggerDispatchOrigin::Normal,
                discard,
            ),
            (
                board.rielle,
                P1,
                PendingTriggerDispatchOrigin::Normal,
                discard,
            ),
            (
                guildmage,
                P0,
                PendingTriggerDispatchOrigin::Delayed,
                movement,
            ),
        ],
    );

    board.runner = round_trip_checkpoint(&board.runner, "harsh-scry");
    bottom_harsh_top(&mut board);
    let WaitingFor::OrderTriggers {
        player: P0,
        triggers,
    } = &board.runner.state().waiting_for
    else {
        panic!("P0's distinct Guildmage and Tinybones abilities require ordering");
    };
    let offered = triggers
        .iter()
        .map(|trigger| trigger.source_id)
        .collect::<Vec<_>>();
    same_ids(&offered, &[guildmage, board.tinybones]);
    let order = board
        .runner
        .state()
        .pending_trigger_order
        .as_ref()
        .expect("live APNAP placement pass");
    assert_eq!(order.groups.len(), 2);
    let p0 = order
        .groups
        .iter()
        .find(|group| group.controller == P0)
        .expect("P0 group");
    let p1 = order
        .groups
        .iter()
        .find(|group| group.controller == P1)
        .expect("P1 group");
    assert!(!p0.ordered);
    assert_eq!(
        p0.triggers
            .iter()
            .map(|context| context.pending.source_id)
            .collect::<Vec<_>>(),
        offered
    );
    assert!(p1.ordered);
    assert_eq!(
        p1.triggers
            .iter()
            .map(|context| context.pending.source_id)
            .collect::<Vec<_>>(),
        [board.rielle]
    );
    act(
        &mut board.runner,
        GameAction::OrderTriggers { order: vec![1, 0] },
    );
    assert_eq!(
        board.runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(
        stack_sources(board.runner.state()),
        [offered[1], offered[0], board.rielle]
    );
    assert_stack_event(board.runner.state(), guildmage, P0, movement);
    assert_stack_event(board.runner.state(), board.tinybones, P0, discard);
    assert_stack_event(board.runner.state(), board.rielle, P1, discard);

    let draw_events = pass_to_resolve(&mut board.runner);
    assert_eq!(drawn_by(&draw_events, P1), [board.next_draw]);
    assert!(discards(&draw_events).is_empty());
    for source in offered {
        assert_eq!(board.runner.state().stack.last().unwrap().source_id, source);
        let events = pass_to_resolve(&mut board.runner);
        assert!(discards(&events).is_empty());
        if source == guildmage {
            let changes = events
                .iter()
                .filter_map(|event| match event {
                    GameEvent::LifeChanged {
                        player_id, amount, ..
                    } => Some((*player_id, *amount)),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(changes, [(P1, -1)]);
            assert!(!events
                .iter()
                .any(|event| matches!(event, GameEvent::DamageDealt { .. })));
        } else {
            assert_eq!(
                tinybones_hits(&events, board.tinybones),
                [(TargetRef::Player(P1), 1, false)]
            );
        }
    }
    let state = board.runner.state();
    assert_eq!((state.players[0].life, state.players[1].life), (20, 18));
    assert_eq!(state.objects[&board.spell].zone, Zone::Graveyard);
    assert_eq!(
        state.delayed_triggers.as_slice(),
        std::slice::from_ref(&watcher)
    );
    assert_settled(&board.runner);
}

struct PrivateLookBoard {
    runner: GameRunner,
    creature: ObjectId,
    observer: ObjectId,
    rielle: Option<ObjectId>,
    abundance: ObjectId,
    selected: ObjectId,
    remaining: ObjectId,
    draw_tops: [ObjectId; 2],
}

fn enter_with_private_hand_choice(card_name: &str, oildeep: bool) -> PrivateLookBoard {
    let db = shared_card_db().expect("printed private-hand choices and their observers");
    let mana = if oildeep {
        vec![
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Black,
        ]
    } else {
        vec![ManaType::Colorless, ManaType::Black]
    };
    let mut scenario = main_phase(&mana);
    let observer_name = if oildeep {
        "Tinybones, Pocket Nuisance"
    } else {
        "The War Doctor"
    };
    let observer = scenario.add_real_card(P0, observer_name, Zone::Battlefield, db);
    let rielle = oildeep.then(|| add_rielle(&mut scenario));
    let abundance = scenario.add_real_card(P1, "Abundance", Zone::Battlefield, db);
    let selected = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    let remaining = scenario.add_real_card(P1, "Grizzly Bears", Zone::Hand, db);
    let second_draw = scenario.add_card_to_library_top(P1, "Second draw");
    let first_draw = scenario.add_card_to_library_top(P1, "First draw");
    let creature = scenario.add_real_card(P0, card_name, Zone::Hand, db);
    let mut runner = scenario.build();

    runner.cast(creature).commit();
    let cast = runner.state().stack.last().expect("the real creature cast");
    assert_eq!((cast.source_id, cast.controller), (creature, P0));
    assert_eq!(runner.state().objects[&creature].zone, Zone::Stack);
    let entry_events = pass_to_resolve(&mut runner);
    assert_eq!(runner.state().objects[&creature].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&creature].controller, P0);
    if oildeep {
        let WaitingFor::TriggerTargetSelection {
            player: P0,
            target_slots,
            source_id: Some(source),
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "Oildeep must offer its ETB target choice, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*source, creature);
        assert_eq!(target_slots.len(), 1);
        assert_eq!(target_slots[0].legal_targets.len(), 2);
        assert!(target_slots[0]
            .legal_targets
            .contains(&TargetRef::Player(P0)));
        assert!(target_slots[0]
            .legal_targets
            .contains(&TargetRef::Player(P1)));
        act(
            &mut runner,
            GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P1)],
            },
        );
    } else {
        // CR 603.3d: the two-player Salt Vampire board has exactly one
        // legal opponent. The targeting dispatcher announces that assignment.
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        );
        let announcements = entry_events
            .iter()
            .filter_map(|event| match event {
                GameEvent::BecomesTarget {
                    source_id,
                    source_controller,
                    target,
                    targeter,
                } if *source_id == creature => {
                    Some((*source_controller, target.clone(), *targeter))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        let placed = runner.state().stack.last().expect("the ETB").id;
        assert_eq!(
            announcements,
            [(
                P0,
                TargetRef::Player(P1),
                Some(Targeter::Ability(AbilityTargeter {
                    kind: StackAbilityKind::Triggered,
                    stack_entry: Some(placed),
                }))
            )],
            "Salt Vampire's ETB actually announced its sole legal opponent",
        );
    }
    assert_eq!(stack_sources(runner.state()), [creature]);
    let entry = runner.state().stack.last().unwrap();
    assert_eq!(entry.controller, P0);
    assert_eq!(
        entry
            .ability()
            .expect("the ETB's fixed target")
            .targets
            .as_slice(),
        &[TargetRef::Player(P1)]
    );

    let reveal_events = pass_to_resolve(&mut runner);
    reveal_choice(runner.state(), &[selected, remaining], true);
    paused_at_source(runner.state(), creature);
    assert_eq!(runner.state().private_look_player, Some(P0));
    same_ids(&runner.state().private_look_ids, &[selected, remaining]);
    assert!(reveal_events.iter().all(|event| !matches!(event,
        GameEvent::CardsRevealed { card_ids, .. } if card_ids.contains(&selected) || card_ids.contains(&remaining)
    )));
    assert!(!runner.state().revealed_cards.contains(&selected));
    assert!(!runner.state().revealed_cards.contains(&remaining));

    PrivateLookBoard {
        runner,
        creature,
        observer,
        rielle,
        abundance,
        selected,
        remaining,
        draw_tops: [first_draw, second_draw],
    }
}

fn assert_abundance_offer(state: &GameState, source: ObjectId) {
    let WaitingFor::ReplacementChoice {
        player: P1,
        kind: ReplacementChoiceKind::OptionalBranch,
        candidate_count,
        candidates,
        ..
    } = &state.waiting_for
    else {
        panic!(
            "P1 must choose whether to use Abundance, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*candidate_count, 2);
    assert_eq!(
        candidates
            .iter()
            .map(|option| (option.source_id, option.description.as_str()))
            .collect::<Vec<_>>(),
        [(source, "Accept"), (source, "Decline")]
    );
    let pending = state
        .pending_replacement
        .as_ref()
        .expect("actual draw replacement");
    assert!(pending.is_optional);
    assert_eq!(pending.candidates.len(), 1);
    assert!(matches!(
        &pending.proposed,
        ProposedEvent::Draw {
            player_id: P1,
            count: 1,
            ..
        }
    ));
}

fn decline_abundance(runner: &mut GameRunner, abundance: ObjectId, expected_draw: ObjectId) {
    assert_abundance_offer(runner.state(), abundance);
    let events = act(runner, GameAction::ChooseReplacement { index: 1 });
    assert_eq!(drawn_by(&events, P1), [expected_draw]);
    assert!(
        discards(&events).is_empty(),
        "a draw answer cannot replay the first instruction"
    );
    assert_eq!(runner.state().objects[&expected_draw].zone, Zone::Hand);
    assert!(runner.state().pending_replacement.is_none());
}

/// CR 701.20e, CR 608.2c, and CR 614.1a: the accepted private selection
/// completes one discard. Abundance offers to replace the Gearhulk draw
/// and later offers to replace Rielle's separate draw.
#[test]
fn oildeep_accepted_private_selection_retains_observers_before_abundance() {
    let mut board = enter_with_private_hand_choice("Oildeep Gearhulk", true);
    let rielle = board.rielle.unwrap();
    let selected = act(
        &mut board.runner,
        GameAction::SelectCards {
            cards: vec![board.selected],
        },
    );
    let discard = assert_discard(&selected, board.selected, board.creature);
    zone_move(&selected, board.selected, Zone::Graveyard);
    assert!(drawn_by(&selected, P1).is_empty());
    assert_eq!(
        board.runner.state().objects[&board.selected].zone,
        Zone::Graveyard
    );
    assert_eq!(
        board.runner.state().objects[&board.remaining].zone,
        Zone::Hand
    );
    assert_abundance_offer(board.runner.state(), board.abundance);
    paused_at_source(board.runner.state(), board.creature);
    assert_parked(
        board.runner.state(),
        &[
            (
                board.observer,
                P0,
                PendingTriggerDispatchOrigin::Normal,
                discard,
            ),
            (rielle, P1, PendingTriggerDispatchOrigin::Normal, discard),
        ],
    );

    decline_abundance(&mut board.runner, board.abundance, board.draw_tops[0]);
    assert_eq!(
        stack_sources(board.runner.state()),
        [board.observer, rielle]
    );
    assert_stack_event(board.runner.state(), board.observer, P0, discard);
    assert_stack_event(board.runner.state(), rielle, P1, discard);
    let rielle_events = pass_to_resolve(&mut board.runner);
    assert!(drawn_by(&rielle_events, P1).is_empty());
    assert_abundance_offer(board.runner.state(), board.abundance);
    assert_eq!(
        board
            .runner
            .state()
            .resolving_stack_entry
            .as_ref()
            .map(|entry| entry.source_id),
        Some(rielle)
    );
    decline_abundance(&mut board.runner, board.abundance, board.draw_tops[1]);
    let tinybones_events = pass_to_resolve(&mut board.runner);
    assert_eq!(
        tinybones_hits(&tinybones_events, board.observer),
        [(TargetRef::Player(P1), 1, false)]
    );
    assert!(drawn_by(&tinybones_events, P1).is_empty());
    assert!(discards(&tinybones_events).is_empty());
    assert_eq!(board.runner.state().players[1].life, 19);
    same_ids(
        &board.runner.state().players[1]
            .hand
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        &[board.remaining, board.draw_tops[0], board.draw_tops[1]],
    );
    assert_eq!(
        board.runner.state().objects[&board.creature].zone,
        Zone::Battlefield
    );
    assert_settled(&board.runner);
}

fn assert_oildeep_declined(board: &PrivateLookBoard, events: &[GameEvent]) {
    assert!(events.iter().all(|event| !matches!(
        event,
        GameEvent::Discarded { .. }
            | GameEvent::CardDrawn { .. }
            | GameEvent::AbilityTriggered { .. }
    )));
    let state = board.runner.state();
    assert_no_placement(state);
    assert!(state.deferred_triggers.is_empty());
    assert!(state.pending_trigger_event_batch.is_empty());
    assert!(state.pending_trigger.is_none());
    assert!(state.pending_replacement.is_none());
    assert!(state.active_ability_continuation().is_none());
    assert!(state.private_look_ids.is_empty());
    assert!(state.private_look_player.is_none());
    same_ids(
        &state.players[1].hand.iter().copied().collect::<Vec<_>>(),
        &[board.selected, board.remaining],
    );
    assert_eq!(
        state.library_of(P1).iter().copied().collect::<Vec<_>>(),
        board.draw_tops
    );
    for card in [board.selected, board.remaining] {
        assert_eq!(state.objects[&card].zone, Zone::Hand);
    }
    for card in board.draw_tops {
        assert_eq!(state.objects[&card].zone, Zone::Library);
    }
    assert_eq!((state.players[0].life, state.players[1].life), (20, 20));
    assert_eq!(state.objects[&board.creature].zone, Zone::Battlefield);
}

#[test]
fn oildeep_empty_private_selection_keeps_the_hand_and_both_draw_tops() {
    let mut board = enter_with_private_hand_choice("Oildeep Gearhulk", true);
    let declined = act(&mut board.runner, GameAction::SelectCards { cards: vec![] });
    assert_eq!(
        board.runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_oildeep_declined(&board, &declined);

    // CR 117.3b: this priority boundary is already settled and can be saved.
    assert_settled(&board.runner);
    board.runner = round_trip_checkpoint(&board.runner, "oildeep-declined-priority");
    assert_oildeep_declined(&board, &[]);
    let pass = act(&mut board.runner, GameAction::PassPriority);
    assert_eq!(
        board.runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    assert!(board.runner.state().resolving_stack_entry.is_none());
    assert_oildeep_declined(&board, &pass);
}

/// CR 701.13a and CR 603.2c: Salt Vampire delivers the exile before its
/// draw pauses. The logical zone owner already queued The War Doctor.
#[test]
fn salt_vampire_does_not_recollect_the_war_doctors_exile_observer() {
    let mut board = enter_with_private_hand_choice("Salt Vampire", false);
    let selection = act(
        &mut board.runner,
        GameAction::SelectCards {
            cards: vec![board.selected],
        },
    );
    let exile = zone_move(&selection, board.selected, Zone::Exile);
    assert!(discards(&selection).is_empty());
    assert!(drawn_by(&selection, P1).is_empty());
    assert_eq!(
        board.runner.state().objects[&board.selected].zone,
        Zone::Exile
    );
    assert_eq!(
        board.runner.state().objects[&board.remaining].zone,
        Zone::Hand
    );
    assert_abundance_offer(board.runner.state(), board.abundance);
    paused_at_source(board.runner.state(), board.creature);
    assert_eq!(
        board.runner.state().objects[&board.observer]
            .counters(Reader::Outside)
            .get(&CounterType::Time)
            .copied()
            .unwrap_or(0),
        0
    );
    assert_parked(
        board.runner.state(),
        &[(
            board.observer,
            P0,
            PendingTriggerDispatchOrigin::Normal,
            exile,
        )],
    );

    decline_abundance(&mut board.runner, board.abundance, board.draw_tops[0]);
    assert_eq!(stack_sources(board.runner.state()), [board.observer]);
    assert_stack_event(board.runner.state(), board.observer, P0, exile);
    let events = pass_to_resolve(&mut board.runner);
    assert!(discards(&events).is_empty());
    assert!(drawn_by(&events, P1).is_empty());
    assert_eq!(
        board.runner.state().objects[&board.observer]
            .counters(Reader::Outside)
            .get(&CounterType::Time)
            .copied()
            .unwrap_or(0),
        1
    );
    assert_eq!(
        board.runner.state().objects[&board.draw_tops[1]].zone,
        Zone::Library
    );
    assert_eq!(
        board.runner.state().objects[&board.creature].zone,
        Zone::Battlefield
    );
    assert_settled(&board.runner);
}

struct EgoBoard {
    runner: GameRunner,
    spell: ObjectId,
    tinybones: ObjectId,
    selected: ObjectId,
    opponent_land: ObjectId,
    own_cards: [ObjectId; 2],
}

fn ego_board(faerie: bool) -> EgoBoard {
    let db = shared_card_db().expect("Ego Drain's real observer and Faerie control");
    let mut scenario = main_phase(&[ManaType::Black]);
    let tinybones = scenario.add_real_card(P0, "Tinybones, Pocket Nuisance", Zone::Battlefield, db);
    if faerie {
        scenario.add_real_card(P0, "Faerie Mastermind", Zone::Battlefield, db);
    }
    let own_cards =
        ["Forest", "Mountain"].map(|name| scenario.add_real_card(P0, name, Zone::Hand, db));
    let selected = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    let opponent_land = scenario.add_real_card(P1, "Island", Zone::Hand, db);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Ego Drain", false, EGO_DRAIN)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Black],
        })
        .id();
    let mut runner = scenario.build();
    runner.cast(spell).target_player(P1).commit();
    let events = pass_to_resolve(&mut runner);
    public_hand(&events, &[selected, opponent_land]);
    reveal_choice(runner.state(), &[selected], false);
    paused_at_source(runner.state(), spell);
    EgoBoard {
        runner,
        spell,
        tinybones,
        selected,
        opponent_land,
        own_cards,
    }
}

fn accept_ego(board: &mut EgoBoard) -> Vec<GameEvent> {
    let events = act(
        &mut board.runner,
        GameAction::SelectCards {
            cards: vec![board.selected],
        },
    );
    assert_discard(&events, board.selected, board.spell);
    zone_move(&events, board.selected, Zone::Graveyard);
    assert_eq!(
        board.runner.state().objects[&board.selected].zone,
        Zone::Graveyard
    );
    assert_eq!(
        board.runner.state().objects[&board.opponent_land].zone,
        Zone::Hand
    );
    events
}

fn settle_ego(board: &mut EgoBoard, discard: &GameEvent) {
    assert_eq!(stack_sources(board.runner.state()), [board.tinybones]);
    assert_stack_event(board.runner.state(), board.tinybones, P0, discard);
    let events = pass_to_resolve(&mut board.runner);
    assert_eq!(
        tinybones_hits(&events, board.tinybones),
        [(TargetRef::Player(P1), 1, false)]
    );
    assert!(discards(&events).is_empty());
    assert_eq!(board.runner.state().players[1].life, 19);
    assert_eq!(
        board.runner.state().objects[&board.spell].zone,
        Zone::Graveyard
    );
    assert_settled(&board.runner);
}

/// CR 608.2c and CR 701.13a: P1's discard precedes P0's separate exile
/// selection, and its observer is retained before P0 answers again.
#[test]
fn ego_drain_retains_the_completed_discard_during_the_separate_exile_choice() {
    let mut board = ego_board(false);
    let events = accept_ego(&mut board);
    let discard = assert_discard(&events, board.selected, board.spell);
    let WaitingFor::EffectZoneChoice {
        player: P0,
        cards,
        count: 1,
        source_id,
        effect_kind: EffectKind::ChangeZone,
        zone: Zone::Hand,
        destination: Some(Zone::Exile),
        ..
    } = &board.runner.state().waiting_for
    else {
        panic!("expected Ego Drain's controller to choose their own card for exile");
    };
    assert_eq!(*source_id, board.spell);
    same_ids(cards, &board.own_cards);
    paused_at_source(board.runner.state(), board.spell);
    assert_parked(
        board.runner.state(),
        &[(
            board.tinybones,
            P0,
            PendingTriggerDispatchOrigin::Normal,
            discard,
        )],
    );
    let answer = act(
        &mut board.runner,
        GameAction::SelectCards {
            cards: vec![board.own_cards[1]],
        },
    );
    zone_move(&answer, board.own_cards[1], Zone::Exile);
    assert!(discards(&answer).is_empty());
    assert_eq!(
        board.runner.state().objects[&board.own_cards[0]].zone,
        Zone::Hand
    );
    assert_eq!(
        board.runner.state().objects[&board.own_cards[1]].zone,
        Zone::Exile
    );
    settle_ego(&mut board, discard);
}

#[test]
fn ego_drain_with_a_faerie_settles_the_discard_without_the_exile_choice() {
    let mut board = ego_board(true);
    let events = accept_ego(&mut board);
    assert_eq!(
        board.runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    for card in board.own_cards {
        assert_eq!(board.runner.state().objects[&card].zone, Zone::Hand);
    }
    let discard = assert_discard(&events, board.selected, board.spell);
    settle_ego(&mut board, discard);
}

const PORT_TOWN: &str = "As this land enters, you may reveal a Plains or Island card from your hand. If you don't, this land enters tapped.\n{T}: Add {W} or {U}.";

/// CR 305.1 and CR 614.1c: the land-entry replacement's accepted and
/// declined branches each dispatch one landfall trigger (CR 603.6a).
#[test]
fn port_town_reveals_its_island_or_enters_tapped() {
    let db = shared_card_db().expect("a real Island eligible for Port Town");
    for reveal in [true, false] {
        let mut scenario = main_phase(&[]);
        let scythecat = scenario
            .add_creature_from_oracle(
                P0,
                "Territorial Scythecat",
                2,
                1,
                "Trample (This creature can deal excess combat damage to the player or planeswalker it's attacking.)\nLandfall — Whenever a land you control enters, put a +1/+1 counter on this creature.",
            )
            .id();
        let island = scenario.add_real_card(P0, "Island", Zone::Hand, db);
        let town = scenario
            .add_land_to_hand(P0, "Port Town")
            .from_oracle_text(PORT_TOWN)
            .id();
        let mut runner = scenario.build();
        let card_id = runner.state().objects[&town].card_id;
        act(
            &mut runner,
            GameAction::PlayLand {
                object_id: town,
                card_id,
            },
        );
        let WaitingFor::RevealChoice {
            player: P0,
            cards,
            optional: true,
            decline_runs_continuation: true,
            cardinality,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("expect Port Town's actual entry replacement reveal choice");
        };
        assert_eq!(cards, &[island]);
        assert_eq!(*cardinality, ObjectSelectionCardinality::single());
        let cards = if reveal { vec![island] } else { vec![] };
        act(&mut runner, GameAction::SelectCards { cards });
        let state = runner.state();
        assert_eq!(state.objects[&town].zone, Zone::Battlefield);
        assert_eq!(state.objects[&town].tapped, !reveal);
        assert_eq!(state.objects[&island].zone, Zone::Hand);
        assert_eq!(
            stack_sources(state),
            [scythecat],
            "Port Town must trigger landfall once with reveal={reveal}"
        );
        pass_to_resolve(&mut runner);
        assert_settled(&runner);
    }
}
