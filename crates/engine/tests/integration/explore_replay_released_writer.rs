//! A replay recorded by the released v0.146.0 writer (replay format version
//! 11), read through the production loader `ReplayPlayer::load` and seeked
//! across the explore divergence that replay format version 12 records.
//!
//! The game: P0 (4 Wildgrowth Walker, 4 Topography Tracker, 4 Merfolk
//! Branchwalker, 48 Forest) against P1 (60 Forest). P0 casts Wildgrowth Walker
//! ("Whenever a creature you control explores, put a +1/+1 counter on this
//! creature and you gain 3 life."), then Topography Tracker ("If a creature you
//! control would explore, instead it explores, then it explores again."), then
//! Merfolk Branchwalker ("When this creature enters, it explores.").
//! CR 701.44b + CR 701.44c + CR 603.2g: a replaced explore triggers nothing; only the
//! replacement's own explores do. The v0.146.0 writer also keyed Walker on the
//! replaced explore's completion record, so its recording diverges at the
//! action that resolved Branchwalker's trigger, and the loader must reject it
//! there, naming replay format version 12.
//!
//! How the fixture was produced (full record, including the generator source
//! and its verbatim output, in
//! `tests/fixtures/explore_replaced_v0_146_v11_walker_tracker_branchwalker.json.provenance`):
//! - a clean worktree at tag v0.146.0 (commit d0665884e3e84a90d69db6eb78b7afe9d3c41fcb),
//!   with the provenance's scratch generator added as
//!   `crates/engine/tests/integration/zz_explore_replaced_v146_fixture_gen.rs` and
//!   registered by a `mod` line in `shard_5.rs`;
//! - run as `cargo test -p phase-engine --test integration_5
//!   generate_explore_replaced_v146_fixture -- --nocapture` (with `FIXTURE_DIR` set
//!   to the output directory);
//! - the generator plays public actions only, from v0.146.0's
//!   `reconstruct_initial_state` with that tag's integration card DB, writes every
//!   applied action with `ReplayLog::push_action` and serializes the log with
//!   `serde_json::to_string`; seed 3 is the first seed that reaches the
//!   Branchwalker explore.
//!
//! The fixture is plain JSON (12966 bytes), so it is not gzipped. Never
//! regenerate it with a newer engine: its value is that it is what the released
//! writer wrote.

use std::sync::Arc;

use engine::database::{CardDatabase, ComboTable};
use engine::game::game_object::ObjectIncarnationRefExt;
use engine::game::object_reads::Reader;
use engine::game::replay::{ReplayError, ReplayPlayer};
use engine::game::scenario::GameRunner;
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameState, PersistedGameState, PersistedRestoreError, WaitingFor};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef, LEGACY_INCARNATION};
use engine::types::player::PlayerId;
use engine::types::replay::ReplayLog;
use engine::types::triggers::ExploredCard;
use engine::types::zones::Zone;

const FIXTURE: &[u8] =
    include_bytes!("../fixtures/explore_replaced_v0_146_v11_walker_tracker_branchwalker.json");

/// The provenance's "GEN explore EffectResolved: seq 146": P1's pass that
/// resolved Branchwalker's ETB trigger under Tracker.
const DIVERGENT_SEQ: u32 = 146;
/// `seek(PREFIX)` applies every action before `DIVERGENT_SEQ`: the provenance's
/// "pre-divergence (state before seq 146)".
const PREFIX: u32 = DIVERGENT_SEQ;
/// "GEN total_actions=153".
const TOTAL_ACTIONS: u32 = 153;

/// The provenance's pre-divergence facts: "P0 life=20 P1 life=20
/// walker_plus1=0 P0_battlefield=[…] P0_hand=3 turn=9 phase=PreCombatMain
/// stack_len=1 waiting_for="Priority"".
const PRE_LIFE: [i32; 2] = [20, 20];
const PRE_WALKER_PLUS1: u32 = 0;
const PRE_P0_BATTLEFIELD: [&str; 9] = [
    "Forest",
    "Forest",
    "Wildgrowth Walker",
    "Forest",
    "Forest",
    "Topography Tracker",
    "Map",
    "Forest",
    "Merfolk Branchwalker",
];
const PRE_P0_HAND: usize = 3;
const PRE_TURN: u32 = 9;
const PRE_STACK_LEN: usize = 1;

const P0: PlayerId = PlayerId(0);

fn walker_plus1(state: &GameState) -> u32 {
    state
        .battlefield
        .iter()
        .find(|id| {
            let object = &state.objects[id];
            object.name == "Wildgrowth Walker" && object.controller == P0
        })
        .map(|id| {
            state.objects[id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0)
        })
        .unwrap_or(0)
}

fn p0_battlefield_names(state: &GameState) -> Vec<&str> {
    state
        .battlefield
        .iter()
        .filter(|id| state.objects[id].controller == P0)
        .map(|id| state.objects[id].name.as_str())
        .collect()
}

/// CR 701.44b + CR 701.44c + CR 603.2g: the released recording's prefix
/// reconstructs through the production loader to the facts its writer
/// observed, and the action that resolved the replaced explore is rejected
/// with the explicit explore compatibility error.
#[test]
fn released_v0_146_walker_tracker_branchwalker_recording_replays_to_its_explore_divergence() {
    let log: ReplayLog = serde_json::from_slice(FIXTURE).expect("decode the released recording");
    assert_eq!(log.format_version, Some(11), "the released writer's format");
    let db = Arc::new(
        CardDatabase::from_integration_fixture().expect("load the integration card database"),
    );
    let mut player = ReplayPlayer::load(log, Some(&db), &ComboTable::default())
        .expect("the production loader accepts the released recording");
    assert_eq!(player.len(), TOTAL_ACTIONS);

    // Reach: the deck data in the header was reconstructed into both players'
    // libraries and hands (60 cards each before the opening draws matter).
    let start = player.seek(0).expect("the initial state reconstructs");
    for seat in 0..2 {
        let seat = PlayerId(seat);
        assert_eq!(
            start.library_of(seat).len() + start.players[seat.0 as usize].hand.len(),
            60,
            "{seat:?}'s deck was hydrated from deck_data"
        );
    }

    // The recorded prefix reproduces the writer's observed pre-divergence facts.
    let before = player
        .seek(PREFIX)
        .unwrap_or_else(|error| panic!("the prefix before seq {PREFIX} replays: {error:?}"));
    assert_eq!(
        [before.players[0].life, before.players[1].life],
        PRE_LIFE,
        "life totals"
    );
    assert_eq!(walker_plus1(before), PRE_WALKER_PLUS1, "Walker's counters");
    assert_eq!(p0_battlefield_names(before), PRE_P0_BATTLEFIELD);
    assert_eq!(before.players[0].hand.len(), PRE_P0_HAND, "P0's hand");
    assert_eq!(before.turn_number, PRE_TURN);
    assert_eq!(before.stack.len(), PRE_STACK_LEN, "Branchwalker's trigger");
    assert!(matches!(before.waiting_for, WaitingFor::Priority { .. }));

    let divergent = player
        .action_at_for_viewer(PREFIX, None)
        .expect("the recording holds the divergent action");
    assert_eq!(divergent.seq, DIVERGENT_SEQ);
    assert_eq!(divergent.action, GameAction::PassPriority);

    let error = player
        .seek(PREFIX + 1)
        .expect_err("the replaced explore's action is rejected");
    assert!(
        matches!(
            &error,
            ReplayError::Desync { index, message }
                if *index == DIVERGENT_SEQ
                    && message.contains("replay format version 12")
                    && message.contains(
                        "a replaced explore or an explore-kind unless-payment record triggered \
                         explore observers"
                    )
        ),
        "{error:?}"
    );
}

// ---------------------------------------------------------------------------
// F1 of #12201's round-3 review: a released v0.146.0 recording of Reality
// Ripple phasing out the exploring Branchwalker.
// ---------------------------------------------------------------------------

/// Recorded by the released v0.146.0 writer (format 11): P0 (4 Wildgrowth
/// Walker, 4 Merfolk Branchwalker, 52 Forest) against P1 (4 Reality Ripple, 56
/// Island). Full record, including the generator source and its verbatim
/// output, in the `.provenance` file beside it. Plain JSON (26828 bytes).
const PHASED_OUT_FIXTURE: &[u8] =
    include_bytes!("../fixtures/explore_phased_out_v0_146_v11_walker_ripple_branchwalker.json");

/// "GEN branchwalker ETB trigger left the stack at seq 393": P1's pass that
/// resolved Branchwalker's trigger while Branchwalker was phased out.
const PHASED_OUT_EXPLORE_SEQ: u32 = 393;
/// "GEN reality ripple CastSpell: seq 388".
const RIPPLE_CAST_SEQ: u32 = 388;
/// "GEN total_actions=394".
const PHASED_OUT_TOTAL_ACTIONS: u32 = 394;
/// "GEN branchwalker=ObjectId(53)".
const PHASED_OUT_BRANCHWALKER: ObjectId = ObjectId(53);
/// "GEN revealed card ObjectId(58) (Forest)".
const REVEALED_FOREST: ObjectId = ObjectId(58);
/// The writer's observed trigger state before, after and at the end: "P0
/// life=20 P1 life=20 walker_plus1=0", and "wildgrowth walker triggers put on
/// the stack after that explore: 0".
const RECORDED_LIFE: [i32; 2] = [20, 20];
const RECORDED_WALKER_PLUS1: u32 = 0;

fn walker_id(state: &GameState) -> ObjectId {
    *state
        .battlefield
        .iter()
        .find(|id| {
            let object = &state.objects[id];
            object.name == "Wildgrowth Walker" && object.controller == P0
        })
        .expect("Wildgrowth Walker is on P0's battlefield")
}

fn walker_trigger_pending(state: &GameState) -> bool {
    let walker = walker_id(state);
    state.stack.iter().any(|entry| entry.source_id == walker)
        || state
            .deferred_triggers
            .iter()
            .any(|deferred| deferred.pending.source_id == walker)
}

/// F1 (CR 701.44b + CR 603.10 + CR 702.26b + CR 702.26d): the released
/// writer's recording of Reality Ripple phasing out the exploring
/// Branchwalker replays on this head through the production loader, and its
/// resolving pass reproduces the recorded trigger state: the Forest goes to
/// hand, and Wildgrowth Walker does not trigger off the phased-out explorer.
#[test]
fn released_v0_146_phased_out_branchwalker_recording_replays_without_a_walker_trigger() {
    let log: ReplayLog =
        serde_json::from_slice(PHASED_OUT_FIXTURE).expect("decode the released recording");
    assert_eq!(log.format_version, Some(11), "the released writer's format");
    let db = Arc::new(
        CardDatabase::from_integration_fixture().expect("load the integration card database"),
    );
    let mut player = ReplayPlayer::load(log, Some(&db), &ComboTable::default())
        .expect("the production loader accepts the released recording");
    assert_eq!(player.len(), PHASED_OUT_TOTAL_ACTIONS);
    let ripple = player
        .action_at_for_viewer(RIPPLE_CAST_SEQ, None)
        .expect("the recording holds P1's Reality Ripple cast");
    assert_eq!(ripple.actor, PlayerId(1));
    assert!(matches!(ripple.action, GameAction::CastSpell { .. }));

    // Reach: before the resolving pass, Branchwalker is phased out on the
    // battlefield with its ETB trigger the only stack entry.
    let before = player
        .seek(PHASED_OUT_EXPLORE_SEQ)
        .unwrap_or_else(|error| panic!("the prefix replays: {error:?}"));
    let branchwalker = &before.objects[&PHASED_OUT_BRANCHWALKER];
    assert_eq!(branchwalker.name, "Merfolk Branchwalker");
    assert_eq!(branchwalker.zone, Zone::Battlefield);
    assert!(
        branchwalker.is_phased_out(),
        "reach: Reality Ripple resolved"
    );
    assert_eq!(before.stack.len(), 1);
    assert_eq!(before.stack[0].source_id, PHASED_OUT_BRANCHWALKER);
    assert_eq!(walker_plus1(before), RECORDED_WALKER_PLUS1);
    assert_eq!(
        [before.players[0].life, before.players[1].life],
        RECORDED_LIFE
    );
    assert_eq!(before.objects[&REVEALED_FOREST].name, "Forest");
    assert_eq!(before.objects[&REVEALED_FOREST].zone, Zone::Library);

    // DISCRIMINATING: the resolving pass replays and queues no Walker trigger.
    let after = player
        .seek(PHASED_OUT_EXPLORE_SEQ + 1)
        .unwrap_or_else(|error| panic!("the resolving pass replays: {error:?}"));
    assert_eq!(after.objects[&REVEALED_FOREST].zone, Zone::Hand);
    assert!(after.players[0].hand.contains(&REVEALED_FOREST));
    assert!(
        !walker_trigger_pending(after),
        "no Wildgrowth Walker trigger off the phased-out explorer"
    );
    assert_eq!(walker_plus1(after), RECORDED_WALKER_PLUS1);
    assert_eq!(
        [after.players[0].life, after.players[1].life],
        RECORDED_LIFE
    );

    let end = player
        .seek(PHASED_OUT_TOTAL_ACTIONS)
        .unwrap_or_else(|error| panic!("the whole recording replays: {error:?}"));
    assert_eq!(walker_plus1(end), RECORDED_WALKER_PLUS1);
    assert_eq!([end.players[0].life, end.players[1].life], RECORDED_LIFE);
    assert!(end.stack.is_empty());
}

// ---------------------------------------------------------------------------
// F2 of #12201's round-3 review: saves written by the released v0.146.0 writer
// while Twists and Turns' explore waited behind its scry.
// ---------------------------------------------------------------------------

/// Saved by the released v0.146.0 writer (`PersistedGameState::capture`) at
/// the Twists and Turns scry prompt after Unsummon returned Branchwalker to
/// P0's hand. Full record in `tests/fixtures/legacy_saves/v0_146_0.provenance`.
const UNSUMMONED_SAVE: &[u8] =
    include_bytes!("../fixtures/legacy_saves/v0_146_0/twists_scry_unsummoned_branchwalker.json.gz");
/// The same board without Unsummon: Branchwalker is still on the battlefield.
const ON_BATTLEFIELD_SAVE: &[u8] = include_bytes!(
    "../fixtures/legacy_saves/v0_146_0/twists_scry_branchwalker_on_battlefield.json.gz"
);
/// The same board where P0 answered the ETB trigger with Ephemerate on
/// Branchwalker: the returned Branchwalker's own trigger explored first (the
/// Forest went to hand), and the save is at the old trigger's scry, Grizzly
/// Bears on top.
const EPHEMERATED_SAVE: &[u8] = include_bytes!(
    "../fixtures/legacy_saves/v0_146_0/twists_scry_ephemerated_branchwalker.json.gz"
);

fn decode_save(fixture: &[u8]) -> PersistedGameState {
    serde_json::from_reader(flate2::read::GzDecoder::new(fixture))
        .expect("decode the released save")
}

fn named(state: &GameState, name: &str) -> ObjectId {
    let mut ids = state
        .objects
        .iter()
        .filter(|(_, object)| object.name == name)
        .map(|(id, _)| *id);
    let id = ids
        .next()
        .unwrap_or_else(|| panic!("{name} is in the save"));
    assert!(ids.next().is_none(), "one {name} in the save");
    id
}

/// The parked replacement chain's explore link: an `Effect::Explore` naming
/// `explorer` by id only (no keyed pin), produced by a replacement.
fn assert_legacy_explore_link(state: &GameState, explorer: ObjectId) {
    let frame = state
        .resolution_stack
        .active_ability_continuation()
        .expect("the explore waits in an ability continuation");
    let link = &frame.pending.chain;
    assert!(matches!(link.effect, Effect::Explore), "{:?}", link.effect);
    assert_eq!(link.targets, vec![TargetRef::Object(explorer)]);
    assert!(
        link.target_incarnations
            .iter()
            .all(|pin| pin.incarnation == LEGACY_INCARNATION),
        "the old writer recorded no keyed explorer pin: {:?}",
        link.target_incarnations
    );
    assert!(!link.replacement_applied.is_empty());
}

/// F2 (CR 701.44c + CR 400.7): a v0.146.0 save paused at Twists and Turns'
/// scry, with Branchwalker returned to hand by Unsummon, names its explorer by
/// object id only. That object left the battlefield, so which incarnation
/// explores cannot be recovered; restore refuses the save with a typed
/// compatibility error instead of silently losing the explore.
#[test]
fn released_v0_146_save_with_an_unbound_explore_behind_a_scry_is_refused() {
    let saved = decode_save(UNSUMMONED_SAVE);
    let PersistedGameState::Trusted(envelope) = &saved else {
        panic!("the released writer exported a trusted save");
    };
    let recorded = envelope.as_ref().clone().into_game_state();
    let branchwalker = named(&recorded, "Merfolk Branchwalker");
    let forest = named(&recorded, "Forest");
    let WaitingFor::ScryChoice { player, cards } = &recorded.waiting_for else {
        panic!("saved at the scry prompt, got {:?}", recorded.waiting_for);
    };
    assert_eq!((*player, cards.clone()), (P0, vec![forest]));
    assert_eq!(
        recorded.objects[&branchwalker].zone,
        Zone::Hand,
        "reach: bounced"
    );
    assert_eq!(recorded.library_of(P0).front(), Some(&forest));
    assert_legacy_explore_link(&recorded, branchwalker);

    let raw = serde_json::from_slice::<PersistedGameState>(
        &serde_json::to_vec(&PersistedGameState::Raw(Box::new(recorded.clone())))
            .expect("encode the raw save"),
    )
    .expect("decode the raw save");
    for saved in [saved, raw] {
        let Err(error) = saved.into_game_state() else {
            panic!("restore accepted a save whose explore cannot be completed");
        };
        assert!(
            matches!(
                error,
                PersistedRestoreError::LegacyExploreIdentityNotRestorable
            ),
            "{error:?}"
        );
        assert!(
            error
                .to_string()
                .starts_with("RESTORE_INCOMPATIBLE_EXPLORE_IDENTITY:"),
            "{error}"
        );
    }
}

/// F2 paired positive: the same save without Unsummon, Branchwalker still on
/// the battlefield, restores; answering the scry (Forest kept on top) lets the
/// live Branchwalker explore, and the Forest goes to P0's hand.
#[test]
fn released_v0_146_save_with_its_explorer_on_the_battlefield_resumes() {
    let saved = decode_save(ON_BATTLEFIELD_SAVE);
    let restored = saved
        .into_game_state()
        .unwrap_or_else(|error| panic!("the save restores: {error}"));
    let branchwalker = named(&restored, "Merfolk Branchwalker");
    let forest = named(&restored, "Forest");
    assert_eq!(restored.objects[&branchwalker].zone, Zone::Battlefield);
    assert_legacy_explore_link(&restored, branchwalker);
    let explorer = ObjectIncarnationRef::from_object(&restored.objects[&branchwalker]);

    let mut runner = GameRunner::from_state(restored);
    let mut events = runner
        .act(GameAction::SelectCards {
            cards: vec![forest],
        })
        .expect("the scry answer is accepted")
        .events;
    for _ in 0..8 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("pass priority")
                .events,
        );
    }
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().objects[&forest].zone, Zone::Hand);
    assert!(runner.state().players[0].hand.contains(&forest));
    let explored: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::Explored {
                explorer: Some(snapshot),
                revealed,
            } => Some((snapshot.identity, *revealed)),
            _ => None,
        })
        .collect();
    assert_eq!(explored, vec![(explorer, Some(ExploredCard::Land))]);
    assert_eq!(
        runner.state().objects[&branchwalker]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        0
    );
}

/// B1 of the round-4 review (CR 400.7 + CR 701.44c): a v0.146.0 save paused at
/// Twists and Turns' scry for Branchwalker's first ETB trigger, after
/// Ephemerate ("Exile target creature you control, then return it to the
/// battlefield under its owner's control.") flickered Branchwalker and the
/// returned Branchwalker's own trigger already explored. The rules explorer is
/// the departed incarnation that put the old trigger on the stack, whose last
/// known information explores; the returned Branchwalker is a new object and
/// gets no counter. The parked link names only the object id, and the live
/// object at that id is the returned one, so the save cannot say which
/// incarnation the replacement saw. Its battlefield departure this turn is
/// recorded (`zone_changes_this_turn`), unlike in the save whose Branchwalker
/// never left; restore refuses it with the typed compatibility error instead of
/// binding the live object. Full record in
/// `tests/fixtures/legacy_saves/v0_146_0.provenance`.
#[test]
fn released_v0_146_save_with_a_flickered_explorer_behind_a_scry_is_refused() {
    let saved = decode_save(EPHEMERATED_SAVE);
    let PersistedGameState::Trusted(envelope) = &saved else {
        panic!("the released writer exported a trusted save");
    };
    let recorded = envelope.as_ref().clone().into_game_state();
    let branchwalker = named(&recorded, "Merfolk Branchwalker");
    let forest = named(&recorded, "Forest");
    let bears = named(&recorded, "Grizzly Bears");
    let WaitingFor::ScryChoice { player, cards } = &recorded.waiting_for else {
        panic!("saved at the scry prompt, got {:?}", recorded.waiting_for);
    };
    assert_eq!((*player, cards.clone()), (P0, vec![bears]));
    assert_eq!(recorded.library_of(P0).front(), Some(&bears));
    assert_eq!(
        recorded.objects[&forest].zone,
        Zone::Hand,
        "reach: the returned Branchwalker's trigger explored first"
    );
    // Reach: the returned Branchwalker is on the battlefield as a newer
    // incarnation than the one whose trigger is resolving.
    let live = &recorded.objects[&branchwalker];
    assert_eq!(live.zone, Zone::Battlefield);
    let resolving = recorded
        .resolving_stack_entry
        .as_ref()
        .and_then(|entry| entry.ability())
        .expect("the old trigger is resolving");
    assert_eq!(resolving.source_id, branchwalker);
    assert_eq!(resolving.source_incarnation, Some(2));
    assert_eq!(live.incarnation, 4);
    assert!(
        recorded.zone_changes_this_turn.iter().any(|change| {
            change.object_id == branchwalker && change.from_zone == Some(Zone::Battlefield)
        }),
        "reach: the flicker is recorded"
    );
    assert_legacy_explore_link(&recorded, branchwalker);

    let raw = serde_json::from_slice::<PersistedGameState>(
        &serde_json::to_vec(&PersistedGameState::Raw(Box::new(recorded.clone())))
            .expect("encode the raw save"),
    )
    .expect("decode the raw save");
    for saved in [saved, raw] {
        let Err(error) = saved.into_game_state() else {
            panic!("restore accepted a save whose explore would bind the returned Branchwalker");
        };
        assert!(
            matches!(
                error,
                PersistedRestoreError::LegacyExploreIdentityNotRestorable
            ),
            "{error:?}"
        );
        assert!(
            error
                .to_string()
                .starts_with("RESTORE_INCOMPATIBLE_EXPLORE_IDENTITY:"),
            "{error}"
        );
    }
}

/// The flicker-then-retrigger line: Branchwalker's first explore completed (the
/// first Forest went to hand); later that turn P0 cast Ephemerate on
/// Branchwalker, and the save is at Twists and Turns' scry for the returned
/// Branchwalker's new ETB trigger, a second Forest on top.
const RETRIGGERED_SAVE: &[u8] = include_bytes!(
    "../fixtures/legacy_saves/v0_146_0/twists_scry_ephemerated_branchwalker_retriggered.json.gz"
);

/// Round-4 implementation review r2 (CR 400.7 + CR 701.44c): a v0.146.0 save
/// whose Branchwalker was flickered by Ephemerate ("Exile target creature you
/// control, then return it to the battlefield under its owner's control.")
/// after its first explore completed, paused at Twists and Turns' scry for the
/// returned Branchwalker's new ETB trigger. The parked link names only the
/// object id and the flicker is in this turn's ledger, but the resolving
/// trigger was put on the stack by the returned Branchwalker itself: its
/// stamped source incarnation is the live one, so the live object is the
/// explorer. Restore accepts the save (trusted and raw); answering the scry
/// lets the returned Branchwalker explore, and the second Forest goes to P0's
/// hand. Full record in `tests/fixtures/legacy_saves/v0_146_0.provenance`.
#[test]
fn released_v0_146_save_with_a_flickered_explorer_whose_own_new_trigger_explores_resumes() {
    let saved = decode_save(RETRIGGERED_SAVE);
    let PersistedGameState::Trusted(envelope) = &saved else {
        panic!("the released writer exported a trusted save");
    };
    let recorded = envelope.as_ref().clone().into_game_state();
    let branchwalker = named(&recorded, "Merfolk Branchwalker");
    let WaitingFor::ScryChoice { player, cards } = &recorded.waiting_for else {
        panic!("saved at the scry prompt, got {:?}", recorded.waiting_for);
    };
    assert_eq!(*player, P0);
    let [second_forest] = cards.as_slice() else {
        panic!("the scry shows one card: {cards:?}");
    };
    let second_forest = *second_forest;
    assert_eq!(recorded.objects[&second_forest].name, "Forest");
    assert_eq!(recorded.library_of(P0).front(), Some(&second_forest));
    let forests_in_hand = |state: &GameState| {
        state.players[0]
            .hand
            .iter()
            .filter(|id| state.objects[*id].name == "Forest")
            .copied()
            .collect::<Vec<_>>()
    };
    let first_forest = forests_in_hand(&recorded);
    assert_eq!(
        first_forest.len(),
        1,
        "reach: the first explore completed before the flicker"
    );
    // Reach: the returned Branchwalker is live, the flicker is in the ledger
    // (the refusal's ledger arm is reached), and the resolving trigger was put
    // on the stack by the returned incarnation.
    let live = &recorded.objects[&branchwalker];
    assert_eq!(live.zone, Zone::Battlefield);
    assert!(
        recorded.zone_changes_this_turn.iter().any(|change| {
            change.object_id == branchwalker && change.from_zone == Some(Zone::Battlefield)
        }),
        "reach: the flicker is recorded"
    );
    let resolving = recorded
        .resolving_stack_entry
        .as_ref()
        .and_then(|entry| entry.ability())
        .expect("the new trigger is resolving");
    assert_eq!(resolving.source_id, branchwalker);
    assert_eq!(resolving.source_incarnation, Some(live.incarnation));
    assert!(recorded.stack.is_empty(), "no older trigger waits");
    assert_legacy_explore_link(&recorded, branchwalker);
    let explorer = ObjectIncarnationRef::from_object(live);

    let raw = serde_json::from_slice::<PersistedGameState>(
        &serde_json::to_vec(&PersistedGameState::Raw(Box::new(recorded.clone())))
            .expect("encode the raw save"),
    )
    .expect("decode the raw save");
    for saved in [saved, raw] {
        let restored = saved.into_game_state().unwrap_or_else(|error| {
            panic!(
                "restore refused a save whose resolving trigger names the live explorer: {error}"
            )
        });
        let mut runner = GameRunner::from_state(restored);
        let mut events = runner
            .act(GameAction::SelectCards {
                cards: vec![second_forest],
            })
            .expect("the scry answer is accepted")
            .events;
        for _ in 0..8 {
            if runner.state().stack.is_empty()
                && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            {
                break;
            }
            events.extend(
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority")
                    .events,
            );
        }
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(runner.state().objects[&second_forest].zone, Zone::Hand);
        let mut expected_hand = vec![first_forest[0], second_forest];
        expected_hand.sort();
        let mut forests = forests_in_hand(runner.state());
        forests.sort();
        assert_eq!(forests, expected_hand);
        let explored: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::Explored {
                    explorer: Some(snapshot),
                    revealed,
                } => Some((snapshot.identity, *revealed)),
                _ => None,
            })
            .collect();
        assert_eq!(explored, vec![(explorer, Some(ExploredCard::Land))]);
        assert_eq!(
            runner.state().objects[&branchwalker]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            0
        );
    }
}
