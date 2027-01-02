//! CR 733.2c: an accepted object-growth take performs its period. Every row runs on the REAL
//! 4-player `sprout_witherbloom_realistic_lands_4p` dump through the production restore chokepoint
//! and the public `apply()` boundary.

use engine::analysis::decision_template::IterationCount;
use engine::analysis::loop_check::ShortcutResponse;
use engine::game::engine::apply;
use engine::game::perf_counters::cast_undo_record_snapshot;
use engine::game::scenario::GameRunner;
use engine::types::actions::GameAction;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::player::PlayerId;

use super::sprout_inalla_realistic_offer::{drive_sprout_cast, load_realistic_dump};

const P0: PlayerId = PlayerId(0);
/// Sprout Swarm in P0's hand in the realistic 4p dump.
const SPROUT: ObjectId = ObjectId(405);

/// P0's battlefield Saprolings.
fn saprolings(state: &GameState) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|o| o.controller == P0 && o.name == "Saproling Token")
        })
        .count()
}

/// CR 733.2c: the take performed `n` cycles of one Saproling each.
fn assert_performed(state: &GameState, offered: usize, n: u32) {
    assert_eq!(
        saprolings(state),
        offered + n as usize,
        "the take performs its {n} cycles"
    );
}

/// The realistic board driven to its CR 733.2a offer by one real buyback+convoke recast.
fn offer_state() -> GameState {
    let outcome = drive_sprout_cast(load_realistic_dump());
    let state = outcome.state().clone();
    assert!(
        matches!(state.waiting_for, WaitingFor::LoopShortcut { proposer, .. } if proposer == P0),
        "reach-guard: the live recast must surface P0's CR 733.2a offer, got {:?}",
        state.waiting_for
    );
    state
}

/// Proposer declares `Fixed(n)`; every living opponent accepts (APNAP).
fn declare_and_accept_all(state: &mut GameState, proposer: PlayerId, n: u32) {
    apply(
        state,
        proposer,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(n),
            template: None,
        },
    )
    .expect("the proposer declares the object-growth shortcut");
    while let WaitingFor::RespondToShortcut { player, .. } = state.waiting_for.clone() {
        apply(
            state,
            player,
            GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            },
        )
        .expect("each living opponent accepts");
    }
}

/// CR 733.2a + CR 734.1: a confirmed take's drive installs no per-cast reversal, so the cast-undo
/// work an accept records is flat in N; a live cast after the take records again.
#[test]
fn confirmed_take_cast_undo_work_is_flat_in_n() {
    let before_offer = cast_undo_record_snapshot();
    let state = offer_state();
    assert!(
        cast_undo_record_snapshot().since(before_offer).values > 0,
        "reach-guard: the live convoke recast records cast-undo values on this board"
    );
    let offered = saprolings(&state);
    let take = |n: u32| {
        let mut taken = state.clone();
        let before = cast_undo_record_snapshot();
        declare_and_accept_all(&mut taken, P0, n);
        let work = cast_undo_record_snapshot().since(before).values;
        assert_performed(&taken, offered, n);
        (taken, work)
    };
    let (_, at_1) = take(1);
    let (state, at_2) = take(2);
    assert_eq!(
        at_1, at_2,
        "the drive's cycles record no cast inverse, so accept-time cast-undo work is flat in N"
    );
    let wire = serde_json::to_value(&state).expect("the taken state serializes");
    assert!(
        wire.get("spell_cast_reversal").is_none(),
        "no cast reversal survives the take"
    );

    let fodder = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|o| o.controller == P0 && o.name == "Saproling Token" && !o.tapped)
        })
        .min()
        .expect("reach-guard: an untapped P0 Saproling remains to convoke the recast");
    let mut runner = GameRunner::from_state(state);
    let before_recast = cast_undo_record_snapshot();
    runner
        .cast(SPROUT)
        .accept_optional()
        .convoke_with(&[fodder])
        .commit();
    assert!(
        cast_undo_record_snapshot().since(before_recast).values > 0,
        "the take's scope ends with its drive: a live cast afterwards records its cast inverse"
    );
}
