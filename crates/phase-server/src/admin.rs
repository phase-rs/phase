use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;
use serde_json::Value;
use tracing::{info, warn};

use server_core::{
    guard_p2p_backup, guard_p2p_backup_overwrite, redact_p2p_backup_snapshot_secrets,
    validate_p2p_backup_host_peer_id,
};

use crate::AppState;

/// Validate draft code format: exactly 6 alphanumeric uppercase chars.
fn is_valid_draft_code(code: &str) -> bool {
    code.len() == 6
        && code
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// GET /admin/drafts — List all active draft sessions with summary info.
pub async fn admin_list_drafts(State(app_state): State<AppState>) -> Json<Value> {
    let drafts = app_state.draft_sessions.lock().await;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let list: Vec<Value> = drafts
        .sessions
        .values()
        .map(|s| {
            serde_json::json!({
                "draft_code": s.draft_code,
                "player_count": s.player_tokens.iter().filter(|t| !t.is_empty()).count(),
                "connected_players": s.connected.iter().filter(|&&c| c).count(),
                "status": format!("{:?}", s.session.status),
                "elapsed_minutes": now.saturating_sub(s.session.created_at) / 60,
            })
        })
        .collect();
    Json(serde_json::json!({ "drafts": list }))
}

/// GET /admin/drafts/:code — Inspect full draft session state.
pub async fn admin_get_draft(
    State(app_state): State<AppState>,
    Path(code): Path<String>,
) -> impl IntoResponse {
    if !is_valid_draft_code(&code) {
        return (StatusCode::BAD_REQUEST, "Invalid draft code").into_response();
    }
    let drafts = app_state.draft_sessions.lock().await;
    match drafts.sessions.get(&code) {
        Some(session) => {
            let persisted = session.to_persisted();
            match serde_json::to_value(&persisted) {
                Ok(val) => Json(val).into_response(),
                Err(_) => {
                    (StatusCode::INTERNAL_SERVER_ERROR, "Serialization failed").into_response()
                }
            }
        }
        None => (StatusCode::NOT_FOUND, "Draft not found").into_response(),
    }
}

/// DELETE /admin/drafts/:code — Force-end a draft session and clean up.
pub async fn admin_delete_draft(
    State(app_state): State<AppState>,
    Path(code): Path<String>,
) -> impl IntoResponse {
    if !is_valid_draft_code(&code) {
        return (StatusCode::BAD_REQUEST, "Invalid draft code").into_response();
    }
    // Under one draft guard: a code no resident pod holds deletes nothing (a
    // row the startup restore retained stays the recovery source); otherwise
    // the row is deleted before the pod is removed, so a failed delete keeps
    // the pod and answers the failure. The delete runs off the socket
    // runtime; a request dropped during it leaves the pod resident with no
    // row until the pod's next save writes its row again.
    let removed = {
        let mut drafts = app_state.draft_sessions.lock().await;
        if !drafts.sessions.contains_key(&code) {
            return (StatusCode::NOT_FOUND, "Draft not found").into_response();
        }
        if let Err(error) = crate::delete_draft_row(&app_state.game_db, &code).await {
            warn!(draft = %code, %error, "admin force-delete kept the draft: its row delete failed");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Draft row delete failed").into_response();
        }
        drafts.remove_draft(&code)
    };
    match removed {
        Some(session) => {
            crate::teardown_removed_draft(
                &app_state.draft_sessions,
                &app_state.sessions,
                &app_state.connections,
                &app_state.draft_spectators,
                &app_state.game_spectators,
                &app_state.lobby,
                &app_state.lobby_subscribers,
                &code,
                session,
            )
            .await;
            info!(draft = %code, "admin force-deleted draft session");
            (StatusCode::OK, "Deleted").into_response()
        }
        None => (StatusCode::NOT_FOUND, "Draft not found").into_response(),
    }
}

/// POST /p2p-draft-backup — Store a P2P draft state snapshot.
#[derive(Deserialize)]
pub struct P2pBackupRequest {
    pub draft_code: String,
    pub host_peer_id: String,
    pub snapshot_json: String,
}

pub async fn p2p_backup_store(
    State(app_state): State<AppState>,
    Json(req): Json<P2pBackupRequest>,
) -> impl IntoResponse {
    if !is_valid_draft_code(&req.draft_code) {
        return (StatusCode::BAD_REQUEST, "Invalid draft code").into_response();
    }
    if let Err(reason) = guard_p2p_backup(&req.host_peer_id, &req.snapshot_json) {
        return (StatusCode::BAD_REQUEST, reason).into_response();
    }
    if let Ok(Some((existing_peer, _, _))) = app_state.game_db.load_p2p_backup(&req.draft_code) {
        if let Err(reason) = guard_p2p_backup_overwrite(&existing_peer, &req.host_peer_id) {
            return (StatusCode::FORBIDDEN, reason).into_response();
        }
    }
    let snapshot_json = match redact_p2p_backup_snapshot_secrets(&req.snapshot_json) {
        Ok(json) => json,
        Err(reason) => return (StatusCode::BAD_REQUEST, reason).into_response(),
    };
    match app_state
        .game_db
        .save_p2p_backup(&req.draft_code, &req.host_peer_id, &snapshot_json)
    {
        Ok(_) => (StatusCode::OK, "Stored").into_response(),
        Err(e) => {
            warn!(error = %e, "P2P backup save failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "Storage failed").into_response()
        }
    }
}

/// Query params for `GET /p2p-draft-backup/:code`.
#[derive(Deserialize)]
pub struct P2pBackupGetQuery {
    pub host_peer_id: String,
}

/// GET /p2p-draft-backup/:code — Retrieve a P2P draft backup.
pub async fn p2p_backup_get(
    State(app_state): State<AppState>,
    Path(code): Path<String>,
    Query(query): Query<P2pBackupGetQuery>,
) -> impl IntoResponse {
    if !is_valid_draft_code(&code) {
        return (StatusCode::BAD_REQUEST, "Invalid draft code").into_response();
    }
    if let Err(reason) = validate_p2p_backup_host_peer_id(&query.host_peer_id) {
        return (StatusCode::BAD_REQUEST, reason).into_response();
    }
    match app_state.game_db.load_p2p_backup(&code) {
        Ok(Some((existing_peer, snapshot_json, updated_at))) => {
            if guard_p2p_backup_overwrite(&existing_peer, &query.host_peer_id).is_err() {
                return (StatusCode::NOT_FOUND, "No backup found").into_response();
            }
            let snapshot_json = match redact_p2p_backup_snapshot_secrets(&snapshot_json) {
                Ok(json) => json,
                Err(reason) => return (StatusCode::INTERNAL_SERVER_ERROR, reason).into_response(),
            };
            Json(serde_json::json!({
                "host_peer_id": existing_peer,
                "snapshot_json": snapshot_json,
                "updated_at": updated_at,
            }))
            .into_response()
        }
        Ok(None) => (StatusCode::NOT_FOUND, "No backup found").into_response(),
        Err(e) => {
            warn!(error = %e, "P2P backup load failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "Load failed").into_response()
        }
    }
}

/// Query params for `DELETE /p2p-draft-backup/:code`.
#[derive(Deserialize)]
pub struct P2pBackupDeleteQuery {
    pub host_peer_id: String,
}

/// DELETE /p2p-draft-backup/:code — Remove a P2P draft backup.
///
/// Requires `host_peer_id` to match the row owner (same contract as POST
/// overwrite) so knowing the 6-char draft code alone cannot grief-delete a
/// recovery snapshot.
pub async fn p2p_backup_delete(
    State(app_state): State<AppState>,
    Path(code): Path<String>,
    Query(query): Query<P2pBackupDeleteQuery>,
) -> impl IntoResponse {
    if !is_valid_draft_code(&code) {
        return (StatusCode::BAD_REQUEST, "Invalid draft code").into_response();
    }
    if let Err(reason) = validate_p2p_backup_host_peer_id(&query.host_peer_id) {
        return (StatusCode::BAD_REQUEST, reason).into_response();
    }
    match app_state.game_db.load_p2p_backup(&code) {
        Ok(Some((existing_peer, _, _))) => {
            if let Err(reason) = guard_p2p_backup_overwrite(&existing_peer, &query.host_peer_id) {
                return (StatusCode::FORBIDDEN, reason).into_response();
            }
            match app_state.game_db.delete_p2p_backup(&code) {
                Ok(()) => (StatusCode::OK, "Deleted").into_response(),
                Err(e) => {
                    warn!(error = %e, "P2P backup delete failed");
                    (StatusCode::INTERNAL_SERVER_ERROR, "Delete failed").into_response()
                }
            }
        }
        Ok(None) => (StatusCode::NOT_FOUND, "No backup found").into_response(),
        Err(e) => {
            warn!(error = %e, "P2P backup load failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "Load failed").into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::AtomicU32;
    use std::sync::Arc;

    use axum::extract::{Path, State};
    use axum::response::IntoResponse;
    use draft_core::types::{
        DeckAddableCards, DraftConfig, DraftKind, DraftSource, PodPolicy, SpectatorVisibility,
        TournamentFormat,
    };
    use lobby_broker::lobby::RegisterGameRequest;
    use lobby_broker::{Broker, BrokerEnv};
    use server_core::draft_session::DraftSessionManager;
    use server_core::session::SessionManager;
    use tokio::sync::Mutex;

    use crate::{draft_pools, persistence, AppState, PlayerId, ServerContext, ServerMode};

    struct FixedEnv;
    impl BrokerEnv for FixedEnv {
        fn now_ms(&self) -> u64 {
            1_000
        }
        fn new_token(&self) -> String {
            "token".to_string()
        }
        fn new_game_code(&self) -> String {
            "CODE00".to_string()
        }
    }

    fn draft_config() -> DraftConfig {
        DraftConfig {
            flow: draft_core::types::DraftFlow::LegacyBarrier,
            selection_policy: draft_core::types::DraftSelectionPolicy::default(),
            clock_policy: draft_core::types::DraftClockPolicy::default(),
            source: DraftSource::single_set("TST".to_string()),
            set_code: "TST".to_string(),
            kind: DraftKind::Premier,
            pod_size: 8,
            cards_per_pack: 14,
            pack_count: 3,
            min_deck_size: 40,
            addable_cards: DeckAddableCards::standard_basics(),
            rng_seed: 42,
            tournament_format: TournamentFormat::Swiss,
            pod_policy: PodPolicy::Competitive,
            spectator_visibility: SpectatorVisibility::default(),
        }
    }

    fn app_state(temp_dir: &tempfile::TempDir) -> AppState {
        let game_db = Arc::new(
            persistence::GameDb::open(
                &temp_dir.path().join("games.db"),
                persistence::SessionRetention::Multiplayer,
            )
            .expect("game db"),
        );
        AppState {
            sessions: Arc::new(Mutex::new(SessionManager::new())),
            draft_sessions: Arc::new(Mutex::new(DraftSessionManager::new())),
            tournament_hosting: Arc::new(Mutex::new(server_core::TournamentHostingManager::new())),
            draft_pools: Arc::new(draft_pools::DraftPools::default()),
            connections: Arc::new(Mutex::new(HashMap::new())),
            db: Arc::new(engine::database::CardDatabase::default()),
            combos: Arc::new(engine::database::ComboTable::default()),
            lobby: Arc::new(Mutex::new(Broker::new())),
            lobby_subscribers: Arc::new(Mutex::new(Vec::new())),
            player_count: Arc::new(AtomicU32::new(0)),
            game_db,
            draft_spectators: Arc::new(Mutex::new(HashMap::new())),
            game_spectators: Arc::new(Mutex::new(HashMap::new())),
            mode: ServerMode::Full,
            context: ServerContext::default(),
            public_url: None,
            allowed_origin: None,
        }
    }

    /// A force-deleted draft leaves no orphaned routing behind, for both kinds
    /// of subject it destroys: the draft itself and each game it spawned.
    #[tokio::test]
    async fn force_delete_orphans_no_map_for_the_draft_or_its_matches() {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        let state = app_state(&temp_dir);
        let match_code = "MATCH1".to_string();

        let draft_code = {
            let mut drafts = state.draft_sessions.lock().await;
            let (draft_code, _token, _seat) =
                drafts.create_draft(draft_config(), "Host".to_string());
            drafts
                .sessions
                .get_mut(&draft_code)
                .expect("draft")
                .active_matches
                .insert(
                    "m1".to_string(),
                    server_core::persist::MatchBinding::Lifetime(server_core::FullSessionKey {
                        game_code: match_code.clone(),
                        generation: 1,
                    }),
                );
            draft_code
        };

        let (tx, _rx) = crate::socket_mailbox::channel();
        state.connections.lock().await.insert(
            draft_code.clone(),
            HashMap::from([(PlayerId(0), tx.clone())]),
        );
        state.connections.lock().await.insert(
            match_code.clone(),
            HashMap::from([(PlayerId(0), tx.clone())]),
        );
        state.draft_spectators.lock().await.insert(
            draft_code.clone(),
            vec![(SpectatorVisibility::default(), tx.clone())],
        );
        state
            .game_spectators
            .lock()
            .await
            .insert(match_code.clone(), vec![tx.clone()]);
        {
            let mut lob = state.lobby.lock().await;
            lob.lobby_mut().register_game(
                &draft_code,
                RegisterGameRequest {
                    host_name: "Host".to_string(),
                    public: true,
                    ..Default::default()
                },
                &FixedEnv,
            );
        }

        // Reach guard: every map really is populated before the delete, so the
        // emptiness assertions below cannot pass on a fixture that never wired
        // anything up.
        assert!(state.connections.lock().await.contains_key(&draft_code));
        assert!(state.connections.lock().await.contains_key(&match_code));
        assert!(state
            .draft_spectators
            .lock()
            .await
            .contains_key(&draft_code));
        assert!(state.game_spectators.lock().await.contains_key(&match_code));
        assert!(state.lobby.lock().await.lobby_mut().has_game(&draft_code));
        let snapshot = {
            let mut drafts = state.draft_sessions.lock().await;
            drafts.handle_disconnect(&draft_code, 0, std::time::Instant::now());
            assert!(drafts.reconnect.is_disconnected(&draft_code, PlayerId(0)));
            drafts.sessions[&draft_code].to_persisted()
        };
        state
            .game_db
            .save_draft_session(&draft_code, &serde_json::to_string(&snapshot).unwrap())
            .unwrap();
        assert!(draft_rows(&state).contains(&draft_code));

        let response = super::admin_delete_draft(State(state.clone()), Path(draft_code.clone()))
            .await
            .into_response();
        assert_eq!(response.status(), axum::http::StatusCode::OK);

        assert!(!state
            .draft_sessions
            .lock()
            .await
            .sessions
            .contains_key(&draft_code));
        assert!(!state.connections.lock().await.contains_key(&draft_code));
        assert!(!state.connections.lock().await.contains_key(&match_code));
        assert!(!state
            .draft_spectators
            .lock()
            .await
            .contains_key(&draft_code));
        assert!(!state.game_spectators.lock().await.contains_key(&match_code));
        assert!(!state.lobby.lock().await.lobby_mut().has_game(&draft_code));
        assert!(!draft_rows(&state).contains(&draft_code));
        assert!(!state
            .draft_sessions
            .lock()
            .await
            .reconnect
            .is_disconnected(&draft_code, PlayerId(0)));
    }

    fn draft_rows(state: &AppState) -> Vec<String> {
        state
            .game_db
            .load_all_drafts()
            .expect("load rows")
            .into_iter()
            .map(|(code, _)| code)
            .collect()
    }

    fn scheduler(state: &AppState) -> crate::fifo_scheduler::FifoScheduler {
        crate::fifo_scheduler::FifoScheduler::over(
            &state.draft_sessions,
            &state.game_db,
            &state.connections,
            &state.draft_spectators,
            &state.lobby,
            &state.lobby_subscribers,
        )
    }

    fn row_of(state: &AppState, code: &str) -> Option<String> {
        state
            .game_db
            .load_all_drafts()
            .expect("load rows")
            .into_iter()
            .find_map(|(key, json)| (key == code).then_some(json))
    }

    async fn force_delete(state: &AppState, code: &str) -> axum::http::StatusCode {
        super::admin_delete_draft(State(state.clone()), Path(code.to_string()))
            .await
            .into_response()
            .status()
    }

    /// A legacy pod saved through the fence's install: its code.
    async fn installed_legacy_pod(state: &AppState) -> String {
        let scheduler = scheduler(state);
        let mut drafts = state.draft_sessions.lock().await;
        let staged = drafts
            .stage_public_legacy(
                draft_config(),
                "Host".to_string(),
                server_core::PersistedLobbyMeta {
                    host_name: "Host".to_string(),
                    public: true,
                    password: None,
                    timer_seconds: None,
                    start_when_full: true,
                    ranked: false,
                },
            )
            .expect("a legacy pod");
        crate::fifo_scheduler::install_staged_locked(&mut drafts, &scheduler, staged)
            .await
            .expect("saved and installed")
    }

    /// A force-delete deletes the row before it answers; while the delete
    /// fails it answers the failure and keeps the pod, on both flows.
    #[tokio::test]
    async fn a_force_delete_whose_row_delete_fails_keeps_the_pod() {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        let state = app_state(&temp_dir);
        let legacy = installed_legacy_pod(&state).await;
        let (fifo, _) = crate::fifo_scheduler::create_private_fifo(
            &scheduler(&state),
            crate::fifo_scheduler_tests::fifo_off_config(),
            (0..8).map(|seat| format!("P{seat}")).collect(),
        )
        .await
        .expect("a FIFO pod");
        let path = temp_dir.path().join("games.db");
        for code in [&legacy, &fifo] {
            assert!(row_of(&state, code).is_some(), "reach: {code} is saved");
            let conn = crate::fifo_scheduler_tests::fault_delete(&path, code);
            assert_eq!(
                force_delete(&state, code).await,
                axum::http::StatusCode::INTERNAL_SERVER_ERROR
            );
            assert!(state
                .draft_sessions
                .lock()
                .await
                .sessions
                .contains_key(code));
            assert!(row_of(&state, code).is_some());
            crate::fifo_scheduler_tests::release_delete(conn, code);
            assert_eq!(force_delete(&state, code).await, axum::http::StatusCode::OK);
            assert!(!state
                .draft_sessions
                .lock()
                .await
                .sessions
                .contains_key(code));
            assert_eq!(row_of(&state, code), None);
        }
    }

    /// A row the startup restore retained for recovery has no resident pod:
    /// its force-delete answers `404` and deletes nothing.
    #[tokio::test]
    async fn a_force_delete_never_deletes_a_retained_row() {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        let state = app_state(&temp_dir);
        state
            .game_db
            .save_draft_session("KEPT01", "not json")
            .unwrap();
        crate::restore_persisted_drafts(&scheduler(&state), 75).await;
        assert!(state.draft_sessions.lock().await.holds_code("KEPT01"));
        assert!(!state
            .draft_sessions
            .lock()
            .await
            .sessions
            .contains_key("KEPT01"));
        assert_eq!(
            force_delete(&state, "KEPT01").await,
            axum::http::StatusCode::NOT_FOUND
        );
        assert_eq!(row_of(&state, "KEPT01").as_deref(), Some("not json"));
    }

    /// After a force-delete and a reap neither pod nor row remains, and an
    /// action on the deleted code finds no pod.
    #[tokio::test]
    async fn a_removed_draft_leaves_no_row_and_no_pod() {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        let state = app_state(&temp_dir);
        let deleted = installed_legacy_pod(&state).await;
        let kept = installed_legacy_pod(&state).await;
        let reaped = installed_legacy_pod(&state).await;
        let (deleted_token, kept_row) = {
            let mut drafts = state.draft_sessions.lock().await;
            drafts.reconnect.grace_period = std::time::Duration::ZERO;
            drafts.mark_seat_departed(&reaped, 0, std::time::Instant::now());
            (
                drafts.sessions[&deleted].player_tokens[0].clone(),
                row_of(&state, &kept),
            )
        };
        assert_eq!(
            force_delete(&state, &deleted).await,
            axum::http::StatusCode::OK
        );
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        crate::sweep_draft_seat_expiry(
            &state.draft_sessions,
            &state.sessions,
            &state.connections,
            &state.draft_spectators,
            &state.game_spectators,
            &state.lobby,
            &state.lobby_subscribers,
            &state.game_db,
        )
        .await;
        for code in [&deleted, &reaped] {
            assert!(!state
                .draft_sessions
                .lock()
                .await
                .sessions
                .contains_key(code));
            assert_eq!(row_of(&state, code), None);
        }
        assert!(kept_row.is_some());
        assert_eq!(row_of(&state, &kept), kept_row);

        let (tx, mut rx) = crate::socket_mailbox::channel();
        {
            let scheduler = scheduler(&state);
            let mut drafts = state.draft_sessions.lock().await;
            let _ = crate::fifo_scheduler::answer_seat_command_locked(
                &mut drafts,
                &scheduler,
                &deleted,
                &deleted_token,
                None,
                server_core::protocol::DraftRequestId::try_from(1).unwrap(),
                draft_core::types::DraftAction::StartDraft,
                None,
                scheduler.clock.now_ms(),
                &tx,
            )
            .await;
        }
        match rx.try_recv() {
            Ok(crate::ServerMessage::DraftCommandRefused {
                refusal: server_core::protocol::DraftCommandRefusal::Rejected { reason },
                ..
            }) => assert!(reason.starts_with("Draft not found"), "{reason}"),
            other => panic!("expected the refusal, got {other:?}"),
        }
        assert_eq!(row_of(&state, &deleted), None);
    }

    /// Contract with the P2P draft host client (`hostDraftCode` in
    /// client/src/adapter/p2p-draft-host.ts). `G37RUJ` is what the client's
    /// code draw yields for the pinned draw 0xbbbbbbbb
    /// (p2pDraftHostPublicCode.test.ts asserts the same literal); `draft-bbbbbbbb`
    /// is the `draft-` + 8 hex identifier the host sent before that fix. The
    /// production handler must store the first and reject the second before
    /// storage (HTTP 400).
    #[tokio::test]
    async fn p2p_backup_store_accepts_client_draft_code_and_rejects_legacy_shape() {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        let state = app_state(&temp_dir);
        let request = |draft_code: &str| super::P2pBackupRequest {
            draft_code: draft_code.to_string(),
            host_peer_id: "host-peer-abc".to_string(),
            snapshot_json: r#"{"draftStarted":true}"#.to_string(),
        };

        let accepted = super::p2p_backup_store(State(state.clone()), axum::Json(request("G37RUJ")))
            .await
            .into_response();
        assert_eq!(accepted.status(), axum::http::StatusCode::OK);
        assert!(state
            .game_db
            .load_p2p_backup("G37RUJ")
            .expect("load")
            .is_some());

        let rejected =
            super::p2p_backup_store(State(state.clone()), axum::Json(request("draft-bbbbbbbb")))
                .await
                .into_response();
        assert_eq!(rejected.status(), axum::http::StatusCode::BAD_REQUEST);
        assert!(state
            .game_db
            .load_p2p_backup("draft-bbbbbbbb")
            .expect("load")
            .is_none());
    }

    /// A submitted deck is private to its seat until its match launches it, and
    /// the backup row is readable by any pod guest who can derive the host peer
    /// id. Posts a snapshot that carries EVERY retained copy of a deck (as an
    /// older or hostile client would send it, unredacted) through the production
    /// store handler, then reads it back through the production GET handler:
    /// neither the stored row nor the response may contain a deck marker. The
    /// client projection half is `p2pDraftHostBackupDeckPrivacy.test.ts`.
    /// Synthetic marker card names; no printed card's text is involved.
    #[tokio::test]
    async fn p2p_backup_get_never_returns_submitted_decks() {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        let state = app_state(&temp_dir);
        let markers = [
            "Marker Submitted",
            "Marker Sideboard",
            "Marker Launch",
            "Marker Guest Launch",
            "Marker Bo3",
            "Marker Command",
            "Marker Workspace",
            "Marker Fingerprint",
            "dmarker0001",
            "dmarker0002",
            "dmarker0003",
        ];
        let session = serde_json::json!({
            "submitted_decks": { "1": { "seat": 1, "main_deck": [markers[0]], "commanders": [] } },
            "pools": [[]],
        });
        let launch_decks = serde_json::json!({
            "player": { "main_deck": [markers[2]], "sideboard": [markers[1]], "commander": [] },
            "opponent": { "main_deck": [markers[2]], "sideboard": [], "commander": [] },
            "ai_decks": [],
        });
        let snapshot = serde_json::json!({
            "draftStarted": true,
            "draftSessionJson": session.to_string(),
            "deckSubmissionReceipts": [
                { "seat": 1, "submissionId": "s1", "payloadFingerprint": markers[7] }
            ],
            "matchLaunches": [
                { "matchId": "m1", "seat": 0, "launch": { "type": "HumanHost", "deckPayload": launch_decks } },
                { "matchId": "m1", "seat": 1, "launch": { "type": "HumanGuest", "localDeck": { "main_deck": [markers[3]] } } }
            ],
            "bo3State": [
                { "matchId": "m1", "gameNumber": 1, "decks": [{ "seat": 1, "main": [{ "name": markers[4], "count": 4 }], "sideboard": [] }] }
            ],
            "intergameCommands": [{
                "commandId": "c1",
                "payload": { "type": "SubmitSideboard", "main": [{ "name": markers[5], "count": 4 }], "sideboard": [] },
                "launchPayload": { "deckPayload": launch_decks },
                "launchDigest": markers[8],
                "payloadDigest": markers[9],
            }],
            "launchDigests": [{ "matchId": "m1", "seat": 1, "digest": markers[10] }],
            "perSeatWorkspaceSnapshots": { "1": { "virtualBasics": [{ "name": markers[6] }] } },
        });

        let stored = super::p2p_backup_store(
            State(state.clone()),
            axum::Json(super::P2pBackupRequest {
                draft_code: "G37RUJ".to_string(),
                host_peer_id: "host-peer-abc".to_string(),
                snapshot_json: snapshot.to_string(),
            }),
        )
        .await
        .into_response();
        assert_eq!(stored.status(), axum::http::StatusCode::OK);

        let (_, row, _) = state
            .game_db
            .load_p2p_backup("G37RUJ")
            .expect("load")
            .expect("row stored");
        for marker in markers {
            assert!(!row.contains(marker), "stored row leaks {marker}");
        }

        // A pod guest knows the host peer id and the draft code.
        let response = super::p2p_backup_get(
            State(state.clone()),
            Path("G37RUJ".to_string()),
            axum::extract::Query(super::P2pBackupGetQuery {
                host_peer_id: "host-peer-abc".to_string(),
            }),
        )
        .await
        .into_response();
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        let body = String::from_utf8(body.to_vec()).expect("utf8");
        // Reach guard: a real snapshot came back.
        assert!(body.contains("draftStarted"));
        for marker in markers {
            assert!(!body.contains(marker), "GET response leaks {marker}");
        }
        assert!(!body.contains("payloadFingerprint"));
    }
}
