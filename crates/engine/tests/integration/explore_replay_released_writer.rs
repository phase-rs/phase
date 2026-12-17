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
use engine::game::object_reads::Reader;
use engine::game::replay::{ReplayError, ReplayPlayer};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::player::PlayerId;
use engine::types::replay::ReplayLog;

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
        .action_at(PREFIX)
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
