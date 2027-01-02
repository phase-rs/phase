//! CR 733.2c: once the last player accepts a shortcut, its repetitions are owed. A save written by
//! v0.143.0 between the accept and the next step holds them in `pending_unbounded_materialization`
//! and `pending_materialization_count`, which this build cannot perform, so both persisted forms
//! refuse such a save, and a save that owes nothing still restores. v0.143.0 performed a take
//! only for a player still in the game and kept the keys after its controller conceded
//! (CR 104.3a), so a save whose keys belong only to players in `eliminated_players` owes nothing.
//!
//! The fixtures under `fixtures/legacy_saves/v0_143_0/` are what v0.143.0 wrote (see
//! `v0_143_0.provenance`): P0 controls Witherbloom, the Balancer ("Instant and sorcery spells you
//! cast have affinity for creatures.") and loops Sprout Swarm ("Create a 1/1 green Saproling
//! creature token."), declaring 200 repetitions that P1, P2 and P3 accept.

use engine::analysis::resource::ResourceAxis;
use engine::types::game_state::{
    GameState, PersistedGameState, WaitingFor, LEGACY_PENDING_SHORTCUT_TAKE_RESTORE_ERROR,
};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use serde_json::{json, Value};

const P0: PlayerId = PlayerId(0);
const STASH: &str = "pending_unbounded_materialization";
const COUNT: &str = "pending_materialization_count";

fn gunzip_fixture(gz: &[u8]) -> Value {
    use std::io::Read;
    let mut json = String::new();
    flate2::read::GzDecoder::new(gz)
        .read_to_string(&mut json)
        .expect("fixture .json.gz must inflate to UTF-8 JSON");
    serde_json::from_str(&json).expect("fixture is JSON")
}

fn take_pending() -> Value {
    gunzip_fixture(include_bytes!(
        "../fixtures/legacy_saves/v0_143_0/sprout_swarm_take_pending.json.gz"
    ))
}

fn conceded_after_take() -> Value {
    gunzip_fixture(include_bytes!(
        "../fixtures/legacy_saves/v0_143_0/conceded_after_take.json.gz"
    ))
}

fn after_collapse() -> Value {
    gunzip_fixture(include_bytes!(
        "../fixtures/legacy_saves/v0_143_0/sprout_swarm_after_collapse.json.gz"
    ))
}

fn restore(value: Value) -> Result<GameState, String> {
    serde_json::from_value::<PersistedGameState>(value)
        .map_err(|error| error.to_string())?
        .into_game_state()
        .map_err(|error| format!("{error:?}"))
}

fn assert_refused(value: Value, leg: &str) {
    let error = restore(value).expect_err(leg);
    assert!(
        error.contains(LEGACY_PENDING_SHORTCUT_TAKE_RESTORE_ERROR),
        "{leg}: {error}"
    );
}

fn saprolings(state: &GameState) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| {
            state.objects.get(id).is_some_and(|object| {
                object.controller == P0
                    && object.card_types.subtypes.iter().any(|s| s == "Saproling")
            })
        })
        .count()
}

fn assert_restores_at_p0_priority(value: Value, leg: &str) -> GameState {
    let state = restore(value).unwrap_or_else(|error| panic!("{leg}: {error}"));
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
        "{leg}: {:?}",
        state.waiting_for
    );
    state
}

#[test]
fn a_released_save_owing_an_accepted_take_is_refused_raw_and_trusted() {
    let envelope = take_pending();
    let state = &envelope["state"];
    assert_eq!(state["resolution_state_version"], json!(25));
    assert_eq!(state[COUNT], json!({ "0": 200 }));
    let owed = state[STASH]["0"].as_array().expect("P0 owes growth");
    assert_eq!(owed.len(), 1);
    assert!(owed[0].get("Tokens").is_some(), "{owed:?}");
    assert_eq!(state["waiting_for"]["type"], json!("Priority"));
    assert!(
        state["objects"]
            .as_object()
            .unwrap()
            .values()
            .any(|object| {
                object["name"] == json!("Witherbloom, the Balancer")
                    && object["zone"] == json!("Battlefield")
            }),
        "reach: the loop's board is in the save"
    );

    assert_refused(state.clone(), "raw");
    assert_refused(envelope, "trusted envelope");
}

#[test]
fn either_owed_key_alone_refuses_and_an_empty_debt_restores() {
    let state = take_pending()["state"].clone();
    let with = |edit: &dyn Fn(&mut serde_json::Map<String, Value>)| {
        let mut state = state.clone();
        edit(state.as_object_mut().unwrap());
        state
    };

    assert_refused(
        with(&|s| {
            s.remove(STASH);
        }),
        "the count alone",
    );
    assert_refused(
        with(&|s| {
            s.remove(COUNT);
        }),
        "the growth alone",
    );

    let restored = assert_restores_at_p0_priority(
        with(&|s| {
            s.remove(STASH);
            s.remove(COUNT);
        }),
        "both removed",
    );
    assert!(
        restored
            .unbounded_resources
            .get(&P0)
            .is_some_and(|axes| axes.contains(&ResourceAxis::TokensCreated)),
        "the loop's unbounded marks are not what refuses"
    );
    assert_restores_at_p0_priority(
        with(&|s| {
            s.insert(STASH.into(), json!({}));
            s.insert(COUNT.into(), json!({}));
        }),
        "both empty",
    );
    assert_restores_at_p0_priority(
        with(&|s| {
            s.insert(STASH.into(), Value::Null);
            s.insert(COUNT.into(), Value::Null);
        }),
        "both null",
    );
}

/// 209 = the 9 Saprolings P0 had at the accept + one per accepted repetition.
#[test]
fn a_released_save_after_the_collapse_still_restores() {
    let envelope = after_collapse();
    let state = envelope["state"].clone();
    assert_eq!(state["resolution_state_version"], json!(25));
    assert!(state.get(STASH).is_none() && state.get(COUNT).is_none());

    for (leg, value) in [("raw", state), ("trusted envelope", envelope)] {
        let restored = assert_restores_at_p0_priority(value, leg);
        assert_eq!(restored.phase, Phase::BeginCombat, "{leg}");
        assert_eq!(saprolings(&restored), 209, "{leg}");
    }
}

/// CR 800.4a + CR 800.4b: P0's Saprolings left the game with P0, and none of the 200 owed can
/// be created.
fn assert_conceded_save_restores(value: Value, leg: &str) {
    let state = value.get("state").unwrap_or(&value);
    assert_eq!(state["eliminated_players"], json!([0]), "{leg}");
    assert_eq!(state[COUNT], json!({ "0": 200 }), "{leg}");
    assert_eq!(state[STASH]["0"].as_array().map(Vec::len), Some(1), "{leg}");

    let restored = restore(value).unwrap_or_else(|error| panic!("{leg}: {error}"));
    assert_eq!(restored.eliminated_players, vec![P0], "{leg}");
    assert!(
        matches!(restored.waiting_for, WaitingFor::Priority { player } if player == PlayerId(1)),
        "{leg}: {:?}",
        restored.waiting_for
    );
    assert_eq!(saprolings(&restored), 0, "{leg}");
}

#[test]
fn a_released_save_whose_take_controller_conceded_restores_raw() {
    assert_conceded_save_restores(conceded_after_take()["state"].clone(), "raw");
}

#[test]
fn a_released_save_whose_take_controller_conceded_restores_trusted() {
    assert_conceded_save_restores(conceded_after_take(), "trusted envelope");
}

#[test]
fn the_conceded_save_with_its_controller_still_in_the_game_is_refused() {
    let mut state = conceded_after_take()["state"].clone();
    assert_eq!(state[COUNT], json!({ "0": 200 }));
    state["eliminated_players"] = json!([]);
    assert_refused(state, "the controller still in the game");
}

#[test]
fn a_save_owing_a_player_in_the_game_is_refused_after_another_seat_left() {
    let mut state = take_pending()["state"].clone();
    state["eliminated_players"] = json!([1]);
    assert_refused(state, "P1 left, P0 still owed");
}

#[test]
fn a_save_owing_a_player_in_the_game_is_refused_beside_a_departed_controller() {
    let mut state = conceded_after_take()["state"].clone();
    for key in [STASH, COUNT] {
        state[key]["1"] = state[key]["0"].clone();
    }
    assert_refused(state, "P0 left, P1 still owed");
}
