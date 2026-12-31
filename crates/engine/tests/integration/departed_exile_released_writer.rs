//! Recordings in which a player leaves a game that goes on, written by released engines and read
//! through the production loader [`ReplayPlayer::load`].
//!
//! Those engines put the departing player's cards into exile and left them there. Since replay
//! format `DEPARTED_OWNED_OBJECTS_FORMAT_VERSION` they leave the game (CR 800.4a, CR 400.11). An
//! older recording is replayed under the rule it was made with.
//!
//! Beside each recording lies what the engine that wrote it showed at some of its steps
//! (`*.observed.json`): the exiled cards, where every card of a departed player was, the life totals
//! and the open prompt with its legal targets. The tests compare with that, not with a state of this
//! engine.
//!
//! - v0.153.0 (format 22), Riftsweeper: "When this creature enters, choose target face-up exiled
//!   card. Its owner shuffles it into their library." P1 concedes, and P0's Riftsweeper then offers
//!   P1's cards.
//! - v0.153.0, a staged payment: Ripples of Undeath, "… Then you may pay {1} and 3 life. If you do,
//!   put a card from among those cards into your hand." P0 pays {1} with Blood Pet ("Sacrifice this
//!   creature: Add {B}.") while P3 has two Leylines of the Void, and is asked which exiles it. P1
//!   and then P2 concede at that question.
//! - v0.65.0 (format 3), Resolve All: a Lightning Bolt that kills P1 resolves inside a recorded
//!   Resolve All boundary. v0.65.0 is the only release whose app wrote such boundaries. This
//!   engine replays the recording up to the last consent and refuses that one, so it never reaches
//!   the boundary.
//!
//! How the files were produced is recorded in `tests/fixtures/departed_exile_v0_153_v22.provenance`
//! and `tests/fixtures/departed_exile_v0_65_v3.provenance`. Never regenerate them.

use std::sync::Arc;

use engine::database::{CardDatabase, ComboTable};
use engine::game::engine::apply;
use engine::game::replay::{ReplayError, ReplayPlayer};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{
    DepartedOwnedObjectsRules, GameState, PersistedGameState, WaitingFor,
};
use engine::types::player::PlayerId;
use engine::types::replay::{
    ReplayLog, DEPARTED_OWNED_OBJECTS_FORMAT_VERSION, REPLAY_FORMAT_VERSION,
};
use serde_json::{json, Value};

const RIFTSWEEPER: &str = include_str!("../fixtures/departed_exile_v0_153_v22_riftsweeper.json");
const RIFTSWEEPER_OBSERVED: &str =
    include_str!("../fixtures/departed_exile_v0_153_v22_riftsweeper.observed.json");
const STAGED_PAYMENT: &str =
    include_str!("../fixtures/departed_exile_v0_153_v22_staged_payment.json");
const STAGED_PAYMENT_OBSERVED: &str =
    include_str!("../fixtures/departed_exile_v0_153_v22_staged_payment.observed.json");
const RESOLVE_ALL: &str = include_str!("../fixtures/departed_exile_v0_65_v3_resolve_all.json");
const RESOLVE_ALL_OBSERVED: &str =
    include_str!("../fixtures/departed_exile_v0_65_v3_resolve_all.observed.json");

const P2: PlayerId = PlayerId(2);

fn released(recording: &str, format_version: u32) -> ReplayLog {
    let log: ReplayLog = serde_json::from_str(recording).expect("decode the released recording");
    assert_eq!(
        log.format_version,
        Some(format_version),
        "the released writer's format"
    );
    assert!(format_version < DEPARTED_OWNED_OBJECTS_FORMAT_VERSION);
    log
}

fn play(log: ReplayLog) -> ReplayPlayer {
    let db = Arc::new(
        CardDatabase::from_integration_fixture().expect("load the integration card database"),
    );
    ReplayPlayer::load(log, Some(&db), &ComboTable::default())
        .expect("the production loader accepts the recording")
}

/// What `state` shows, member by member as the released writer noted it.
fn shown(state: &GameState, noted: &Value) -> Value {
    let mut exile: Vec<_> = state
        .exile
        .iter()
        .map(|id| (id.0, &state.objects[id].name, state.objects[id].owner.0))
        .collect();
    exile.sort();
    let mut departed: Vec<_> = state
        .objects
        .values()
        .filter(|object| state.players[usize::from(object.owner.0)].is_eliminated)
        .map(|object| (object.id.0, &object.name, format!("{:?}", object.zone)))
        .collect();
    departed.sort();
    let legal_targets: Vec<Value> = match &state.waiting_for {
        WaitingFor::TriggerTargetSelection { selection, .. } => selection
            .current_legal_targets
            .iter()
            .map(|target| match target {
                TargetRef::Object(id) => json!(id.0),
                TargetRef::Player(player) => json!({ "player": player.0 }),
            })
            .collect(),
        _ => Vec::new(),
    };
    json!({
        "after_actions": noted["after_actions"],
        "prompt": state.waiting_for.variant_name(),
        "prompt_player": state.waiting_for.acting_player().map(|player| player.0),
        "exile": exile,
        "objects_of_departed_players": departed,
        "life": state.players.iter().map(|player| player.life).collect::<Vec<_>>(),
        "legal_targets": legal_targets,
        "staged_payment": state.payment_transaction.is_some(),
    })
}

fn after_actions(noted: &Value) -> u32 {
    noted["after_actions"]
        .as_u64()
        .and_then(|count| u32::try_from(count).ok())
        .expect("each note names its step")
}

/// Seeks to each step and compares it with the released writer's note.
fn assert_replays_as_noted(player: &mut ReplayPlayer, observed: &Value, steps: &[&str]) {
    for step in steps {
        let noted = &observed[step];
        let state = player
            .seek(after_actions(noted))
            .unwrap_or_else(|error| panic!("{step}: {error}"));
        assert_eq!(&shown(state, noted), noted, "{step}");
    }
}

/// CR 603.3d: Riftsweeper's trigger offers the departed player's exiled cards, as it did when the
/// game was recorded, and the chosen Dragon ends in their library.
#[test]
fn riftsweeper_offers_the_departed_players_cards_as_v0_153_did() {
    let observed: Value = serde_json::from_str(RIFTSWEEPER_OBSERVED).expect("decode the notes");
    let dragon = &observed["dragon"];
    let offered = observed["riftsweeper_prompt"]["legal_targets"]
        .as_array()
        .expect("the targets v0.153.0 offered");
    assert!(offered.contains(dragon), "reach: v0.153.0 offered it");

    let mut player = play(released(RIFTSWEEPER, 22));
    let steps = ["after_concession", "riftsweeper_prompt", "end"];
    assert_replays_as_noted(&mut player, &observed, &steps);
    // Going back and forth doesn't change it.
    assert_replays_as_noted(&mut player, &observed, &["after_concession", "end"]);
}

/// The recording tells the two rules apart: if it claimed the current format, P1's cards would be
/// gone after the concession, and the recorded target couldn't be chosen.
#[test]
fn the_same_actions_part_from_v0_153_under_the_current_format() {
    let observed: Value = serde_json::from_str(RIFTSWEEPER_OBSERVED).expect("decode the notes");
    let mut log = released(RIFTSWEEPER, 22);
    log.format_version = Some(REPLAY_FORMAT_VERSION);
    let mut player = play(log);
    let noted = &observed["after_concession"];
    let state = player
        .seek(after_actions(noted))
        .expect("the concession replays");
    let shown = shown(state, noted);
    assert_eq!(shown["exile"], json!([]));
    assert_eq!(shown["objects_of_departed_players"], json!([]));
    let end = after_actions(&observed["end"]);
    assert!(matches!(player.seek(end), Err(ReplayError::Desync { .. })));
}

/// The Bolt killed P1 while v0.65.0 consumed the Ready latch of a recorded Resolve All. This engine
/// has no such latch. It asks P1 and then P2, as v0.65.0 did, with the Bolt on the stack and P1 in the
/// game, and refuses P2's consent, where the two part: nothing is shown that v0.65.0 didn't show.
#[test]
fn a_released_resolve_all_replays_as_noted_and_stops_at_the_last_consent() {
    let observed: Value = serde_json::from_str(RESOLVE_ALL_OBSERVED).expect("decode the notes");
    let log = released(RESOLVE_ALL, 3);
    let [boundary] = log.resolve_all_boundaries.as_slice() else {
        panic!("reach: one boundary");
    };
    assert_eq!(
        boundary.after_action_count,
        after_actions(&observed["ready"]),
        "reach: v0.65.0 resolved the Bolt after the last consent"
    );
    assert_eq!(observed["ready"]["prompt"], "ResolveAllReady", "reach");
    assert_eq!(
        observed["after_boundary"]["life"],
        json!([3, 0, 3]),
        "reach"
    );

    let mut player = play(log);
    for step in ["asked", "first_consent"] {
        let noted = &observed[step];
        let state = player
            .seek(after_actions(noted))
            .unwrap_or_else(|error| panic!("{step}: {error}"));
        assert_eq!(state.stack.len(), 1, "{step}: the Bolt has not resolved");
        let shown = shown(state, noted);
        for member in [
            "prompt",
            "prompt_player",
            "exile",
            "objects_of_departed_players",
            "life",
        ] {
            assert_eq!(shown[member], noted[member], "{step}: {member}");
        }
    }
    let last_consent = after_actions(&observed["first_consent"]);
    let refused = player.seek(last_consent + 1);
    assert!(
        matches!(refused, Err(ReplayError::Desync { index, .. }) if index == last_consent),
        "got {:?}",
        refused.map(|state| state.waiting_for.clone())
    );
}

/// CR 118.12 + CR 800.4a: P1's concession leaves the payment staged, with its accepted part in a
/// recovery checkpoint. P2's is then played on that checkpoint, and the finished payment replaces
/// the game with it. P1's and P2's cards lie in exile all the way.
#[test]
fn both_departures_during_a_staged_payment_replay_as_v0_153_played_them() {
    let observed: Value = serde_json::from_str(STAGED_PAYMENT_OBSERVED).expect("decode the notes");
    let mut player = play(released(STAGED_PAYMENT, 22));
    let steps = [
        "staged",
        "after_first_concession",
        "after_second_concession",
        "paid",
        "end",
    ];
    assert_replays_as_noted(&mut player, &observed, &steps);
    for step in &steps[1..3] {
        let state = player
            .seek(after_actions(&observed[step]))
            .expect("the concession replays");
        assert!(recovered(state).is_some(), "reach: {step}");
    }
}

fn recovered(state: &GameState) -> Option<&GameState> {
    state
        .payment_transaction
        .as_deref()?
        .recovered
        .as_deref()
        .map(|checkpoint| &*checkpoint.state)
}

/// The same with the game saved and restored at P0's question after P1 left. A save doesn't hold the
/// rule, so the restored checkpoint has the current one. The game it belongs to decides: played on
/// under the recording's rule, P2's concession and the finished payment keep the cards in exile.
/// Played on as an ordinary restored game, P2's cards leave the game, and P1's stay where the
/// saved game had them.
#[test]
fn a_restored_staged_payment_follows_the_rule_of_its_game() {
    let observed: Value = serde_json::from_str(STAGED_PAYMENT_OBSERVED).expect("decode the notes");
    let log = released(STAGED_PAYMENT, 22);
    let first = &observed["after_first_concession"];
    let rest = log.actions[after_actions(first) as usize..].to_vec();
    assert!(
        matches!(rest[0].action, GameAction::Concede { player_id: P2 }),
        "reach: P2 leaves next"
    );
    let saved = {
        let mut player = play(log);
        let state = player
            .seek(after_actions(first))
            .expect("P1's concession replays");
        serde_json::to_value(PersistedGameState::capture(state.clone())).expect("the game saves")
    };

    for rules in [
        DepartedOwnedObjectsRules::RetainedInExile,
        DepartedOwnedObjectsRules::LeaveTheGame,
    ] {
        let mut state = serde_json::from_value::<PersistedGameState>(saved.clone())
            .expect("the save parses")
            .into_game_state()
            .expect("the save restores");
        assert_eq!(
            recovered(&state)
                .expect("reach: the checkpoint is restored")
                .departed_owned_objects_rules,
            DepartedOwnedObjectsRules::LeaveTheGame,
            "reach: a save doesn't hold the rule"
        );
        state.departed_owned_objects_rules = rules;
        for (index, recorded) in rest.iter().enumerate() {
            apply(&mut state, recorded.actor, recorded.action.clone())
                .unwrap_or_else(|error| panic!("{rules:?}, action {index}: {error}"));
        }
        let noted = &observed["end"];
        let shown = shown(&state, noted);
        assert_eq!(state.departed_owned_objects_rules, rules);
        match rules {
            DepartedOwnedObjectsRules::RetainedInExile => assert_eq!(&shown, noted),
            DepartedOwnedObjectsRules::LeaveTheGame => {
                assert!(state.objects.values().all(|object| object.owner != P2));
                assert_eq!(
                    shown["objects_of_departed_players"],
                    first["objects_of_departed_players"]
                );
            }
        }
    }
}
