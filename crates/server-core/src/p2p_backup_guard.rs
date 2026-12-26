//! Wire validation for the `POST /p2p-draft-backup` HTTP endpoint in `phase-server`.
//!
//! The P2P draft-backup endpoint persists a host-supplied peer id and a
//! serialized draft-state snapshot to SQLite (`save_p2p_backup`, an upsert keyed
//! on `draft_code`) and echoes both fields back to any caller of
//! `GET /p2p-draft-backup/{code}`. Unlike the WebSocket lobby path — which
//! bounds `host_peer_id` to [`MAX_TOKEN_LEN`] via
//! [`lobby_broker::validation::validate_token`] before the broker stores or
//! broadcasts it — the HTTP body was stored verbatim, so the same field was
//! bounded on one transport and unbounded on the other.
//!
//! This guard applies the shared size/shape contract at the HTTP boundary,
//! before the database write, so both transports agree. `draft_code` is
//! validated separately by the endpoint (the check is shared with the GET/DELETE
//! routes); this guard bounds the two free-form fields the row stores verbatim.
//!
//! P2P host snapshots also carry per-seat session credentials (`seatTokens`,
//! `kickedTokens`) that authorize WebRTC draft seats. Those secrets must never
//! be persisted or echoed on the unauthenticated HTTP backup surface — the host
//! keeps credentials in local IndexedDB; the server backup is for draft progress
//! recovery only.
//!
//! The host also embeds a full `draftSessionJson` blob (exported `DraftSession`).
//! That nested payload can carry `config.rng_seed`, unopened `packs_by_seat`,
//! Chaos `config.source` assignments, and a shared-stack draft's `shared_stack`
//! (whose `main_stack` is the draw order every pile is derived from — publishing
//! it would solve the only decision that format contains). All four must be
//! stripped before SQLite persistence or `GET` echo — merged #5053 only removed
//! top-level seat tokens.
//!
//! **This class of edit is manual, and that is a property of the mechanism, not
//! an oversight.** [`redact_draft_session_object`] is DENY-BY-ENUMERATION, so
//! nothing compiler-forces a new `DraftSession` field into it: a field added
//! upstream passes through verbatim until somebody names it here. A new
//! session-secret field therefore has to be added to
//! [`NESTED_DRAFT_SECRET_KEYS`] deliberately, and the test beside it is the only
//! thing that says so.

use lobby_broker::validation::{validate_token, MAX_TOKEN_LEN};
use serde_json::{Map, Value};

/// Max byte length of the serialized draft snapshot accepted on the wire. A full
/// draft session (up to 8 seats × 3 packs plus pools and pairings) serializes to
/// well under this ceiling; the cap rejects abusive blobs before they are
/// persisted and echoed back, while staying clear of the host-authoritative
/// snapshots a real client produces.
pub const MAX_P2P_SNAPSHOT_LEN: usize = 1024 * 1024;

/// Validate a `host_peer_id` on any P2P draft-backup HTTP surface (POST store,
/// DELETE cleanup). Reuses the same [`validate_token`] bound the WebSocket lobby
/// path applies to the host peer id.
pub fn validate_p2p_backup_host_peer_id(host_peer_id: &str) -> Result<(), String> {
    if host_peer_id.trim().is_empty() {
        return Err("host_peer_id must not be empty".to_string());
    }
    validate_token("host_peer_id", host_peer_id, MAX_TOKEN_LEN)
}

/// Validate the free-form body fields of a `POST /p2p-draft-backup` request
/// before persistence. `host_peer_id` reuses the same [`validate_token`] bound
/// (`MAX_TOKEN_LEN`, plus control-character rejection) the WebSocket lobby path
/// applies to the host peer id; `snapshot_json` is an opaque serialized blob, so
/// it is required and bounded by byte length only.
pub fn guard_p2p_backup(host_peer_id: &str, snapshot_json: &str) -> Result<(), String> {
    validate_p2p_backup_host_peer_id(host_peer_id)?;
    if snapshot_json.trim().is_empty() {
        return Err("snapshot_json must not be empty".to_string());
    }
    if snapshot_json.len() > MAX_P2P_SNAPSHOT_LEN {
        return Err(format!(
            "snapshot_json must be at most {MAX_P2P_SNAPSHOT_LEN} bytes"
        ));
    }
    Ok(())
}

/// Keys stripped from a P2P host backup snapshot before SQLite persistence or
/// HTTP response. These are session credentials, not recoverable draft state.
///
/// `deckSubmissionReceipts` and `perSeatWorkspaceSnapshots` are deck copies, not
/// credentials, but they share this list's one rule: nothing a pod guest could
/// read back may reveal another seat's submitted deck. A receipt's
/// `payloadFingerprint` is the submitted card-name/count JSON itself (not a
/// one-way hash), and a workspace snapshot is the seat's main/sideboard
/// partition and virtual basics. The host's IndexedDB copy keeps both.
///
/// `launchDigests` (and the per-command `launchDigest` / `payloadDigest`
/// removed in `redact_intergame_command_launch_pools`) are unsalted 32-bit
/// checksums of deck-bearing payloads: a pod member who knows a candidate deck
/// or sideboard partition can test it against them offline, so a retained
/// digest is a verification oracle for the contents removed here.
const P2P_BACKUP_SECRET_KEYS: &[&str] = &[
    "seatTokens",
    "kickedTokens",
    "booster_pack_pool",
    "deckSubmissionReceipts",
    "acceptedDeckOwners",
    "perSeatWorkspaceSnapshots",
    "launchDigests",
    "matchBindings",
    "settlementOutbox",
    "settlementReceipts",
];

/// Host snapshot field carrying a serialized [`draft_core::types::DraftSession`].
const DRAFT_SESSION_JSON_KEY: &str = "draftSessionJson";

/// Nested draft session fields that must not be stored or echoed on the backup API.
///
/// THE ONE PLACE THE ANSWER LIVES. Extend this constant rather than adding a
/// bespoke `session.remove(...)` beside it — a bespoke removal leaves the next
/// field to the next incident.
///
/// What each one is, since "secret" is doing a lot of work:
///   * `packs_by_seat` — the boosters a seat still has to open.
///   * `shared_stack` — the whole Winston state, whose `main_stack` IS the
///     face-down draw order every pile is dealt from.
///   * `pools` — EVERY SEAT'S DRAFTED CARDS. A pool is private in every draft
///     kind, and under a shared stack it is the format's central secret: the
///     opponent's pool is what a Winston player is guessing at all draft. The
///     row is reachable by anyone who can derive the host peer id, which a
///     guest in the pod can, so echoing it hands an opponent the answer.
///   * `current_pack` — the booster a seat is looking at right now, which in a
///     pick-and-pass draft is the pick they are about to make.
///   * `submitted_decks` — every seat's accepted deck (main, commanders,
///     companion, printings). Private until the match launches it to the
///     opponent; the backup row is readable by any pod guest.
///   * `booster_pack_pool` — the cube/source card list the pods were built from.
///     Folded in from a bespoke `session.remove` that sat beside this loop: it
///     made the constant read as four keys to anyone comparing it against the
///     client's mirror in `p2p-draft-host.ts`, which is exactly how
///     `packs_by_seat` came to be missing there.
///
/// This list is what makes the public copy NON-RESUMABLE, deliberately. The
/// authoritative, resumable snapshot is the host's own IndexedDB copy; see the
/// note on `validate_persisted_snapshot` in `draft-core`.
const NESTED_DRAFT_SECRET_KEYS: &[&str] = &[
    "packs_by_seat",
    "shared_stack",
    "pools",
    "current_pack",
    "booster_pack_pool",
    "submitted_decks",
    "pick_log",
    "removed_pick_log_cards",
];

/// Private deck and authority fields on both launch descriptor shapes.
const PRIVATE_LAUNCH_KEYS: &[&str] = &["deckPayload", "localDeck", "roomAdmission", "binding"];

/// Deck contents carried by a held `SubmitSideboard` intergame command payload.
const COMMAND_PAYLOAD_DECK_KEYS: &[&str] = &["main", "sideboard"];

/// Remove session credentials from a host backup snapshot JSON blob.
///
/// The backup row is keyed only by the 6-character draft code and is readable by
/// any caller of `GET /p2p-draft-backup/{code}`, so stored snapshots must not
/// contain per-seat tokens or competitive secrets embedded in `draftSessionJson`.
///
/// A Chaos layout's assignments are also private draft state. A guest who can
/// derive the host peer id can reach this HTTP endpoint, so the public backup
/// may retain candidate intent but never the per-seat assignment matrix. The
/// authoritative, resumable copy stays in the host's IndexedDB snapshot.
pub fn redact_p2p_backup_snapshot_secrets(snapshot_json: &str) -> Result<String, String> {
    let mut value: Value = serde_json::from_str(snapshot_json)
        .map_err(|_| "snapshot_json must be a JSON object".to_string())?;
    let Some(obj) = value.as_object_mut() else {
        return Err("snapshot_json must be a JSON object".to_string());
    };
    redact_secret_keys(obj);
    serde_json::to_string(&value).map_err(|e| format!("snapshot_json serialization failed: {e}"))
}

fn redact_secret_keys(obj: &mut Map<String, Value>) {
    for key in P2P_BACKUP_SECRET_KEYS {
        obj.remove(*key);
    }
    redact_nested_draft_session_json(obj);
    redact_pool_input_cube_list(obj);
    redact_match_launch_pools(obj);
    redact_intergame_command_launch_pools(obj);
    redact_bo3_state_decks(obj);
}

fn redact_nested_draft_session_json(obj: &mut Map<String, Value>) {
    let remove_serialized_non_record = match obj.get_mut(DRAFT_SESSION_JSON_KEY) {
        None => return,
        // Canonical shape: the session serialized into a JSON string. Parse,
        // redact, re-serialize so the field keeps its wire type.
        Some(Value::String(nested_raw)) => match serde_json::from_str::<Value>(nested_raw) {
            Ok(mut nested) => match nested.as_object_mut() {
                Some(nested_obj) => {
                    redact_draft_session_object(nested_obj);
                    if let Ok(serialized) = serde_json::to_string(&nested) {
                        *nested_raw = serialized;
                    }
                    false
                }
                None => true,
            },
            Err(_) => true,
        },
        // The same payload sent inline as an object. `snapshot_json` is an
        // opaque host-supplied blob, so nothing upstream pins the field to a
        // string — matching only the string shape let a host keep unopened
        // packs and the rng seed simply by not encoding them twice.
        Some(Value::Object(nested_obj)) => {
            redact_draft_session_object(nested_obj);
            false
        }
        Some(Value::Null) => false,
        Some(_) => true,
    };
    if remove_serialized_non_record {
        obj.remove(DRAFT_SESSION_JSON_KEY);
    }
}

fn redact_draft_session_object(session: &mut Map<String, Value>) {
    for key in NESTED_DRAFT_SECRET_KEYS {
        session.remove(*key);
    }
    if let Some(Value::Object(config)) = session.get_mut("config") {
        config.insert("rng_seed".to_string(), Value::Number(0.into()));
        redact_chaos_assignments(config);
    }
}

/// The cube list is the host-only source multiset. `poolInput` is retained for
/// public backup compatibility, but never with the private Cube text attached.
fn redact_pool_input_cube_list(snapshot: &mut Map<String, Value>) {
    let Some(Value::Object(pool_input)) = snapshot.get_mut("poolInput") else {
        return;
    };
    let Some(Value::Object(data)) = pool_input.get_mut("data") else {
        return;
    };
    data.remove("cube_list_text");
}

/// Match launches retain their deck payloads for host recovery, but the public
/// backup must not turn the unauthenticated row into a deck or cube-list oracle.
fn redact_match_launch_pools(snapshot: &mut Map<String, Value>) {
    let Some(Value::Array(match_launches)) = snapshot.get_mut("matchLaunches") else {
        return;
    };
    for match_launch in match_launches {
        let Some(match_launch) = match_launch.as_object_mut() else {
            continue;
        };
        let Some(launch) = match_launch
            .get_mut("launch")
            .and_then(Value::as_object_mut)
        else {
            continue;
        };
        remove_launch_decks(launch);
    }
}

/// A launch descriptor's decks are another seat's private contents: drop the
/// whole deck payload (which also carries the booster pool), not only the pool.
fn remove_launch_decks(launch: &mut Map<String, Value>) {
    for key in PRIVATE_LAUNCH_KEYS {
        launch.remove(*key);
    }
}

/// Held intergame commands retain a launch payload for host recovery and, for a
/// sideboard submission, the submitted partition itself. Public backup storage
/// must project both exactly as it projects match launches.
fn redact_intergame_command_launch_pools(snapshot: &mut Map<String, Value>) {
    let Some(Value::Array(commands)) = snapshot.get_mut("intergameCommands") else {
        return;
    };
    for command in commands {
        let Some(command) = command.as_object_mut() else {
            continue;
        };
        if let Some(launch) = command
            .get_mut("launchPayload")
            .and_then(Value::as_object_mut)
        {
            remove_launch_decks(launch);
        }
        if let Some(payload) = command.get_mut("payload").and_then(Value::as_object_mut) {
            for key in COMMAND_PAYLOAD_DECK_KEYS {
                payload.remove(*key);
            }
        }
        command.remove("launchDigest");
        command.remove("payloadDigest");
        command.remove("receiptId");
    }
}

/// Bo3 phase data retains each seat's current main/sideboard partition for the
/// host's timeout default; the public copy keeps the phase, not the decks.
fn redact_bo3_state_decks(snapshot: &mut Map<String, Value>) {
    let Some(Value::Array(matches)) = snapshot.get_mut("bo3State") else {
        return;
    };
    for bo3_match in matches {
        if let Some(bo3_match) = bo3_match.as_object_mut() {
            bo3_match.remove("decks");
        }
    }
}

/// Drop the private assignment matrix from each supported serialized
/// `DraftSource` representation. `DraftSource` itself uses adjacent serde
/// tagging (`{"type":"Set","data":{...}}`), while older and transport-local
/// snapshots can use a `{"Set":{...}}` wrapper. Keeping the redactor structural
/// lets the public backup tolerate both shapes without allowing either one to
/// disclose a Chaos assignment.
fn redact_chaos_assignments(config: &mut Map<String, Value>) {
    let Some(Value::Object(source)) = config.get_mut("source") else {
        return;
    };

    if let Some(Value::Object(set)) = source.get_mut("Set") {
        redact_chaos_assignments_from_set(set);
    }
    if source.get("type").and_then(Value::as_str) == Some("Set") {
        if let Some(Value::Object(data)) = source.get_mut("data") {
            redact_chaos_assignments_from_set(data);
        }
    }
    redact_chaos_assignments_from_set(source);
}

fn redact_chaos_assignments_from_set(set: &mut Map<String, Value>) {
    // `candidate_codes` distinguishes a Chaos layout from a different future
    // field coincidentally named `assignments`; Uniform layouts retain their
    // `codes` unchanged.
    if set.contains_key("candidate_codes") {
        set.remove("assignments");
    }
}

/// Reject overwrites from a different host peer than the row's owner.
pub fn guard_p2p_backup_overwrite(
    existing_host_peer_id: &str,
    incoming_host_peer_id: &str,
) -> Result<(), String> {
    if existing_host_peer_id != incoming_host_peer_id {
        Err("host_peer_id does not match the existing backup owner".to_string())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        guard_p2p_backup, guard_p2p_backup_overwrite, redact_p2p_backup_snapshot_secrets,
        validate_p2p_backup_host_peer_id, MAX_P2P_SNAPSHOT_LEN,
    };
    use lobby_broker::validation::MAX_TOKEN_LEN;
    use serde_json::Value;

    #[test]
    fn accepts_valid_backup() {
        assert!(guard_p2p_backup("peer-host-abc", r#"{"status":"Drafting"}"#).is_ok());
    }

    #[test]
    fn accepts_host_peer_id_at_limit() {
        let at_limit = "p".repeat(MAX_TOKEN_LEN);
        assert!(guard_p2p_backup(&at_limit, "{}").is_ok());
    }

    #[test]
    fn rejects_blank_host_peer_id() {
        let err = guard_p2p_backup("  ", "{}").unwrap_err();
        assert!(err.contains("host_peer_id"));
    }

    #[test]
    fn rejects_oversized_host_peer_id() {
        let oversized = "p".repeat(MAX_TOKEN_LEN + 1);
        let err = guard_p2p_backup(&oversized, "{}").unwrap_err();
        assert!(err.contains("host_peer_id"));
    }

    #[test]
    fn rejects_host_peer_id_with_control_char() {
        let err = guard_p2p_backup("peer\u{0007}id", "{}").unwrap_err();
        assert!(err.contains("host_peer_id"));
    }

    #[test]
    fn accepts_snapshot_at_limit() {
        let at_limit = "x".repeat(MAX_P2P_SNAPSHOT_LEN);
        assert!(guard_p2p_backup("peer", &at_limit).is_ok());
    }

    #[test]
    fn rejects_blank_snapshot() {
        let err = guard_p2p_backup("peer", "\n\t ").unwrap_err();
        assert!(err.contains("snapshot_json"));
    }

    #[test]
    fn rejects_oversized_snapshot() {
        let oversized = "x".repeat(MAX_P2P_SNAPSHOT_LEN + 1);
        let err = guard_p2p_backup("peer", &oversized).unwrap_err();
        assert!(err.contains("snapshot_json"));
    }

    #[test]
    fn redact_p2p_backup_snapshot_secrets_strips_seat_and_kicked_tokens() {
        let raw = r#"{
            "draftCode": "ABC123",
            "seatTokens": {"0": "host-secret", "1": "guest-secret"},
            "kickedTokens": ["evicted-secret"],
            "draftStarted": true
        }"#;
        let redacted = redact_p2p_backup_snapshot_secrets(raw).expect("valid snapshot");
        let parsed: Value = serde_json::from_str(&redacted).unwrap();
        assert!(parsed.get("seatTokens").is_none());
        assert!(parsed.get("kickedTokens").is_none());
        assert_eq!(parsed["draftCode"], "ABC123");
        assert_eq!(parsed["draftStarted"], true);
    }

    #[test]
    fn private_launch_recovery_keeps_credentials_and_decks_out_of_backup() {
        let registration = serde_json::json!({
            "main": [{ "name": "Typhoid Rats", "printing": {
                "set_code": "isd", "collector_number": "120", "finish": { "foil": "standard" }
            }}]
        });
        let binding = serde_json::json!({ "lease": "private-lease", "nonce": "private-nonce" });
        let host = serde_json::json!({
            "type": "HumanHost", "matchId": "m1", "binding": binding,
            "roomAdmission": { "guestVerifier": "private-verifier", "registrations": [registration, registration] },
            "deckPayload": { "player": { "main_deck": ["Typhoid Rats"] },
                "opponent": { "main_deck": ["Ambush Viper"] } }
        });
        let guest = serde_json::json!({
            "type": "HumanGuest", "matchId": "m1", "binding": binding,
            "roomAdmission": { "credential": "private-credential" },
            "localDeck": { "main_deck": ["Ambush Viper"] }
        });
        let raw = serde_json::json!({
            "draftStarted": true,
            "matchBindings": [binding],
            "settlementOutbox": [{ "binding": binding }],
            "settlementReceipts": [{ "receiptId": "private-receipt" }],
            "acceptedDeckOwners": [{ "mainDeck": ["Typhoid Rats"] }],
            "deckSubmissionReceipts": [{ "payloadFingerprint": "private-intent" }],
            "matchLaunches": [{ "launch": host }, { "launch": guest }],
            "intergameCommands": [{
                "status": "Receipted",
                "launchPayload": guest,
                "receiptId": "private-intergame-receipt"
            }]
        });
        let redacted = redact_p2p_backup_snapshot_secrets(&raw.to_string()).unwrap();
        let public: Value = serde_json::from_str(&redacted).unwrap();
        assert_eq!(
            public,
            serde_json::json!({
                "draftStarted": true,
                "matchLaunches": [
                    { "launch": { "type": "HumanHost", "matchId": "m1" } },
                    { "launch": { "type": "HumanGuest", "matchId": "m1" } }
                ],
                "intergameCommands": [{
                    "status": "Receipted", "launchPayload": { "type": "HumanGuest", "matchId": "m1" }
                }]
            })
        );
    }

    #[test]
    fn redact_p2p_backup_snapshot_secrets_strips_nested_draft_session_secrets() {
        let nested = serde_json::json!({
            "draft_code": "ABC123",
            "config": { "rng_seed": 42, "pod_size": 8 },
            "packs_by_seat": [[{"card_id": "secret-pack"}]],
            "status": "Drafting"
        });
        let raw = serde_json::json!({
            "draftCode": "ABC123",
            "draftSessionJson": nested.to_string(),
            "seatTokens": { "0": "host-secret" },
            "draftStarted": true
        });
        let redacted =
            redact_p2p_backup_snapshot_secrets(&raw.to_string()).expect("valid snapshot");
        let parsed: Value = serde_json::from_str(&redacted).unwrap();
        assert!(parsed.get("seatTokens").is_none());
        let nested_out: Value =
            serde_json::from_str(parsed["draftSessionJson"].as_str().unwrap()).unwrap();
        assert_eq!(nested_out["config"]["rng_seed"], 0);
        assert!(nested_out.get("packs_by_seat").is_none());
        assert_eq!(nested_out["status"], "Drafting");
    }

    /// V25. Both the string-encoded and the inline-object shapes, matching
    /// `redact_p2p_backup_snapshot_secrets_strips_object_shaped_draft_session`.
    ///
    /// The `packs_by_seat` and `rng_seed` legs are the REACH-GUARD: they prove
    /// the redactor demonstrably ran on this fixture, so the absent
    /// `shared_stack` is a redaction rather than a field the fixture never had.
    #[test]
    fn redact_p2p_backup_snapshot_secrets_strips_shared_stack() {
        let nested = serde_json::json!({
            "draft_code": "ABC123",
            "kind": "Winston",
            "config": { "rng_seed": 42, "pod_size": 2 },
            "packs_by_seat": [[{"card_id": "secret-pack"}]],
            "pools": [[{"instance_id": "secret-own-pool"}], [{"instance_id": "secret-rival-pool"}]],
            "current_pack": [[{"instance_id": "secret-open-pack"}], null],
            "shared_stack": {
                "main_stack": [{"instance_id": "secret-draw-order"}],
                "piles": [[], [], []],
                "starting_seat": 0,
                "active_seat": 0,
                "cursor": 0,
                "inspected": [0, 0, 0],
                "decisions": 0
            },
            "status": "Drafting"
        });

        for draft_session_json in [nested.to_string().into(), nested.clone()] {
            let raw = serde_json::json!({
                "draftCode": "ABC123",
                "draftSessionJson": draft_session_json,
                "seatTokens": { "0": "host-secret" }
            });
            let redacted =
                redact_p2p_backup_snapshot_secrets(&raw.to_string()).expect("valid snapshot");
            let parsed: Value = serde_json::from_str(&redacted).unwrap();
            let nested_out: Value = match &parsed["draftSessionJson"] {
                Value::String(encoded) => serde_json::from_str(encoded).unwrap(),
                other => other.clone(),
            };
            // Reach-guard legs: the redactor ran.
            assert!(parsed.get("seatTokens").is_none());
            assert!(nested_out.get("packs_by_seat").is_none());
            assert_eq!(nested_out["config"]["rng_seed"], 0);
            // The new leg.
            assert!(nested_out.get("shared_stack").is_none());
            // A POOL IS PRIVATE IN EVERY KIND, and under a shared stack the
            // opponent's pool is what the whole format is a guess at. This row
            // is reachable by anyone who can derive the host peer id, which a
            // guest in the pod can.
            assert!(nested_out.get("pools").is_none());
            assert!(nested_out.get("current_pack").is_none());
            // Whole-payload sentinel: no secret card id survives anywhere in
            // the projection, whatever shape it took.
            for secret in [
                "secret-draw-order",
                "secret-own-pool",
                "secret-rival-pool",
                "secret-open-pack",
                "secret-pack",
            ] {
                assert!(!redacted.contains(secret), "{secret} survived redaction");
            }
            // Untouched fields survive, so this is not a blanket wipe.
            assert_eq!(nested_out["status"], "Drafting");
            assert_eq!(nested_out["kind"], "Winston");
        }
    }

    #[test]
    fn redact_p2p_backup_snapshot_secrets_strips_chaos_assignments_but_keeps_intent() {
        let nested = serde_json::json!({
            "config": {
                "rng_seed": 42,
                "source": {
                    "Set": {
                        "candidate_codes": ["TST", "ALT"],
                        "assignments": [["TST", "ALT"], ["ALT", "TST"]]
                    }
                }
            },
            "status": "Drafting"
        });
        let raw = serde_json::json!({ "draftSessionJson": nested.to_string() });

        let redacted =
            redact_p2p_backup_snapshot_secrets(&raw.to_string()).expect("valid snapshot");
        let parsed: Value = serde_json::from_str(&redacted).unwrap();
        let nested_out: Value =
            serde_json::from_str(parsed["draftSessionJson"].as_str().unwrap()).unwrap();
        let source = &nested_out["config"]["source"]["Set"];
        assert_eq!(source["candidate_codes"], serde_json::json!(["TST", "ALT"]));
        assert!(source.get("assignments").is_none());
    }

    #[test]
    fn redact_p2p_backup_snapshot_secrets_keeps_uniform_layout_unchanged() {
        let nested = serde_json::json!({
            "config": {
                "rng_seed": 42,
                "source": { "Set": { "codes": ["TST", "ALT"] } }
            }
        });
        let raw = serde_json::json!({ "draftSessionJson": nested.to_string() });

        let redacted =
            redact_p2p_backup_snapshot_secrets(&raw.to_string()).expect("valid snapshot");
        let parsed: Value = serde_json::from_str(&redacted).unwrap();
        let nested_out: Value =
            serde_json::from_str(parsed["draftSessionJson"].as_str().unwrap()).unwrap();
        assert_eq!(
            nested_out["config"]["source"]["Set"]["codes"],
            serde_json::json!(["TST", "ALT"])
        );
        assert!(nested_out["config"]["source"]["Set"]
            .get("assignments")
            .is_none());
    }

    #[test]
    fn redact_p2p_backup_snapshot_secrets_strips_object_shaped_draft_session() {
        // `snapshot_json` is an opaque host-supplied blob, so nothing upstream
        // pins `draftSessionJson` to a string. Sending the identical payload
        // inline as an object used to skip redaction entirely, persisting the
        // unopened packs and the rng seed and echoing both from
        // `GET /p2p-draft-backup/{code}`.
        let raw = serde_json::json!({
            "draftCode": "ABC123",
            "draftSessionJson": {
                "draft_code": "ABC123",
                "config": { "rng_seed": 42, "pod_size": 8 },
                "packs_by_seat": [[{"card_id": "secret-pack"}]],
                "status": "Drafting"
            },
            "seatTokens": { "0": "host-secret" }
        });

        let redacted =
            redact_p2p_backup_snapshot_secrets(&raw.to_string()).expect("valid snapshot");

        let parsed: Value = serde_json::from_str(&redacted).unwrap();
        assert!(parsed.get("seatTokens").is_none());
        let nested_out = &parsed["draftSessionJson"];
        assert_eq!(nested_out["config"]["rng_seed"], 0);
        assert!(nested_out.get("packs_by_seat").is_none());
        // Untouched fields survive, and the field keeps the shape it arrived in.
        assert_eq!(nested_out["status"], "Drafting");
        assert_eq!(nested_out["config"]["pod_size"], 8);
    }

    #[test]
    fn redact_p2p_backup_snapshot_secrets_drops_unredactable_serialized_draft_sessions() {
        for (draft_session_json, sentinel) in [
            (
                Value::String("malformed-draft-session-sentinel".to_string()),
                "malformed-draft-session-sentinel",
            ),
            (
                Value::String(serde_json::json!(["serialized-array-session-sentinel"]).to_string()),
                "serialized-array-session-sentinel",
            ),
        ] {
            let raw = serde_json::json!({
                "draftSessionJson": draft_session_json,
                "public_note": "retain this outer field"
            });
            let redacted = redact_p2p_backup_snapshot_secrets(&raw.to_string()).unwrap();
            let public: Value = serde_json::from_str(&redacted).unwrap();

            assert!(public.get("draftSessionJson").is_none());
            assert!(!redacted.contains(sentinel));
            assert_eq!(public["public_note"], "retain this outer field");
        }
    }

    #[test]
    fn redact_p2p_backup_snapshot_secrets_strips_all_cube_aliases_in_every_session_shape() {
        for draft_session_json in [
            Value::String(serde_json::json!({ "booster_pack_pool": ["nested"] }).to_string()),
            serde_json::json!({ "booster_pack_pool": ["nested"] }),
            Value::Null,
        ] {
            let raw = serde_json::json!({
                "booster_pack_pool": ["top-level"],
                "draftSessionJson": draft_session_json,
                "poolInput": { "type": "Cube", "data": {
                    "cube_list_text": "private cube", "cube_name": "Cube"
                }},
                "matchLaunches": [{ "launch": { "deckPayload": {
                    "booster_pack_pool": ["launch"]
                }}}],
                "intergameCommands": [{ "launchPayload": { "deckPayload": {
                    "booster_pack_pool": ["intergame launch"]
                }}}]
            });
            let redacted = redact_p2p_backup_snapshot_secrets(&raw.to_string()).unwrap();
            let public: Value = serde_json::from_str(&redacted).unwrap();
            assert!(public.get("booster_pack_pool").is_none());
            assert!(public["poolInput"]["data"].get("cube_list_text").is_none());
            assert!(public["matchLaunches"][0]["launch"]["deckPayload"]
                .get("booster_pack_pool")
                .is_none());
            assert!(
                public["intergameCommands"][0]["launchPayload"]["deckPayload"]
                    .get("booster_pack_pool")
                    .is_none()
            );
            match &raw["draftSessionJson"] {
                Value::String(_) => {
                    let nested: Value =
                        serde_json::from_str(public["draftSessionJson"].as_str().unwrap()).unwrap();
                    assert!(nested.get("booster_pack_pool").is_none());
                }
                Value::Object(_) => assert!(public["draftSessionJson"]
                    .get("booster_pack_pool")
                    .is_none()),
                Value::Null => assert!(public["draftSessionJson"].is_null()),
                _ => unreachable!(),
            }
            // The redactor consumes a serialized clone; the caller's local
            // authority is untouched by this public projection.
            assert!(raw.get("booster_pack_pool").is_some());
            assert!(raw["poolInput"]["data"].get("cube_list_text").is_some());
        }
    }

    #[test]
    fn redact_p2p_backup_snapshot_secrets_keeps_null_draft_session() {
        let raw = serde_json::json!({ "draftSessionJson": null, "draftStarted": true });
        let redacted =
            redact_p2p_backup_snapshot_secrets(&raw.to_string()).expect("valid snapshot");
        let parsed: Value = serde_json::from_str(&redacted).unwrap();
        assert!(parsed["draftSessionJson"].is_null());
        assert_eq!(parsed["draftStarted"], true);
    }

    #[test]
    fn redact_p2p_backup_snapshot_secrets_drops_direct_inline_non_record_sessions() {
        for (shape, draft_session_json) in [
            (
                "array",
                serde_json::json!(["direct-array-private-cube-sentinel"]),
            ),
            ("number", serde_json::json!(73)),
            ("boolean", serde_json::json!(true)),
        ] {
            let raw = serde_json::json!({
                "draftSessionJson": draft_session_json,
                "public_note": "retain this outer field"
            });
            let redacted = redact_p2p_backup_snapshot_secrets(&raw.to_string()).unwrap();
            let public: Value = serde_json::from_str(&redacted).unwrap();

            assert!(public.get("draftSessionJson").is_none(), "{shape}");
            assert!(!redacted.contains("direct-array-private-cube-sentinel"));
            assert_eq!(public["public_note"], "retain this outer field", "{shape}");
        }
    }

    #[test]
    fn redact_p2p_backup_snapshot_secrets_strips_pick_log_and_removed_cards() {
        let nested = serde_json::json!({
            "draft_code": "ABC123",
            "config": { "rng_seed": 42, "pod_size": 8 },
            "status": "Drafting",
            "pick_log": [[{
                "pack_number": 0,
                "pick_number": 0,
                "pack_instance_ids": ["secret-card-1"],
                "picked_instance_ids": ["secret-card-1"]
            }]],
            "removed_pick_log_cards": [{
                "instance_id": "burned-secret-card",
                "name": "Black Lotus",
                "set_code": "LEA",
                "collector_number": "232",
                "rarity": "rare"
            }]
        });
        let raw = serde_json::json!({
            "draftSessionJson": nested.to_string()
        });
        let redacted = redact_p2p_backup_snapshot_secrets(&raw.to_string()).unwrap();
        assert!(!redacted.contains("secret-card-1"));
        assert!(!redacted.contains("burned-secret-card"));
        let outer: Value = serde_json::from_str(&redacted).unwrap();
        let inner: Value =
            serde_json::from_str(outer["draftSessionJson"].as_str().unwrap()).unwrap();
        assert!(inner.get("pick_log").is_none());
        assert!(inner.get("removed_pick_log_cards").is_none());
    }

    #[test]
    fn redact_p2p_backup_snapshot_secrets_rejects_non_object() {
        assert!(redact_p2p_backup_snapshot_secrets("[]").is_err());
        assert!(redact_p2p_backup_snapshot_secrets("not-json").is_err());
    }

    #[test]
    fn guard_p2p_backup_overwrite_rejects_peer_mismatch() {
        assert!(guard_p2p_backup_overwrite("peer-a", "peer-b").is_err());
        assert!(guard_p2p_backup_overwrite("peer-a", "peer-a").is_ok());
    }

    #[test]
    fn validate_p2p_backup_host_peer_id_rejects_blank() {
        let err = validate_p2p_backup_host_peer_id("  ").unwrap_err();
        assert!(err.contains("host_peer_id"));
    }
}
