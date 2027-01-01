//! Exercise ordered Full publications through real WebSocket connections.
//! Codec peers retain an independent receiver baseline. Resync race tests use
//! instance-scoped gates and ordinary application FIFO fences, never sleeps or
//! heartbeat replies, to establish completion and publication ownership.
//! Seat recovery parity includes actual elimination and recorded turn-rewind
//! metadata, with non-empty reference guards before structural comparison.
//! Lifecycle coverage follows real reconnect/join/action/takeback routes and
//! complete projected Envelopes, including independent mixed-client histories.
//! Visibility revocation deliberately arranges only its public-reveal premise;
//! real zone cleanup/finalization and same-socket publication must deliver Delta.
//! Default tests are bounded lifecycle smokes. Ignored `codec_complete_game_*`
//! tests instead finish 60-land games by natural empty-library losses, driving
//! engine-provided opening/cleanup/pass choices over actual sockets (no AI,
//! concessions, truncated libraries or injected terminal state). They cover
//! absent/unknown/negotiated/mixed capabilities, two/four seats, plain/gzip,
//! two spectators, recipient-local recovery, fresh reconnect epochs, exact final
//! projections and all-epoch state-byte totals from the public metrics handler.
//! Run explicitly with `cargo test --locked --profile server-release -p phase-server
//! --bin phase-server game_executor::network_tests::codec_complete_game_
//! -- --ignored --nocapture --test-threads=1`.
//! The separate resource module reuses a completed live game's six terminal
//! projections; land-only completion is not a representative combat workload.

use engine::game::object_reads::Reader;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use engine::types::actions::{GameAction, MulliganChoice};
use engine::types::format::FormatConfig;
use engine::types::player::PlayerId;
use phase_ai::config::{create_config_for_players, AiDifficulty, Platform};
use server_core::protocol::{ClientMessage, DeckChoice, DeckData, ServerMessage};
use server_core::session::GameSession;
use server_core::FullSessionKey;

use crate::game_submission_tests::{
    basic_land_test_database, connect_and_hello, connect_and_hello_with, reconnect_started_game,
};
use crate::issue_4548_full_create_tests::{recv_server_message, send_test_message, spawn_server};
use crate::socket_test_hooks::run_async_test;

use super::GameExecutor;

type ClientSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
async fn receive_wire_json(socket: &mut ClientSocket) -> String {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::Message;
    loop {
        let json = match socket.next().await.unwrap().unwrap() {
            Message::Text(text) => text.to_string(),
            // Server snapshots are not subject to the 64 KiB C->S command cap.
            Message::Binary(bytes) => {
                crate::wire::decode_client_envelope(bytes.to_vec(), 16 * 1024 * 1024)
                    .await
                    .unwrap()
            }
            Message::Ping(_) | Message::Pong(_) => continue,
            frame => panic!("expected an application reply on a live socket, got {frame:?}"),
        };
        return json;
    }
}

async fn receive_wire_message(socket: &mut ClientSocket) -> ServerMessage {
    serde_json::from_str(&receive_wire_json(socket).await).unwrap()
}

struct NativeTable {
    url: String,
    server: tokio::task::JoinHandle<()>,
    _directory: tempfile::TempDir,
    app: crate::AppState,
    key: FullSessionKey,
    tokens: Vec<String>,
}

impl NativeTable {
    async fn new() -> Self {
        Self::with_parallelism(NonZeroUsize::MIN).await
    }

    async fn with_parallelism(parallelism: NonZeroUsize) -> Self {
        Self::with_executor(GameExecutor::new(parallelism)).await
    }

    async fn with_executor(game_executor: GameExecutor) -> Self {
        Self::with_player_count(game_executor, 4).await
    }

    async fn with_player_count(game_executor: GameExecutor, player_count: u8) -> Self {
        assert!((2..=4).contains(&player_count));
        Self::seated(game_executor, player_count, FormatConfig::free_for_all()).await
    }

    async fn duel() -> Self {
        Self::seated(
            GameExecutor::new(NonZeroUsize::MIN),
            2,
            FormatConfig::standard(),
        )
        .await
    }

    /// A duel whose encoder writes no application frame over `max_frame_bytes`.
    async fn capped_duel(max_frame_bytes: usize) -> Self {
        let context = crate::ServerContext {
            limits: crate::Limits {
                max_frame_bytes,
                ..Default::default()
            },
            game_executor: GameExecutor::new(NonZeroUsize::MIN),
            ..Default::default()
        };
        Self::in_context(context, 2, FormatConfig::standard()).await
    }

    async fn seated(game_executor: GameExecutor, seats: u8, format: FormatConfig) -> Self {
        let context = crate::ServerContext {
            game_executor,
            ..Default::default()
        };
        Self::in_context(context, seats, format).await
    }

    async fn in_context(context: crate::ServerContext, seats: u8, format: FormatConfig) -> Self {
        let (url, server, directory, app) = spawn_server(
            crate::ServerMode::Full,
            crate::draft_pools::DraftPools::default(),
            Arc::new(basic_land_test_database()),
            context,
        )
        .await;
        let (key, tokens) = Self::start_game(&app, None, seats, format).await;
        Self {
            url,
            server,
            _directory: directory,
            app,
            key,
            tokens,
        }
    }

    /// Starts a full table in `app`, under the free game code `code` if given:
    /// its key and its seats' tokens.
    async fn start_game(
        app: &crate::AppState,
        code: Option<String>,
        seats: u8,
        format: FormatConfig,
    ) -> (FullSessionKey, Vec<String>) {
        let names = DeckData {
            main_deck: vec!["Network Test Land".to_string(); 60],
            ..Default::default()
        };
        let deck = crate::resolve_deck(&app.db, &app.combos, &names).unwrap();
        let mut manager = app.sessions.lock().await;
        let (code, token) = manager
            .create_game_n_players_with_code(
                deck.clone(),
                Some(DeckChoice::DeckList(Box::new(names.clone()))),
                "host".to_string(),
                None,
                seats,
                Default::default(),
                Some(format),
                code,
            )
            .unwrap();
        let session = manager.session_exclusive(&code).unwrap();
        let mut tokens = Vec::with_capacity(usize::from(seats));
        tokens.push(token);
        for seat in 1..seats {
            let (token, _) = session
                .join_with_reservation(
                    deck.clone(),
                    Some(DeckChoice::DeckList(Box::new(names.clone()))),
                    format!("guest-{seat}"),
                    None,
                )
                .unwrap();
            tokens.push(token);
        }
        session.set_card_names(app.db.card_names());
        session.start_game(&app.db).unwrap();
        crate::socket_test_hooks::elect_contest_winner_to_play(session);
        let key = crate::bind_full_session_key(&app.game_db, &code).unwrap();
        crate::initialize_full_runtime(&app.game_db, session, key.clone()).unwrap();
        (key, tokens)
    }

    async fn connect(&self, player: PlayerId) -> ClientSocket {
        self.dial(player, None, Vec::new()).await
    }

    /// A seat whose socket takes frames of any size, as the desktop bridge's does.
    async fn connect_uncapped(&self, player: PlayerId) -> ClientSocket {
        let config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
            .max_message_size(None)
            .max_frame_size(None);
        self.dial(player, Some(config), Vec::new()).await
    }

    /// A seat whose socket refuses frames over `cap`, as the desktop bridge's does.
    async fn connect_bridged(&self, player: PlayerId, cap: usize) -> ClientSocket {
        self.dial(player, Some(bridge_config(cap)), Vec::new())
            .await
    }

    /// [`Self::connect_bridged`] for a socket that negotiates chunked text frames.
    async fn connect_bridged_chunked(&self, player: PlayerId, cap: usize) -> ClientSocket {
        let chunked = vec![server_core::protocol::WireFormat::ChunkedTextV1];
        self.dial(player, Some(bridge_config(cap)), chunked).await
    }

    async fn dial(
        &self,
        player: PlayerId,
        config: Option<tokio_tungstenite::tungstenite::protocol::WebSocketConfig>,
        wire_formats: Vec<server_core::protocol::WireFormat>,
    ) -> ClientSocket {
        let mut socket = connect_and_hello_with(self.url.clone(), config, wire_formats).await;
        reconnect_started_game(
            &mut socket,
            &self.key.game_code,
            &self.tokens[usize::from(player.0)],
            self.key.clone(),
        )
        .await;
        socket
    }

    async fn connect_with_format(
        &self,
        player: PlayerId,
        format: Option<server_core::protocol::WireFormat>,
    ) -> ClientSocket {
        let Some(format) = format else {
            return self.connect(player).await;
        };
        let (mut socket, _) = tokio_tungstenite::connect_async(&self.url).await.unwrap();
        while !matches!(
            recv_server_message(&mut socket).await,
            ServerMessage::ServerHello { .. }
        ) {}
        send_test_message(
            &mut socket,
            &crate::issue_4548_full_create_tests::test_client_hello(vec![format]),
            false,
        )
        .await;
        send_test_message(
            &mut socket,
            &ClientMessage::Reconnect {
                game_code: self.key.game_code.clone(),
                player_token: self.tokens[usize::from(player.0)].clone(),
                full_key: self.key.clone(),
            },
            true,
        )
        .await;
        loop {
            match receive_wire_message(&mut socket).await {
                ServerMessage::GameStarted { your_player, .. } => {
                    assert_eq!(your_player, player);
                    break;
                }
                ServerMessage::Error { message, .. } => {
                    panic!("formatted reconnect failed: {message}")
                }
                _ => {}
            }
        }
        socket
    }

    async fn keep_all(&self) {
        let session = crate::lock_session(&self.app.sessions, &self.key.game_code)
            .await
            .unwrap();
        let (lease, ()) = self
            .app
            .context
            .game_executor
            .with_session(session, |session| {
                for token in session.player_tokens.clone() {
                    session
                        .handle_action_with_card_db_outcome(
                            &token,
                            GameAction::MulliganDecision {
                                choice: MulliganChoice::Keep,
                            },
                            None,
                        )
                        .unwrap();
                    session.advance_state_revision();
                }
            })
            .await;
        drop(lease);
    }
}

struct CodecPeer {
    socket: ClientSocket,
    baseline: Option<state_codec::WireState>,
    gzip: bool,
    /// Opt-in complete-game bookkeeping; old focused fixtures remain unchanged.
    observation: Option<StateReceipts>,
    pacing: Option<std::collections::VecDeque<tokio::time::Instant>>,
}

struct CodecReply {
    value: serde_json::Value,
    kind: Option<state_codec::FrameKind>,
    text: bool,
    /// Complete received payload before raw/gzip envelope decoding.
    payload_bytes: usize,
}

#[derive(Debug, Default)]
struct StateReceipts {
    /// full, delta, state_update, game_started; actual received payload bytes.
    bytes: [u64; 4],
    frames: [usize; 4],
}

impl StateReceipts {
    fn record(&mut self, reply: &CodecReply) {
        let slot = match reply.kind {
            Some(state_codec::FrameKind::Full) => Some(0),
            Some(state_codec::FrameKind::Delta) => Some(1),
            None => match reply.value["type"].as_str().unwrap() {
                "StateUpdate" => Some(2),
                "GameStarted" => Some(3),
                _ => None,
            },
        };
        if let Some(slot) = slot {
            self.bytes[slot] += reply.payload_bytes as u64;
            self.frames[slot] += 1;
        }
    }
}

impl CodecPeer {
    async fn next(&mut self) -> CodecReply {
        use futures_util::StreamExt;
        use tokio_tungstenite::tungstenite::Message;
        let (json, text, payload_bytes) = loop {
            match self.socket.next().await.unwrap().unwrap() {
                Message::Text(text) => {
                    let payload_bytes = text.len();
                    break (text.to_string(), true, payload_bytes);
                }
                Message::Binary(bytes) => {
                    assert!(self.gzip, "plain peer must receive text");
                    let payload_bytes = bytes.len();
                    break (
                        crate::wire::decode_client_envelope(bytes.to_vec(), 16 * 1024 * 1024)
                            .await
                            .unwrap(),
                        false,
                        payload_bytes,
                    );
                }
                Message::Ping(_) | Message::Pong(_) => continue,
                other => panic!("expected live application frame, got {other:?}"),
            }
        };
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        let reply = match value["type"].as_str().unwrap() {
            "Full" | "Delta" => {
                let frame = state_codec::Frame::from_bytes(json.as_bytes()).unwrap();
                let decoded = state_codec::decode(self.baseline.as_ref(), &frame).unwrap();
                let value = serde_json::from_slice(decoded.as_bytes()).unwrap();
                self.baseline = Some(decoded);
                CodecReply {
                    value,
                    kind: Some(frame.kind()),
                    text,
                    payload_bytes,
                }
            }
            _ => {
                // Keep typed validation on original legacy text: sorted Values
                // place data before the adjacent tag and buffer integer-keyed maps.
                let _: ServerMessage = serde_json::from_str(&json).unwrap();
                CodecReply {
                    value,
                    kind: None,
                    text,
                    payload_bytes,
                }
            }
        };
        if let Some(observation) = &mut self.observation {
            observation.record(&reply);
        }
        reply
    }

    async fn send(&mut self, message: &ClientMessage) {
        if let Some(sends) = &mut self.pacing {
            let window = Duration::from_secs(crate::RATE_LIMIT_WINDOW_SECS);
            loop {
                let now = tokio::time::Instant::now();
                while sends
                    .front()
                    .is_some_and(|sent| now.duration_since(*sent) >= window)
                {
                    sends.pop_front();
                }
                if sends.len() < 20 {
                    sends.push_back(now);
                    break;
                }
                tokio::time::sleep_until(*sends.front().unwrap() + window).await;
            }
        }
        send_test_message(&mut self.socket, message, self.gzip).await;
    }

    async fn state(&mut self) -> CodecReply {
        loop {
            let reply = self.next().await;
            match reply.value["type"].as_str().unwrap() {
                "StateUpdate" | "GameStarted" => return reply,
                "Error" | "ActionFailed" | "ActionRejected" => {
                    panic!("state request rejected: {}", reply.value)
                }
                _ => {}
            }
        }
    }

    /// Subscription is an ordinary application command, unlike Pong. A state
    /// arriving before this reply is either explicitly drained or a failure.
    async fn fence(&mut self, allow_state: bool) {
        self.send(&ClientMessage::SubscribeLobby).await;
        loop {
            let reply = self.next().await;
            match reply.value["type"].as_str().unwrap() {
                "LobbyUpdate" => break,
                "ServerHello" => panic!("unexpected second/redundant confirmation"),
                "StateUpdate" | "GameStarted" => {
                    assert!(allow_state, "unexpected state: {}", reply.value)
                }
                "Error" => panic!("application FIFO fence rejected: {}", reply.value),
                _ => {}
            }
        }
    }

    async fn denial(&mut self, expected: &str) {
        loop {
            let reply = self.next().await;
            match reply.value["type"].as_str().unwrap() {
                "Error" => {
                    assert_eq!(reply.value["data"]["message"], expected);
                    break;
                }
                "StateUpdate" | "GameStarted" => {
                    panic!("denied route disclosed state: {}", reply.value)
                }
                _ => {}
            }
        }
    }

    async fn resync(&mut self) -> CodecReply {
        self.send(&ClientMessage::ResyncState).await;
        let reply = self.state().await;
        assert_eq!(reply.kind, Some(state_codec::FrameKind::Full));
        assert_eq!(reply.value["type"], "StateUpdate");
        assert!(reply.value.get("command_id").is_none());
        assert_eq!(reply.value["data"]["events"], serde_json::json!([]));
        assert!(reply.value["data"].get("log_entries").is_none());
        reply
    }
}

async fn codec_hello(url: &str, gzip: bool, offers: Option<serde_json::Value>) -> CodecPeer {
    use futures_util::SinkExt;
    use tokio_tungstenite::tungstenite::Message;
    let (socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let mut peer = CodecPeer {
        socket,
        baseline: None,
        gzip,
        observation: None,
        pacing: None,
    };
    let initial = peer.next().await;
    assert!(initial.text, "initial ServerHello must be text");
    assert_eq!(initial.value["type"], "ServerHello");
    assert!(initial.value["data"].get("selected_state_codec").is_none());
    let full = initial.value["data"]["mode"] == "Full";
    if full {
        assert_eq!(
            initial.value["data"]["state_codecs"],
            serde_json::json!(["StateCodecV1"])
        );
    } else {
        assert!(initial.value["data"].get("state_codecs").is_none());
    }
    let mut hello = serde_json::to_value(crate::issue_4548_full_create_tests::test_client_hello(
        if gzip {
            vec![server_core::protocol::WireFormat::GzipEnvelopeV1]
        } else {
            Vec::new()
        },
    ))
    .unwrap();
    let selected = full
        && offers.as_ref().is_some_and(|offers| {
            offers
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry == "StateCodecV1")
        });
    if let Some(offers) = offers {
        hello["data"]["state_codecs"] = offers;
    }
    peer.socket
        .send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    if selected {
        let confirmation = peer.next().await;
        assert!(
            confirmation.text,
            "codec confirmation must remain text with gzip selected"
        );
        assert_eq!(confirmation.value["type"], "ServerHello");
        assert_eq!(
            confirmation.value["data"]["selected_state_codec"],
            "StateCodecV1"
        );
        let mut metadata = confirmation.value;
        metadata["data"]
            .as_object_mut()
            .unwrap()
            .remove("selected_state_codec");
        assert_eq!(
            metadata, initial.value,
            "both hellos share metadata authority"
        );
    }
    peer
}

async fn codec_seat(table: &NativeTable, player: PlayerId, gzip: bool) -> CodecPeer {
    let mut peer = codec_hello(&table.url, gzip, Some(serde_json::json!(["StateCodecV1"]))).await;
    peer.send(&ClientMessage::Reconnect {
        game_code: table.key.game_code.clone(),
        player_token: table.tokens[usize::from(player.0)].clone(),
        full_key: table.key.clone(),
    })
    .await;
    let started = peer.state().await;
    assert_eq!(started.kind, Some(state_codec::FrameKind::Full));
    assert_eq!(started.value["type"], "GameStarted");
    assert_projection(&started.value, &table.key, player);
    peer
}

async fn codec_spectator(table: &NativeTable, gzip: bool) -> CodecPeer {
    let mut peer = codec_hello(&table.url, gzip, Some(serde_json::json!(["StateCodecV1"]))).await;
    peer.send(&ClientMessage::SpectatorJoin {
        game_code: table.key.game_code.clone(),
    })
    .await;
    let started = peer.state().await;
    assert_eq!(started.kind, Some(state_codec::FrameKind::Full));
    assert_projection(&started.value, &table.key, crate::SPECTATOR_PLAYER_ID);
    peer
}

fn assert_projection(value: &serde_json::Value, key: &FullSessionKey, viewer: PlayerId) {
    match value["type"].as_str() {
        Some("GameStarted" | "StateUpdate") => {}
        _ => panic!("not projected state: {:?}", value["type"]),
    }
    assert_eq!(
        value["data"]["full_key"],
        serde_json::to_value(key).unwrap()
    );
    assert_eq!(
        value["data"]["state"]["viewer_projection"],
        serde_json::to_value(viewer).unwrap()
    );
}

async fn current_action(table: &NativeTable) -> (PlayerId, GameAction) {
    let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
        .await
        .unwrap();
    assert!(
        session.ai_seats.is_empty(),
        "lease tests must not have AI work"
    );
    let actor = server_core::acting_players(&session.state)[0];
    let decision = crate::DecisionSnapshot::from_state(&session.state);
    let action = decision
        .legal_actions
        .iter()
        .find(|action| matches!(action, GameAction::PassPriority))
        .or_else(|| decision.legal_actions.first())
        .expect("engine-supplied legal action")
        .clone();
    (actor, action)
}

/// Compose the ordinary publication builders independently of the resync path.
fn state_update_reference(session: &GameSession, viewer: Option<PlayerId>) -> serde_json::Value {
    let key = &session.full_runtime.as_ref().unwrap().key;
    let message = match viewer {
        Some(player) => {
            let decision = session
                .game_started
                .then(|| crate::DecisionSnapshot::from_state(&session.state));
            let source = super::StateUpdateSource {
                revision: session.state_revision,
                state: &session.state,
                events: std::borrow::Cow::Borrowed(&[]),
                log_entries: &[],
                saying: false,
                decision: decision.as_ref().map(Into::into),
            };
            source.admissible().unwrap();
            crate::build_state_update_message(
                &source,
                key,
                player,
                session.rewind_options(),
                &session.state.eliminated_players,
            )
        }
        None => crate::build_spectator_state_update_message(
            key,
            &session.state,
            &[],
            &[],
            session.state_revision,
        )
        .unwrap(),
    };
    serde_json::to_value(message).unwrap()
}

async fn resync_reference(
    table: &NativeTable,
    viewer: Option<PlayerId>,
) -> (serde_json::Value, serde_json::Value, u64) {
    let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
        .await
        .unwrap();
    let revision = session.state_revision;
    let state = serde_json::to_value(&session.state).unwrap();
    let reference = state_update_reference(&session, viewer);
    (reference, state, revision)
}

#[test]
fn codec_confirmation_precedes_state() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(20), async {
            table.keep_all().await;
            // Recompute the engine-supplied actor/action after each real action.
            for gzip in [false, true] {
                let (actor, action) = current_action(&table).await;
                let mut peer = codec_seat(&table, actor, gzip).await;
                peer.resync().await; // StateUpdate baseline, distinct from bootstrap.
                peer.fence(false).await;
                // Redundant hellos cannot reset the encoder's delivered baseline.
                peer.send(&crate::issue_4548_full_create_tests::test_client_hello(
                    Vec::new(),
                ))
                .await;
                peer.send(&ClientMessage::Action {
                    action: action.clone(),
                })
                .await;
                let update = peer.state().await;
                assert_eq!(update.kind, Some(state_codec::FrameKind::Delta));
                assert_projection(&update.value, &table.key, actor);
                peer.socket.close(None).await.unwrap();
            }
        })
        .await;
        table.server.abort();
        outcome.expect("negotiated production publication");
    });
}

/// A seated channel may also register as spectator of the same game. Both
/// routes stay installed; a publication must deliver the seat projection once,
/// not a second, spectator-projected copy beside it.
#[test]
fn codec_seated_socket_spectating_gets_only_the_seat_frame() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(30), async {
            table.keep_all().await;
            let mut seat = codec_seat(&table, PlayerId(0), false).await;
            seat.fence(false).await;
            seat.send(&ClientMessage::SpectatorJoin {
                game_code: table.key.game_code.clone(),
            })
            .await;
            // The explicit join keeps its bootstrap: one spectator projection.
            let bootstrap = seat.state().await;
            assert_eq!(bootstrap.kind, Some(state_codec::FrameKind::Full));
            assert_projection(&bootstrap.value, &table.key, crate::SPECTATOR_PLAYER_ID);
            seat.fence(false).await;
            lifecycle_publication(&table, &table.key, |_| {}).await;
            let update = seat.state().await;
            assert_projection(&update.value, &table.key, PlayerId(0));
            // Exactly one frame: a spectator copy would be queued before this
            // fence's LobbyUpdate and would panic there.
            seat.fence(false).await;
        })
        .await;
        table.server.abort();
        outcome.expect("a seated socket receives only its seat frame");
    });
}

/// A channel that spectates and then reconnects into a seat keeps both routes;
/// the seat projection must still be the only frame delivered.
#[test]
fn codec_spectator_reconnecting_as_seat_gets_only_the_seat_frame() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(30), async {
            table.keep_all().await;
            let mut peer = codec_spectator(&table, false).await;
            peer.fence(false).await;
            peer.send(&ClientMessage::Reconnect {
                game_code: table.key.game_code.clone(),
                player_token: table.tokens[0].clone(),
                full_key: table.key.clone(),
            })
            .await;
            let bootstrap = peer.state().await;
            assert_eq!(bootstrap.kind, Some(state_codec::FrameKind::Full));
            assert_projection(&bootstrap.value, &table.key, PlayerId(0));
            peer.fence(false).await;
            lifecycle_publication(&table, &table.key, |_| {}).await;
            let update = peer.state().await;
            assert_projection(&update.value, &table.key, PlayerId(0));
            // Exactly one frame: the retained spectator registration must not
            // publish a second copy under the live seat route.
            peer.fence(false).await;
        })
        .await;
        table.server.abort();
        outcome.expect("a spectator that takes a seat receives only the seat frame");
    });
}

/// The spectator registration survives a seat attach, so losing the seat route
/// (here, a reconnect on another socket) falls back to spectator frames.
#[test]
fn codec_lost_seat_route_falls_back_to_spectator_frames() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(30), async {
            table.keep_all().await;
            let mut peer = codec_seat(&table, PlayerId(1), false).await;
            peer.fence(false).await;
            peer.send(&ClientMessage::SpectatorJoin {
                game_code: table.key.game_code.clone(),
            })
            .await;
            let bootstrap = peer.state().await;
            assert_eq!(bootstrap.kind, Some(state_codec::FrameKind::Full));
            assert_projection(&bootstrap.value, &table.key, crate::SPECTATOR_PLAYER_ID);
            peer.fence(false).await;
            // The reconnect moves the seat route to another channel; this one
            // keeps only its spectator registration.
            let mut replacement = codec_seat(&table, PlayerId(1), false).await;
            replacement.fence(false).await;
            lifecycle_publication(&table, &table.key, |_| {}).await;
            let seat_update = replacement.state().await;
            assert_projection(&seat_update.value, &table.key, PlayerId(1));
            let spectator_update = peer.state().await;
            assert_projection(
                &spectator_update.value,
                &table.key,
                crate::SPECTATOR_PLAYER_ID,
            );
            replacement.fence(false).await;
            peer.fence(false).await;
        })
        .await;
        table.server.abort();
        outcome.expect("a channel without a seat route receives spectator frames");
    });
}

/// Lobby pruning removes routes without the session lease. A seat route removed
/// after its frame was enqueued must not let the same publication follow as a
/// spectator frame; the next publication falls back.
#[test]
fn codec_seat_route_removed_before_flush_does_not_repeat_the_publication() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(30), async {
            table.keep_all().await;
            let mut peer = codec_seat(&table, PlayerId(0), false).await;
            peer.fence(false).await;
            peer.send(&ClientMessage::SpectatorJoin {
                game_code: table.key.game_code.clone(),
            })
            .await;
            let bootstrap = peer.state().await;
            assert_projection(&bootstrap.value, &table.key, crate::SPECTATOR_PLAYER_ID);
            peer.fence(false).await;
            let connections = table.app.connections.clone();
            let code = table.key.game_code.clone();
            lifecycle_publication_before_flush(&table, &table.key, |_| {}, async move {
                connections
                    .lock()
                    .await
                    .get_mut(&code)
                    .unwrap()
                    .remove(&PlayerId(0))
                    .unwrap();
            })
            .await;
            let update = peer.state().await;
            assert_projection(&update.value, &table.key, PlayerId(0));
            peer.fence(false).await;
            lifecycle_publication(&table, &table.key, |_| {}).await;
            let fallback = peer.state().await;
            assert_projection(&fallback.value, &table.key, crate::SPECTATOR_PLAYER_ID);
            peer.fence(false).await;
        })
        .await;
        table.server.abort();
        outcome.expect("one publication reaches one channel once");
    });
}

/// Seat precedence filters the seated channel only; a separate spectator of the
/// same game keeps its own frame.
#[test]
fn codec_other_spectator_still_receives_its_frame() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(30), async {
            table.keep_all().await;
            let mut seat = codec_seat(&table, PlayerId(0), false).await;
            seat.fence(false).await;
            seat.send(&ClientMessage::SpectatorJoin {
                game_code: table.key.game_code.clone(),
            })
            .await;
            let bootstrap = seat.state().await;
            assert_projection(&bootstrap.value, &table.key, crate::SPECTATOR_PLAYER_ID);
            seat.fence(false).await;
            let mut spectator = codec_spectator(&table, false).await;
            spectator.fence(false).await;
            lifecycle_publication(&table, &table.key, |_| {}).await;
            let seat_update = seat.state().await;
            assert_projection(&seat_update.value, &table.key, PlayerId(0));
            let spectator_update = spectator.state().await;
            assert_projection(
                &spectator_update.value,
                &table.key,
                crate::SPECTATOR_PLAYER_ID,
            );
            seat.fence(false).await;
            spectator.fence(false).await;
        })
        .await;
        table.server.abort();
        outcome.expect("an unrelated spectator keeps receiving spectator frames");
    });
}

#[test]
fn codec_absent_and_unknown_remain_legacy() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(20), async {
            table.keep_all().await;
            for gzip in [false, true] {
                for offers in [None, Some(serde_json::json!(["FutureCodecV9"]))] {
                    let (actor, action) = current_action(&table).await;
                    let mut peer = codec_hello(&table.url, gzip, offers).await;
                    peer.fence(false).await; // no second hello before app completion
                    peer.send(&ClientMessage::Reconnect {
                        game_code: table.key.game_code.clone(),
                        player_token: table.tokens[usize::from(actor.0)].clone(),
                        full_key: table.key.clone(),
                    })
                    .await;
                    let started = peer.state().await;
                    assert!(started.kind.is_none());
                    assert_eq!(started.value["type"], "GameStarted");
                    peer.send(&ClientMessage::Action { action }).await;
                    let update = peer.state().await;
                    assert!(update.kind.is_none());
                    assert_eq!(update.value["type"], "StateUpdate");
                    assert_projection(&update.value, &table.key, actor);
                    peer.send(&ClientMessage::ResyncState).await;
                    loop {
                        let reply = peer.next().await;
                        if reply.value["type"] == "Error" {
                            break;
                        }
                        assert!(reply.kind.is_none());
                        assert_ne!(reply.value["type"], "StateUpdate");
                    }
                    peer.fence(false).await;
                    peer.socket.close(None).await.unwrap();
                }
            }
        })
        .await;
        table.server.abort();
        outcome.expect("legacy negotiated omissions");
    });
}

#[test]
fn codec_player_resync_full_then_delta() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(20), async {
            table.keep_all().await;
            let (actor, action) = current_action(&table).await;
            let mut peer = codec_seat(&table, actor, false).await;
            let other = PlayerId((actor.0 + 1) % 4);
            let mut other_peer = codec_seat(&table, other, false).await;
            let mut spectator = codec_spectator(&table, false).await;
            peer.resync().await;
            peer.fence(false).await;
            other_peer.fence(true).await;
            spectator.fence(true).await;
            let (reference, state_before, revision) = resync_reference(&table, Some(actor)).await;
            assert!(!reference["data"]["legal_actions"]
                .as_array()
                .unwrap()
                .is_empty());
            peer.baseline = None; // receiver recovery cannot use the lost baseline
            let recovered = peer.resync().await;
            assert_eq!(
                recovered.value, reference,
                "separately built envelopes compared structurally"
            );
            assert_projection(&recovered.value, &table.key, actor);
            assert!(!recovered.value["data"]["legal_actions"]
                .as_array()
                .unwrap()
                .is_empty());
            let (_, state_after, after_revision) = resync_reference(&table, Some(actor)).await;
            assert_eq!(state_after, state_before);
            assert_eq!(after_revision, revision);
            other_peer.fence(false).await;
            spectator.fence(false).await;
            peer.send(&ClientMessage::Action { action }).await;
            let update = peer.state().await;
            assert_eq!(update.kind, Some(state_codec::FrameKind::Delta));
            assert!(update.value["data"]["state_revision"].as_u64().unwrap() > revision);
            for other in [&mut other_peer, &mut spectator] {
                let publication = other.state().await;
                assert!(
                    publication.value["data"]["state_revision"]
                        .as_u64()
                        .unwrap()
                        > revision
                );
            }
        })
        .await;
        table.server.abort();
        outcome.expect("recipient-local recovery and publication");
    });
}

#[test]
fn codec_player_resync_preserves_elimination_and_rewinds() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(20), async {
            table.keep_all().await;
            let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                .await
                .unwrap();
            let (lease, ()) = table
                .app
                .context
                .game_executor
                .with_session(session, |session| {
                    // Match the existing SingleUser takeback fixture: stamp the
                    // deployment policy before any action.
                    session.set_hosting(server_core::session::HostingMode::SingleUser);
                })
                .await;
            drop(lease);

            let viewer = PlayerId(0);
            let eliminated = PlayerId(2);
            let mut peer = codec_seat(&table, viewer, false).await;
            let mut conceding = codec_seat(&table, eliminated, false).await;
            peer.fence(true).await;
            conceding.fence(true).await;
            conceding.send(&ClientMessage::Concede).await;
            let publication = peer.state().await;
            assert_eq!(
                publication.value["data"]["eliminated_players"],
                serde_json::json!([eliminated]),
                "the real concession must publish before recovery"
            );
            peer.fence(false).await;
            conceding.fence(true).await;

            // A real concession retires takeback history, so capture the
            // turn boundary after it.
            let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                .await
                .unwrap();
            let (lease, ()) = table
                .app
                .context
                .game_executor
                .with_session(session, |session| {
                    let starting_turn = session.state.turn_number;
                    for _ in 0..400 {
                        if session.state.turn_number > starting_turn {
                            return;
                        }
                        // Cleanup can require discarding before the next turn.
                        // Follow the engine's decision instead of assuming priority.
                        let decision = crate::DecisionSnapshot::from_state(&session.state);
                        let action = decision
                            .legal_actions
                            .iter()
                            .find(|action| matches!(action, GameAction::PassPriority))
                            .or_else(|| decision.legal_actions.first())
                            .expect("engine-supplied action to reach the next turn")
                            .clone();
                        let actor = server_core::acting_players(&session.state)[0];
                        let token = session.player_tokens[usize::from(actor.0)].clone();
                        session
                            .handle_action_with_card_db_outcome(&token, action, None)
                            .expect("drive the real turn-boundary capture path");
                        session.advance_state_revision();
                    }
                    panic!("fixture never reached the next turn");
                })
                .await;
            drop(lease);

            let (reference, state_before, revision) = resync_reference(&table, Some(viewer)).await;
            assert!(
                !reference["data"]["eliminated_players"]
                    .as_array()
                    .unwrap()
                    .is_empty(),
                "reach guard: the independent reference must contain an eliminated seat"
            );
            assert!(
                !reference["data"]["rewind_targets"]
                    .as_array()
                    .unwrap()
                    .is_empty(),
                "reach guard: SingleUser action transitions must record a turn boundary"
            );
            peer.baseline = None;
            let recovered = peer.resync().await;
            assert_projection(&recovered.value, &table.key, viewer);
            assert_eq!(
                recovered.value["data"]["eliminated_players"],
                reference["data"]["eliminated_players"],
                "recovered Full must preserve eliminated seats"
            );
            assert_eq!(
                recovered.value["data"]["rewind_targets"], reference["data"]["rewind_targets"],
                "recovered Full must preserve recorded rewind targets"
            );
            assert_eq!(
                recovered.value, reference,
                "resync must match the independent ordinary publication builders"
            );
            let (_, state_after, after_revision) = resync_reference(&table, Some(viewer)).await;
            assert_eq!(state_after, state_before);
            assert_eq!(after_revision, revision);
        })
        .await;
        table.server.abort();
        outcome.expect("seat recovery preserves elimination and rewind metadata");
    });
}

#[test]
fn codec_spectator_resync_authority() {
    run_async_test(|| async {
        use crate::socket_test_hooks::ResyncPoint;
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(20), async {
            table.keep_all().await;
            let mut peer = codec_seat(&table, PlayerId(0), false).await;
            peer.send(&ClientMessage::SpectatorJoin {
                game_code: table.key.game_code.clone(),
            })
            .await;
            assert_projection(
                &peer.state().await.value,
                &table.key,
                crate::SPECTATOR_PLAYER_ID,
            );
            let seated = peer.resync().await;
            assert_projection(&seated.value, &table.key, PlayerId(0));
            // Reject the seat at its FINAL fence, not merely before projection.
            let built = table
                .app
                .context
                .socket_hooks
                .arm_resync(ResyncPoint::Built);
            peer.send(&ClientMessage::ResyncState).await;
            built.entered.notified().await;
            let old_route = table
                .app
                .connections
                .lock()
                .await
                .get_mut(&table.key.game_code)
                .unwrap()
                .remove(&PlayerId(0))
                .unwrap();
            built.release.notify_one();
            let public = peer.state().await;
            assert_eq!(public.kind, Some(state_codec::FrameKind::Full));
            assert_projection(&public.value, &table.key, crate::SPECTATOR_PLAYER_ID);
            let (reference, _, _) = resync_reference(&table, None).await;
            assert_eq!(
                public.value, reference,
                "spectator structural projection parity"
            );
            assert_eq!(public.value["data"]["legal_actions"], serde_json::json!([]));
            assert!(public.value["data"].get("rewind_targets").is_none());
            assert!(public.value.get("command_id").is_none());
            assert_eq!(public.value["data"]["events"], serde_json::json!([]));
            assert!(public.value["data"].get("log_entries").is_none());
            // A stale seat route still builds, is rejected at its final fence, and falls back to the spectator view without disclosing hand data.
            peer.baseline = None;
            assert_projection(
                &peer.resync().await.value,
                &table.key,
                crate::SPECTATOR_PLAYER_ID,
            );
            // Invalidate the token before projection so Built belongs to the
            // spectator attempt, not the rejected seat attempt above.
            {
                let mut session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                    .await
                    .unwrap();
                session.player_tokens[0].clear();
                assert_eq!(session.player_for_token(&table.tokens[0]), None);
            }
            let built = table
                .app
                .context
                .socket_hooks
                .arm_resync(ResyncPoint::Built);
            peer.send(&ClientMessage::ResyncState).await;
            built.entered.notified().await;
            let membership = table
                .app
                .game_spectators
                .lock()
                .await
                .remove(&table.key.game_code)
                .unwrap();
            built.release.notify_one();
            peer.denial(crate::FULL_SOCKET_AUTHORITY_REJECTION).await;
            peer.fence(false).await;
            {
                let mut session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                    .await
                    .unwrap();
                session.player_tokens[0] = table.tokens[0].clone();
            }
            table
                .app
                .game_spectators
                .lock()
                .await
                .insert(table.key.game_code.clone(), membership);
            assert_projection(
                &peer.resync().await.value,
                &table.key,
                crate::SPECTATOR_PLAYER_ID,
            );
            // Keep the original seat invalid while observing ordinary public deltas.
            drop(old_route);
            let (actor, action) = current_action(&table).await;
            let mut acting = codec_seat(&table, actor, false).await;
            peer.fence(true).await;
            peer.resync().await;
            acting.send(&ClientMessage::Action { action }).await;
            let update = peer.state().await;
            assert_eq!(update.kind, Some(state_codec::FrameKind::Delta));
            assert_projection(&update.value, &table.key, crate::SPECTATOR_PLAYER_ID);
        })
        .await;
        table.server.abort();
        outcome.expect("live seat precedence and independently authorized spectator fallback");
    });
}

#[test]
fn codec_resync_rejects_stale_routes() {
    run_async_test(|| async {
        use crate::socket_test_hooks::ResyncPoint;
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(20), async {
            table.keep_all().await;
            let mut unattached =
                codec_hello(&table.url, false, Some(serde_json::json!(["StateCodecV1"]))).await;
            unattached.send(&ClientMessage::ResyncState).await;
            unattached
                .denial(crate::FULL_SOCKET_AUTHORITY_REJECTION)
                .await;
            unattached.fence(false).await;
            // A denied request must release admission so this socket can recover after attach.
            unattached
                .send(&ClientMessage::Reconnect {
                    game_code: table.key.game_code.clone(),
                    player_token: table.tokens[0].clone(),
                    full_key: table.key.clone(),
                })
                .await;
            unattached.state().await;
            unattached.resync().await;
            let mut other = codec_seat(&table, PlayerId(1), false).await;
            unattached.fence(true).await;
            let built = table
                .app
                .context
                .socket_hooks
                .arm_resync(ResyncPoint::Built);
            unattached.send(&ClientMessage::ResyncState).await;
            built.entered.notified().await;
            {
                let mut routes = table.app.connections.lock().await;
                let players = routes.get_mut(&table.key.game_code).unwrap();
                let replacement = players.get(&PlayerId(1)).unwrap().clone();
                players.insert(PlayerId(0), replacement);
            }
            built.release.notify_one();
            unattached
                .denial(crate::FULL_SOCKET_AUTHORITY_REJECTION)
                .await;
            unattached.fence(false).await;
            other.fence(true).await;
            let mut current = codec_seat(&table, PlayerId(0), false).await;
            current.resync().await;
            unattached.send(&ClientMessage::ResyncState).await;
            unattached
                .denial(crate::FULL_SOCKET_AUTHORITY_REJECTION)
                .await;
            unattached.fence(false).await;
            // A current channel is insufficient when its token now holds a seat
            // whose route is another socket.
            {
                let mut session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                    .await
                    .unwrap();
                session.player_tokens.swap(0, 1);
            }
            current.send(&ClientMessage::ResyncState).await;
            current.denial(crate::FULL_SOCKET_AUTHORITY_REJECTION).await;
            current.fence(false).await;
            {
                let mut session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                    .await
                    .unwrap();
                session.player_tokens.swap(0, 1);
            }
            current.resync().await;
            assert!(table
                .app
                .sessions
                .lock()
                .await
                .remove_game(&table.key.game_code));
            current.send(&ClientMessage::ResyncState).await;
            current.denial(crate::FULL_SOCKET_AUTHORITY_REJECTION).await;
            current.fence(false).await;
        })
        .await;
        table.server.abort();
        outcome.expect("stale routes cannot disclose projected state");
    });
}

#[test]
fn codec_resync_rejects_session_removed_after_build() {
    run_async_test(|| async {
        use crate::socket_test_hooks::ResyncPoint;
        for viewer in [Some(PlayerId(0)), None] {
            let table = NativeTable::new().await;
            let outcome = tokio::time::timeout(Duration::from_secs(20), async {
                table.keep_all().await;
                let mut peer = match viewer {
                    Some(player) => codec_seat(&table, player, false).await,
                    None => codec_spectator(&table, false).await,
                };
                let audience = viewer.unwrap_or(crate::SPECTATOR_PLAYER_ID);
                assert_projection(&peer.resync().await.value, &table.key, audience);
                peer.fence(false).await;
                let route = match viewer {
                    Some(player) => {
                        table.app.connections.lock().await[&table.key.game_code][&player].clone()
                    }
                    None => table.app.game_spectators.lock().await[&table.key.game_code][0].clone(),
                };
                let built = table
                    .app
                    .context
                    .socket_hooks
                    .arm_resync(ResyncPoint::Built);
                peer.send(&ClientMessage::ResyncState).await;
                built.entered.notified().await;
                assert_eq!(
                    built.snapshot.lock().as_ref().map(|(key, _)| key),
                    Some(&table.key),
                );
                // Retirement does not need the retained publication lease and
                // deliberately leaves the authorized route itself untouched.
                assert!(table
                    .app
                    .sessions
                    .lock()
                    .await
                    .remove_game(&table.key.game_code));
                let route_present = match viewer {
                    Some(player) => table.app.connections.lock().await[&table.key.game_code]
                        [&player]
                        .same_channel(&route),
                    None => table.app.game_spectators.lock().await[&table.key.game_code]
                        .iter()
                        .any(|sender| sender.same_channel(&route)),
                };
                assert!(route_present && !route.is_closed());
                built.release.notify_one();
                peer.denial(crate::FULL_SOCKET_AUTHORITY_REJECTION).await;
                peer.fence(false).await;

                // The same denied socket can attach to a current game and
                // recover, proving both the final fence and admission release.
                let (recovery_key, mut host) = codec_create(&table, 2).await;
                let mut guest =
                    codec_hello(&table.url, false, Some(serde_json::json!(["StateCodecV1"]))).await;
                guest
                    .send(&ClientMessage::JoinGame {
                        game_code: recovery_key.game_code.clone(),
                        deck: codec_deck(),
                    })
                    .await;
                assert_projection(&guest.state().await.value, &recovery_key, PlayerId(1));
                assert_projection(&host.state().await.value, &recovery_key, PlayerId(0));
                peer.send(&ClientMessage::SpectatorJoin {
                    game_code: recovery_key.game_code.clone(),
                })
                .await;
                assert_projection(
                    &peer.state().await.value,
                    &recovery_key,
                    crate::SPECTATOR_PLAYER_ID,
                );
                assert_projection(
                    &peer.resync().await.value,
                    &recovery_key,
                    crate::SPECTATOR_PLAYER_ID,
                );
                peer.fence(false).await;
            })
            .await;
            table.server.abort();
            outcome.expect("removed registry attachment cannot publish after projection");
        }
    });
}

#[test]
fn codec_resync_burst_coalesces() {
    run_async_test(|| async {
        use crate::socket_test_hooks::ResyncPoint;
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(20), async {
            table.keep_all().await;
            let work = table.app.context.socket_hooks.arm_parser_work();
            let mut peer = codec_seat(&table, PlayerId(0), false).await;
            work.wait_completed(2).await;
            let dispatch = table
                .app
                .context
                .socket_hooks
                .arm_resync(ResyncPoint::Dispatch);
            let built = table
                .app
                .context
                .socket_hooks
                .arm_resync(ResyncPoint::Built);
            let encoding = table
                .app
                .context
                .socket_hooks
                .arm_resync(ResyncPoint::Encoding);
            peer.send(&ClientMessage::ResyncState).await;
            dispatch.entered.notified().await;
            for _ in 0..4 {
                peer.send(&ClientMessage::ResyncState).await;
            }
            work.wait_completed(7).await;
            dispatch.release.notify_one();
            built.entered.notified().await;
            for _ in 0..4 {
                peer.send(&ClientMessage::ResyncState).await;
            }
            work.wait_completed(11).await;
            built.release.notify_one();
            encoding.entered.notified().await;
            for _ in 0..4 {
                peer.send(&ClientMessage::ResyncState).await;
            }
            work.wait_completed(15).await;
            encoding.release.notify_one();
            assert_eq!(peer.state().await.kind, Some(state_codec::FrameKind::Full));
            peer.fence(false).await; // any extra pending FULL fails before sentinel
            peer.resync().await; // encoding completion makes a later retry usable
            peer.send(&ClientMessage::Ping { timestamp: 901 }).await;
            loop {
                let reply = peer.next().await;
                if reply.value["type"] == "Pong" {
                    break;
                }
            }
            peer.fence(false).await;
        })
        .await;
        table.server.abort();
        outcome.expect("one pending resync through dispatch/mailbox/encoding");
    });
}

#[test]
fn codec_resync_holds_publication_lease() {
    run_async_test(|| async {
        use crate::socket_test_hooks::ResyncPoint;
        let table = NativeTable::new().await;
        let outcome =
            tokio::time::timeout(Duration::from_secs(20), async {
                table.keep_all().await;
                let (actor, action) = current_action(&table).await;
                let mut acting = codec_seat(&table, actor, false).await;
                let mut requester = codec_spectator(&table, false).await;
                acting.fence(true).await;
                requester.resync().await;
                requester.fence(false).await;
                let handle = table
                    .app
                    .sessions
                    .lock()
                    .await
                    .session(&table.key.game_code)
                    .unwrap();
                assert!(
                    handle.clone().try_lock_owned().is_ok(),
                    "drained fixture has no background lease owner"
                );
                // Ownership sub-case: NO competing command exists at either assertion.
                let built = table
                    .app
                    .context
                    .socket_hooks
                    .arm_resync(ResyncPoint::Built);
                let enqueued = table
                    .app
                    .context
                    .socket_hooks
                    .arm_resync(ResyncPoint::Enqueued);
                requester.send(&ClientMessage::ResyncState).await;
                built.entered.notified().await;
                let (key, revision) = built.snapshot.lock().clone().unwrap();
                assert_eq!(key, table.key);
                assert!(
                    handle.clone().try_lock_owned().is_err(),
                    "resync owns after-build lease"
                );
                built.release.notify_one();
                enqueued.entered.notified().await;
                let full = requester.state().await; // prove real enqueue BEFORE ownership check
                assert_eq!(full.kind, Some(state_codec::FrameKind::Full));
                assert_eq!(full.value["data"]["state_revision"], revision);
                assert!(handle.clone().try_lock_owned().is_err(),
                "same resync lease must survive enqueue; both early-release mutations fail here");
                assert_eq!(
                    *enqueued.snapshot.lock(),
                    Some((table.key.clone(), revision))
                );
                enqueued.release.notify_one();
                requester.fence(false).await;
                // Separate ordering sub-case: independent socket enters BEFORE preflight.
                let built = table
                    .app
                    .context
                    .socket_hooks
                    .arm_resync(ResyncPoint::Built);
                let preflight = table
                    .app
                    .context
                    .socket_hooks
                    .arm_resync(ResyncPoint::ActionPreflight);
                requester.send(&ClientMessage::ResyncState).await;
                built.entered.notified().await;
                let (_, revision) = built.snapshot.lock().clone().unwrap();
                acting.send(&ClientMessage::Action { action }).await;
                preflight.entered.notified().await;
                preflight.release.notify_one(); // action proceeds toward its first session acquisition
                built.release.notify_one();
                let full = requester.state().await;
                assert_eq!(full.kind, Some(state_codec::FrameKind::Full));
                assert_eq!(full.value["data"]["state_revision"], revision);
                let publication = requester.state().await;
                assert!(
                    publication.value["data"]["state_revision"]
                        .as_u64()
                        .unwrap()
                        > revision
                );
                let acting_publication = acting.state().await;
                assert!(
                    acting_publication.value["data"]["state_revision"]
                        .as_u64()
                        .unwrap()
                        > revision
                );
                requester.fence(false).await;
            })
            .await;
        table.server.abort();
        outcome.expect("resync retains publication lease through final enqueue");
    });
}

#[test]
fn codec_lobby_only_rejects_resync() {
    run_async_test(|| async {
        let (url, server, _directory, _app) = spawn_server(
            crate::ServerMode::LobbyOnly,
            crate::draft_pools::DraftPools::default(),
            Arc::new(basic_land_test_database()),
            crate::ServerContext::default(),
        )
        .await;
        let outcome = tokio::time::timeout(Duration::from_secs(10), async {
            let mut peer =
                codec_hello(&url, false, Some(serde_json::json!(["StateCodecV1"]))).await;
            peer.send(&ClientMessage::ResyncState).await;
            peer.denial(
                crate::reject_if_disabled(
                    &ClientMessage::ResyncState,
                    crate::ServerMode::LobbyOnly,
                )
                .unwrap(),
            )
            .await;
            peer.fence(false).await;
        })
        .await;
        server.abort();
        outcome.expect("lobby capability remains absent and unsupported");
    });
}

fn bridge_config(cap: usize) -> tokio_tungstenite::tungstenite::protocol::WebSocketConfig {
    tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(Some(cap))
        .max_frame_size(Some(cap))
}

fn enable_ai(session: &mut GameSession, players: impl IntoIterator<Item = PlayerId>) {
    for player in players {
        session.ai_seats.insert(player);
        session.ai_configs.insert(
            player,
            create_config_for_players(AiDifficulty::Easy, Platform::Native, 4),
        );
    }
}

#[test]
fn queued_reconnect_before_departure_keeps_contest_presence_causal() {
    run_async_test(|| async {
        use engine::types::contest::{
            ContestConfig, ContestKind, ContestPhase, ContestState, ContestantConnection,
        };
        use engine::types::game_state::WaitingFor;

        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(20), async {
            table.keep_all().await;
            let mut old = table.connect(PlayerId(0)).await;
            let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                .await
                .unwrap();
            let (lease, ()) = table
                .app
                .context
                .game_executor
                .with_session(session, |session| {
                    let config = ContestConfig {
                        countdown_ms: 0,
                        inactivity_timeout_ms: 60_000,
                        reconnect_grace_ms: 100,
                        settle_window_ms: 0,
                        max_active_ms: 60_000,
                    };
                    session.contest.policy.config = config;
                    session.state.phase = engine::types::phase::Phase::PreCombatMain;
                    session.state.active_player = PlayerId(0);
                    let source_id = *session.state.objects.keys().next().unwrap();
                    session.state.waiting_for = WaitingFor::PhysicalContest {
                        contest: Box::new(ContestState::new(
                            91,
                            ContestKind::Staring,
                            PlayerId(0),
                            PlayerId(1),
                            config,
                        )),
                        source_id,
                    };
                    session.tick_contest_at(std::time::Instant::now());
                    session.drain_contest_outbox();
                    // Keep the autonomous driver from consuming either edge
                    // until the replacement has completed its real bootstrap.
                    assert!(session.claim_contest_driver());
                })
                .await;
            drop(lease);

            let work = table.app.context.socket_hooks.arm_parser_work();
            let mut replacement = connect_and_hello(table.url.clone()).await;
            work.wait_completed(1).await;
            let lobby = table.app.lobby.lock().await;
            send_test_message(&mut replacement, &ClientMessage::SubscribeLobby, false).await;
            send_test_message(
                &mut replacement,
                &ClientMessage::Reconnect {
                    game_code: table.key.game_code.clone(),
                    player_token: table.tokens[0].clone(),
                    full_key: table.key.clone(),
                },
                false,
            )
            .await;
            // Decoder completion, not Pong, proves that both ordinary commands
            // have been retained in FIFO order behind the held lobby dispatch.
            work.wait_completed(3).await;
            // Keep the host's millisecond receipt/death stamps distinct without
            // relying on a race between worker scheduling and socket cleanup.
            tokio::time::sleep(Duration::from_millis(5)).await;
            old.close(None).await.unwrap();
            drop(old);
            loop {
                let lease = crate::lock_session(&table.app.sessions, &table.key.game_code)
                    .await
                    .unwrap();
                let away = !lease.connected[0];
                drop(lease);
                let recorded = table
                    .app
                    .sessions
                    .lock()
                    .await
                    .reconnect
                    .is_disconnected(&table.key.game_code, PlayerId(0));
                let unbound = table
                    .app
                    .connections
                    .lock()
                    .await
                    .get(&table.key.game_code)
                    .is_none_or(|players| !players.contains_key(&PlayerId(0)));
                if away && recorded && unbound {
                    break;
                }
                tokio::task::yield_now().await;
            }
            drop(lobby);
            loop {
                match receive_wire_message(&mut replacement).await {
                    ServerMessage::GameStarted { your_player, .. } => {
                        assert_eq!(your_player, PlayerId(0));
                        break;
                    }
                    ServerMessage::Error { message, .. } => panic!("replacement: {message}"),
                    _ => {}
                }
            }

            let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                .await
                .unwrap();
            let (lease, before_tick) = table
                .app
                .context
                .game_executor
                .with_session(session, |session| {
                    assert!(session.connected[0]);
                    session.release_contest_driver();
                    session.state_revision
                })
                .await;
            drop(lease);
            crate::ensure_contest_driver(
                &table.app.context.game_executor,
                &table.app.sessions,
                &table.app.connections,
                &table.app.draft_sessions,
                &table.app.game_db,
                &table.app.game_spectators,
                &table.app.lobby,
                &table.app.lobby_subscribers,
                &table.app.tournament_hosting,
                &table.app.draft_spectators,
                &table.app.db,
                &table.app.combos,
                &table.key.game_code,
            )
            .await;
            let mut departure = None;
            let (departed_at, resumed_revision) = loop {
                match receive_wire_message(&mut replacement).await {
                    ServerMessage::StateUpdate {
                        state_revision,
                        state,
                        ..
                    } if state_revision > before_tick => {
                        let WaitingFor::PhysicalContest { contest, .. } = &state.waiting_for else {
                            panic!("the accepted replacement must not forfeit");
                        };
                        assert_eq!(contest.id, 91);
                        match contest.contestants[0].connection {
                            ContestantConnection::Disconnected { since_ms } => {
                                assert_eq!(contest.paused_since_ms, Some(since_ms));
                                departure = Some((state_revision, since_ms));
                            }
                            ContestantConnection::Connected => {
                                let Some((departure_revision, departed_at)) = departure else {
                                    continue;
                                };
                                assert!(state_revision > departure_revision);
                                assert!(contest.clock_ms >= departed_at);
                                assert_eq!(contest.paused_since_ms, None);
                                break (departed_at, state_revision);
                            }
                        }
                    }
                    ServerMessage::Error { message, .. } => {
                        panic!("contest publication: {message}");
                    }
                    _ => {}
                }
            };
            // A revision bump alone could precede the driver. Ordered departure
            // AND return snapshots positively prove that both queued edges ran.
            {
                let lease = crate::lock_session(&table.app.sessions, &table.key.game_code)
                    .await
                    .unwrap();
                let WaitingFor::PhysicalContest { contest, .. } = &lease.state.waiting_for else {
                    panic!("the published return must remain active");
                };
                assert!(lease.state_revision >= resumed_revision);
                assert!(lease.connected[0]);
                assert!(contest.clock_ms >= departed_at);
                assert_eq!(
                    contest.contestants[0].connection,
                    ContestantConnection::Connected
                );
                assert_eq!(contest.paused_since_ms, None);
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
            let lease = crate::lock_session(&table.app.sessions, &table.key.game_code)
                .await
                .unwrap();
            let WaitingFor::PhysicalContest { contest, .. } = &lease.state.waiting_for else {
                panic!("no stale grace may forfeit the replacement later");
            };
            assert_eq!(contest.phase, ContestPhase::Active);
            assert_eq!(
                contest.contestants[0].connection,
                ContestantConnection::Connected
            );
        })
        .await;
        table.server.abort();
        outcome.expect("queued receipt before old-route cleanup must remain a live contest seat");
    });
}

#[test]
fn fresh_reconnect_never_replays_ai_history_older_than_its_bootstrap() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(15), async {
            let mut host = table.connect(PlayerId(0)).await;
            let mut old = table.connect(PlayerId(3)).await;
            let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                .await
                .unwrap();
            let (lease, initial_revision) = table
                .app
                .context
                .game_executor
                .with_session(session, |session| {
                    enable_ai(session, [PlayerId(1), PlayerId(2)]);
                    session.state_revision
                })
                .await;
            drop(lease);
            let gate = table.app.context.game_executor.arm_historical_publication();
            send_test_message(
                &mut host,
                &ClientMessage::Action {
                    action: GameAction::MulliganDecision {
                        choice: MulliganChoice::Keep,
                    },
                },
                false,
            )
            .await;
            gate.entered.notified().await;

            let mut returning = connect_and_hello(table.url.clone()).await;
            send_test_message(
                &mut returning,
                &ClientMessage::Reconnect {
                    game_code: table.key.game_code.clone(),
                    player_token: table.tokens[3].clone(),
                    full_key: table.key.clone(),
                },
                false,
            )
            .await;
            send_test_message(
                &mut returning,
                &ClientMessage::Ping { timestamp: 91 },
                false,
            )
            .await;
            let mut bootstrap = None;
            let mut updates = Vec::new();
            // Allow an early bootstrap in the negative control: the defect is
            // the older history delivered AFTER it, not merely the lease gap.
            loop {
                match recv_server_message(&mut returning).await {
                    ServerMessage::Pong { timestamp: 91 } => break,
                    ServerMessage::GameStarted {
                        state_revision,
                        legal_actions,
                        ..
                    } => {
                        bootstrap = Some((state_revision, legal_actions));
                    }
                    ServerMessage::StateUpdate { state_revision, .. } => {
                        updates.push(state_revision)
                    }
                    ServerMessage::Error { message, .. } => panic!("reconnect: {message}"),
                    _ => {}
                }
            }
            gate.release.notify_one();
            while bootstrap.is_none() {
                match recv_server_message(&mut returning).await {
                    ServerMessage::GameStarted {
                        state_revision,
                        legal_actions,
                        ..
                    } => {
                        bootstrap = Some((state_revision, legal_actions));
                    }
                    ServerMessage::StateUpdate { state_revision, .. } => {
                        updates.push(state_revision)
                    }
                    ServerMessage::Error { message, .. } => panic!("reconnect: {message}"),
                    _ => {}
                }
            }
            let (revision, legal_actions) = bootstrap.unwrap();
            assert!(
                revision >= initial_revision + 3,
                "the real human action must drive several AI transitions"
            );
            // Reading the initiator's final frame proves that every historical
            // transition has been enqueued before the drain delimiter below.
            loop {
                match recv_server_message(&mut host).await {
                    ServerMessage::StateUpdate { state_revision, .. }
                        if state_revision >= revision =>
                    {
                        break
                    }
                    ServerMessage::ActionFailed { message } => panic!("human action: {message}"),
                    ServerMessage::ActionRejected { rejection } => {
                        panic!("human action: {rejection:?}")
                    }
                    _ => {}
                }
            }
            send_test_message(&mut returning, &ClientMessage::SubscribeLobby, false).await;
            loop {
                match recv_server_message(&mut returning).await {
                    ServerMessage::LobbyUpdate { .. } => break,
                    ServerMessage::StateUpdate { state_revision, .. } => {
                        updates.push(state_revision)
                    }
                    ServerMessage::Error { message, .. } => panic!("drain: {message}"),
                    _ => {}
                }
            }
            assert!(
                updates.iter().all(|seen| *seen >= revision),
                "a fresh socket rolled back after GameStarted {revision}: {updates:?}"
            );
            old.close(None).await.unwrap();
            let action = legal_actions
                .into_iter()
                .find(|action| {
                    matches!(
                        action,
                        GameAction::MulliganDecision {
                            choice: MulliganChoice::Keep
                        }
                    )
                })
                .expect("the reconnected human still owes its opening decision");
            send_test_message(&mut returning, &ClientMessage::Action { action }, false).await;
            loop {
                match recv_server_message(&mut returning).await {
                    ServerMessage::StateUpdate {
                        state,
                        state_revision,
                        ..
                    } => {
                        assert!(state_revision > revision);
                        if let engine::types::game_state::WaitingFor::MulliganDecision {
                            pending,
                            ..
                        } = state.waiting_for
                        {
                            assert!(pending.iter().all(|entry| entry.player != PlayerId(3)));
                        }
                        break;
                    }
                    ServerMessage::ActionFailed { message } => panic!("new owner: {message}"),
                    ServerMessage::ActionRejected { rejection } => {
                        panic!("new owner: {rejection:?}")
                    }
                    _ => {}
                }
            }
        })
        .await;
        table.server.abort();
        outcome.expect("gated AI publication or fresh reconnect stalled");
    });
}

#[derive(Clone, Copy)]
enum EliminationPublication {
    Concede,
    AiReconnect,
}

#[test]
fn elimination_metadata_survives_native_concession() {
    assert_elimination_publication(EliminationPublication::Concede);
}

#[test]
fn elimination_metadata_survives_ai_reconnect_fanout() {
    assert_elimination_publication(EliminationPublication::AiReconnect);
}

fn assert_elimination_publication(path: EliminationPublication) {
    run_async_test(move || async move {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(15), async {
            table.keep_all().await;
            let (mut viewer, _returning) = match path {
                EliminationPublication::Concede => (table.connect(PlayerId(0)).await, None),
                EliminationPublication::AiReconnect => {
                    let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                        .await
                        .unwrap();
                    let (lease, (ai, returning, observer)) = table
                        .app
                        .context
                        .game_executor
                        .with_session(session, |session| {
                            let token = session.player_tokens[2].clone();
                            session
                                .handle_action_with_card_db_outcome(
                                    &token,
                                    GameAction::Concede {
                                        player_id: PlayerId(2),
                                    },
                                    None,
                                )
                                .unwrap();
                            session.advance_state_revision();
                            let ai = server_core::acting_players(&session.state)[0];
                            let mut humans = [PlayerId(0), PlayerId(1), PlayerId(3)]
                                .into_iter()
                                .filter(|player| *player != ai);
                            (ai, humans.next().unwrap(), humans.next().unwrap())
                        })
                        .await;
                    drop(lease);
                    let observer_socket = table.connect(observer).await;
                    let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                        .await
                        .unwrap();
                    let (lease, ()) = table
                        .app
                        .context
                        .game_executor
                        .with_session(session, move |session| {
                            enable_ai(session, [ai]);
                        })
                        .await;
                    drop(lease);
                    let returning_socket = table.connect(returning).await;
                    (observer_socket, Some(returning_socket))
                }
            };
            let _conceding = if matches!(path, EliminationPublication::Concede) {
                let mut socket = table.connect(PlayerId(2)).await;
                send_test_message(&mut socket, &ClientMessage::Concede, false).await;
                Some(socket)
            } else {
                None
            };
            loop {
                match recv_server_message(&mut viewer).await {
                    ServerMessage::StateUpdate {
                        eliminated_players, ..
                    } => {
                        assert_eq!(
                            eliminated_players,
                            vec![PlayerId(2)],
                            "the client must see the conceded seat eliminated after publication"
                        );
                        break;
                    }
                    ServerMessage::ActionFailed { message } => panic!("concede: {message}"),
                    ServerMessage::Error { message, .. } => panic!("publication: {message}"),
                    _ => {}
                }
            }
        })
        .await;
        table.server.abort();
        outcome.expect("the real elimination publication stalled");
    });
}

async fn receive_command_frame(socket: &mut ClientSocket) -> serde_json::Value {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::Message;

    loop {
        match socket
            .next()
            .await
            .expect("live command socket")
            .expect("valid frame")
        {
            Message::Text(text) => return serde_json::from_str(&text).unwrap(),
            Message::Ping(_) | Message::Pong(_) => {}
            frame => panic!("command test expected plain JSON, got {frame:?}"),
        }
    }
}

async fn send_command_frame(socket: &mut ClientSocket, action: &GameAction, command_id: u64) {
    use futures_util::SinkExt;
    use tokio_tungstenite::tungstenite::Message;

    socket
        .send(Message::Text(
            serde_json::json!({
                "type": "Action",
                "command_id": command_id,
                "data": { "action": action },
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
}

fn owns_command_completion(frame: &serde_json::Value, command_id: u64) -> bool {
    frame.get("command_id").and_then(serde_json::Value::as_u64) == Some(command_id)
}

#[test]
fn four_human_mulligans_settle_only_the_originating_commands() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(15), async {
            let mut sockets = Vec::with_capacity(4);
            let mut keeps = Vec::with_capacity(4);
            for player in 0..4 {
                let mut socket = connect_and_hello(table.url.clone()).await;
                send_test_message(
                    &mut socket,
                    &ClientMessage::Reconnect {
                        game_code: table.key.game_code.clone(),
                        player_token: table.tokens[player].clone(),
                        full_key: table.key.clone(),
                    },
                    false,
                )
                .await;
                loop {
                    let frame = receive_command_frame(&mut socket).await;
                    if frame["type"] == "GameStarted" {
                        assert_eq!(frame["data"]["your_player"], player);
                        let legal: Vec<GameAction> =
                            serde_json::from_value(frame["data"]["legal_actions"].clone()).unwrap();
                        keeps.push(
                            legal
                                .into_iter()
                                .find(|action| {
                                    matches!(
                                        action,
                                        GameAction::MulliganDecision {
                                            choice: MulliganChoice::Keep
                                        }
                                    )
                                })
                                .expect("each human receives its own opening decision"),
                        );
                        break;
                    }
                }
                sockets.push(socket);
            }

            // All four clients have submitted, but none can have applied yet.
            // The first publication is therefore ambient for three clients.
            let lease = crate::lock_session(&table.app.sessions, &table.key.game_code)
                .await
                .unwrap();
            for (player, socket) in sockets.iter_mut().enumerate() {
                send_command_frame(socket, &keeps[player], 100 + player as u64).await;
            }
            drop(lease);
            let mut pending = [true; 4];
            let mut own_completions = [0; 4];
            let mut first_revision = None;
            let mut ambient = 0;
            for (player, socket) in sockets.iter_mut().enumerate() {
                loop {
                    let frame = receive_command_frame(socket).await;
                    if frame["type"] != "StateUpdate" {
                        continue;
                    }
                    let revision = frame["data"]["state_revision"].as_u64().unwrap();
                    assert_eq!(*first_revision.get_or_insert(revision), revision);
                    let is_own = frame.get("command_id").is_some();
                    if is_own {
                        assert!(owns_command_completion(&frame, 100 + player as u64));
                        own_completions[player] += 1;
                    } else {
                        ambient += 1;
                    }
                    if owns_command_completion(&frame, 100 + player as u64) {
                        pending[player] = false;
                    }
                    // Model the actual client bug: releasing the slot on an
                    // ambient frame permits its still-legal Keep to be sent a
                    // second time, behind this socket's original command.
                    let legal: Vec<GameAction> =
                        serde_json::from_value(frame["data"]["legal_actions"].clone()).unwrap();
                    if !pending[player] && legal.iter().any(|action| action == &keeps[player]) {
                        send_command_frame(socket, &keeps[player], 200 + player as u64).await;
                    }
                    break;
                }
            }
            assert_eq!(
                ambient, 3,
                "simultaneous decisions must expose the peer-update window"
            );
            let mut rejections = Vec::new();
            for socket in &mut sockets {
                // Application FIFO, not Pong, is the authoritative drain fence.
                send_test_message(socket, &ClientMessage::SubscribeLobby, false).await;
            }
            for (player, socket) in sockets.iter_mut().enumerate() {
                loop {
                    let frame = receive_command_frame(socket).await;
                    match frame["type"].as_str().unwrap() {
                        "LobbyUpdate" => break,
                        "StateUpdate" => {
                            if let Some(id) =
                                frame.get("command_id").and_then(serde_json::Value::as_u64)
                            {
                                assert_eq!(
                                    id,
                                    100 + player as u64,
                                    "a peer must never receive this echo"
                                );
                                pending[player] = false;
                                own_completions[player] += 1;
                            }
                        }
                        "ActionRejected" | "ActionFailed" | "Error" => rejections.push(frame),
                        _ => {}
                    }
                }
            }
            assert!(
                rejections.is_empty(),
                "ambient ACKs replayed opening commands: {rejections:?}"
            );
            assert_eq!(pending, [false; 4]);
            assert_eq!(own_completions, [1; 4]);
            for socket in &mut sockets {
                socket.close(None).await.unwrap();
            }
        })
        .await;
        table.server.abort();
        outcome.expect("four-human command correlation must finish");
    });
}

async fn queue_named_revision(table: &NativeTable, name: String) -> u64 {
    let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
        .await
        .unwrap();
    let db = table.app.game_db.clone();
    let executor = table.app.context.game_executor.clone();
    let persistence_executor = executor.clone();
    let (lease, revision) = executor
        .with_session(session, move |session| {
            session.display_names[0] = name;
            let revision = session.advance_state_revision();
            crate::persist_full_session_async(&persistence_executor, &db, session);
            revision
        })
        .await;
    drop(lease);
    revision
}

async fn persistence_pool_probe(table: &NativeTable) -> Arc<str> {
    let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
        .await
        .unwrap();
    let (lease, pools) = table
        .app
        .context
        .game_executor
        .with_session(session, |session| {
            session.full_persist_snapshot().unwrap().deck_pools_json
        })
        .await;
    drop(lease);
    pools
}

#[test]
fn pending_persistence_retains_one_snapshot_and_saves_the_latest_revision() {
    run_async_test(|| async {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(15), async {
            let pools = persistence_pool_probe(&table).await;
            let baseline = Arc::strong_count(&pools);
            let writes = Arc::new(AtomicUsize::new(0));
            let entered = Arc::new(tokio::sync::Notify::new());
            let completed = Arc::new(tokio::sync::Notify::new());
            let (release, blocked) = std::sync::mpsc::channel();
            let blocked = parking_lot::Mutex::new(Some(blocked));
            table.app.game_db.set_full_save_io_hook(Arc::new({
                let writes = writes.clone();
                let entered = entered.clone();
                let completed = completed.clone();
                move |_, _| {
                    writes.fetch_add(1, Ordering::SeqCst);
                    if let Some(blocked) = blocked.lock().take() {
                        entered.notify_one();
                        blocked.recv().unwrap();
                    } else {
                        completed.notify_one();
                    }
                }
            }));
            queue_named_revision(&table, "first".to_string()).await;
            entered.notified().await;
            let mut latest = 0;
            for revision in 1..=100 {
                latest = queue_named_revision(&table, format!("latest-{revision}")).await;
            }
            // Each eager pending FullPersistSnapshot retains this real shared
            // pool buffer. One prepared write may retain it; 100 queued saves
            // must not retain 100 complete game states behind that write.
            let retained = Arc::strong_count(&pools);
            release.send(()).unwrap();
            completed.notified().await;
            let db = table.app.game_db.clone();
            let loaded =
                tokio::task::spawn_blocking(move || db.load_active_full_sessions().unwrap())
                    .await
                    .unwrap();
            let saved = loaded
                .into_iter()
                .find(|saved| saved.key == table.key)
                .unwrap();
            assert!(
                retained <= baseline + 1,
                "pending saves retained {} extra game snapshots behind one writer",
                retained.saturating_sub(baseline),
            );
            assert_eq!(saved.mutation_revision, latest);
            assert_eq!(saved.persisted.display_names[0], "latest-100");
            assert_eq!(
                writes.load(Ordering::SeqCst),
                2,
                "only the in-flight and latest saves should reach SQLite"
            );
        })
        .await;
        table.server.abort();
        outcome.expect("coalesced persistence must drain");
    });
}

#[test]
fn terminal_retirement_cancels_pending_saves_before_serialization() {
    run_async_test(|| async {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(15), async {
            let pools = persistence_pool_probe(&table).await;
            let baseline = Arc::strong_count(&pools);
            let serialized = Arc::new(AtomicUsize::new(0));
            table.app.game_db.set_full_save_hook(Arc::new({
                let serialized = serialized.clone();
                move |_| {
                    serialized.fetch_add(1, Ordering::SeqCst);
                }
            }));
            let held_io = table.app.context.game_executor.admit_persistence_io().await;
            for revision in 1..=20 {
                queue_named_revision(&table, format!("pending-{revision}")).await;
            }
            let mut sockets = Vec::with_capacity(4);
            for player in 0..4 {
                sockets.push(table.connect(PlayerId(player)).await);
            }
            for socket in sockets.iter_mut().take(3) {
                send_test_message(socket, &ClientMessage::Concede, false).await;
                loop {
                    let frame = receive_command_frame(socket).await;
                    match frame["type"].as_str().unwrap() {
                        "Conceded" => break,
                        "Error" | "ActionFailed" | "ActionRejected" => {
                            panic!("concede refused: {frame}")
                        }
                        _ => {}
                    }
                }
            }
            loop {
                let frame = receive_command_frame(&mut sockets[3]).await;
                if frame["type"] == "TerminalResult" {
                    break;
                }
            }
            drop(held_io);
            while Arc::strong_count(&pools) > baseline {
                tokio::task::yield_now().await;
            }
            let db = table.app.game_db.clone();
            let active =
                tokio::task::spawn_blocking(move || db.load_active_full_sessions().unwrap())
                    .await
                    .unwrap();
            assert!(active.iter().all(|snapshot| snapshot.key != table.key));
            assert_eq!(
                serialized.load(Ordering::SeqCst),
                0,
                "retired pending snapshots must not be serialized and rejected later"
            );
        })
        .await;
        table.server.abort();
        outcome.expect("retirement must cancel the persistence backlog");
    });
}

async fn assert_quota_refusal_backlog_is_bounded(payload: serde_json::Value) {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let table = NativeTable::new().await;
    let gate = table.app.context.socket_hooks.arm_bootstrap();
    let outcome = tokio::time::timeout(Duration::from_secs(8), async {
        let mut socket = connect_and_hello(table.url.clone()).await;
        send_test_message(
            &mut socket,
            &ClientMessage::Reconnect {
                game_code: table.key.game_code.clone(),
                player_token: table.tokens[0].clone(),
                full_key: table.key.clone(),
            },
            false,
        )
        .await;
        // This encoder barrier holds ALL application replies before the kernel
        // sink, so the bound does not depend on platform socket-buffer capacity.
        gate.entered.notified().await;
        for _ in 0..crate::RATE_LIMIT_MESSAGES {
            send_test_message(&mut socket, &ClientMessage::SubscribeLobby, false).await;
        }
        for id in 0..crate::socket_mailbox::MAX_PENDING_QUOTA_REFUSALS {
            let mut frame = payload.clone();
            frame["command_id"] = serde_json::json!(100 + id);
            socket
                .send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
        }
        send_test_message(&mut socket, &ClientMessage::Ping { timestamp: 91 }, false).await;
        loop {
            if matches!(
                recv_server_message(&mut socket).await,
                ServerMessage::Pong { timestamp: 91 }
            ) {
                break;
            }
        }
        let mut frame = payload;
        frame["command_id"] = serde_json::json!(999);
        socket
            .send(Message::Text(frame.to_string().into()))
            .await
            .unwrap();
        loop {
            match socket.next().await.unwrap().unwrap() {
                Message::Close(Some(close)) => {
                    assert_eq!(u16::from(close.code), 1013);
                    break;
                }
                Message::Ping(_) | Message::Pong(_) | Message::Text(_) => {}
                frame => panic!("unexpected refusal transport frame: {frame:?}"),
            }
        }
        assert_eq!(
            table
                .app
                .context
                .metrics
                .ws_disconnect_count(crate::socket_disconnect::Cause::QuotaRefusalOverflow),
            1,
        );
    })
    .await;
    gate.release.notify_one();
    table.server.abort();
    outcome.expect("unflushed quota replies must close with a bounded backlog");
}

#[test]
fn correlated_quota_refusals_bound_the_slow_consumer_backlog() {
    run_async_test(|| async {
        assert_quota_refusal_backlog_is_bounded(serde_json::json!({
            "type": "Action", "data": { "action": { "type": "PassPriority" } },
        }))
        .await;
    });
}

#[test]
fn malformed_correlated_quota_refusals_bound_the_slow_consumer_backlog() {
    run_async_test(|| async {
        assert_quota_refusal_backlog_is_bounded(serde_json::json!({
            "type": "Action", "data": { "action": { "type": "NotAnAction" } },
        }))
        .await;
    });
}

#[test]
fn captured_checkpoints_keep_fifo_admission_during_sustained_mutation() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(15), async {
            let executor = table.app.context.game_executor.clone();
            let held_io = executor.admit_persistence_io().await;
            let queued = executor.arm_persistence_admission();
            let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                .await
                .unwrap();
            let db = table.app.game_db.clone();
            let persistence_executor = executor.clone();
            let (lease, captured_revision) = executor
                .with_session(session, move |session| {
                    session.advance_state_revision();
                    crate::persist_full_session_async(&persistence_executor, &db, session);
                    // A revision advance without another save request must not
                    // invalidate the already-requested checkpoint.
                    session.display_names[0] = "current-without-another-request".to_string();
                    session.advance_state_revision()
                })
                .await;
            drop(lease);
            queued.notified().await;

            let observation = executor.admit_persistence_io();
            tokio::pin!(observation);
            tokio::select! {
                biased;
                _ = &mut observation => panic!("the test still holds I/O admission"),
                _ = tokio::task::yield_now() => {}
            }
            for revision in 0..32 {
                queue_named_revision(&table, format!("still-mutating-{revision}")).await;
            }
            drop(held_io);
            // This waiter was queued after the checkpoint. It can acquire only
            // after that checkpoint commits, not after an abandon-and-requeue.
            let io = observation.await;
            let db = table.app.game_db.clone();
            let loaded =
                tokio::task::spawn_blocking(move || db.load_active_full_sessions().unwrap())
                    .await
                    .unwrap();
            let saved = loaded
                .into_iter()
                .find(|save| save.key == table.key)
                .unwrap();
            let actual = saved.mutation_revision;
            let names = saved.persisted.display_names;
            drop(io);
            assert_eq!(
                actual, captured_revision,
                "mutations moved the captured checkpoint behind a later I/O waiter",
            );
            assert_eq!(names[0], "current-without-another-request");
        })
        .await;
        table.server.abort();
        outcome.expect("pre-serialization mutation must not starve FIFO checkpoint progress");
    });
}

#[test]
fn a_busy_game_lease_does_not_block_another_games_durable_checkpoint() {
    run_async_test(|| async {
        let executor = GameExecutor::new(NonZeroUsize::MIN);
        let a = NativeTable::with_executor(executor.clone()).await;
        let b = NativeTable::with_executor(executor.clone()).await;
        let session = crate::lock_session(&a.app.sessions, &a.key.game_code)
            .await
            .unwrap();
        let db = a.app.game_db.clone();
        let persistence_executor = executor.clone();
        let lease_wait = executor.arm_persistence_lease();
        let (lease, ()) = executor
            .with_session(session, move |session| {
                session.advance_state_revision();
                crate::persist_full_session_async(&persistence_executor, &db, session);
            })
            .await;
        let outcome = tokio::time::timeout(Duration::from_secs(10), async {
            lease_wait.notified().await;
            let revision = queue_named_revision(&b, "other-game-durable".to_string()).await;
            while b.app.game_db.full_saves.pending_games() != 0 {
                tokio::task::yield_now().await;
            }
            let db = b.app.game_db.clone();
            let saved =
                tokio::task::spawn_blocking(move || db.load_active_full_sessions().unwrap())
                    .await
                    .unwrap()
                    .into_iter()
                    .find(|save| save.key == b.key)
                    .unwrap();
            assert_eq!(saved.mutation_revision, revision);
            assert_eq!(saved.persisted.display_names[0], "other-game-durable");
        })
        .await;
        // Also release the lease before reporting a negative-control timeout.
        drop(lease);
        a.server.abort();
        b.server.abort();
        outcome.expect("one game's long ordering lease held global persistence I/O admission");
    });
}

#[test]
fn serialized_checkpoints_commit_during_sustained_mutation() {
    run_async_test(|| async {
        use std::sync::atomic::{AtomicUsize, Ordering};
        const ROUNDS: usize = 3;

        let table = NativeTable::with_parallelism(NonZeroUsize::new(2).unwrap()).await;
        let outcome = tokio::time::timeout(Duration::from_secs(15), async {
            let executor = table.app.context.game_executor.clone();
            let calls = Arc::new(AtomicUsize::new(0));
            let (entered, mut preparations) = tokio::sync::mpsc::unbounded_channel();
            let (release, blocked) = std::sync::mpsc::channel();
            let blocked = parking_lot::Mutex::new(blocked);
            table
                .app
                .game_db
                .set_full_save_hook(Arc::new(move |snapshot| {
                    if calls.fetch_add(1, Ordering::SeqCst) < ROUNDS {
                        entered.send(snapshot.mutation_revision).unwrap();
                        // Dropping the sender also releases this gate on test failure.
                        let _ = blocked.lock().recv();
                    }
                }));
            queue_named_revision(&table, "checkpoint-0".to_string()).await;
            let mut observations = Vec::new();
            for round in 0..ROUNDS {
                let prepared_revision = preparations.recv().await.unwrap();
                queue_named_revision(&table, format!("checkpoint-{}", round + 1)).await;
                let admission = executor.admit_persistence_io();
                tokio::pin!(admission);
                // Enqueue behind this serializer before releasing it; the next
                // checkpoint cannot overtake our durable-read observation.
                tokio::select! {
                    biased;
                    _ = &mut admission => panic!("serialization must retain I/O admission"),
                    _ = tokio::task::yield_now() => {}
                }
                release.send(()).unwrap();
                let io = admission.await;
                let db = table.app.game_db.clone();
                let loaded =
                    tokio::task::spawn_blocking(move || db.load_active_full_sessions().unwrap())
                        .await
                        .unwrap();
                let saved = loaded
                    .into_iter()
                    .find(|save| save.key == table.key)
                    .unwrap();
                observations.push((prepared_revision, saved.mutation_revision));
                drop(io);
            }
            drop(release);
            assert!(
                observations
                    .iter()
                    .all(|(prepared, saved)| saved >= prepared),
                "newer mutations starved already-prepared durable checkpoints: {observations:?}",
            );
        })
        .await;
        table.server.abort();
        outcome.expect("durability must progress without waiting for quiescence");
    });
}

#[test]
fn persistence_preflight_waits_for_io_admission_before_using_blocking_threads() {
    crate::socket_test_hooks::run_async_test_with_blocking_limit(Some(2), || async {
        let table = NativeTable::new().await;
        let io = table.app.context.game_executor.admit_persistence_io().await;
        let entered = Arc::new(tokio::sync::Notify::new());
        let (release, blocked) = std::sync::mpsc::channel();
        let db = table.app.game_db.clone();
        let held = tokio::task::spawn_blocking({
            let entered = entered.clone();
            move || db.hold_connection_for_test(entered, blocked)
        });
        entered.notified().await;
        queue_named_revision(&table, "waiting-for-admission".to_string()).await;
        tokio::task::yield_now().await;
        // One blocking worker holds SQLite's real mutex. An unadmitted
        // currency query would consume the other and strand Hello encoding.
        let hello =
            tokio::time::timeout(Duration::from_secs(2), connect_and_hello(table.url.clone()))
                .await;
        drop(release);
        held.await.unwrap();
        drop(io);
        table.server.abort();
        assert!(
            hello.is_ok(),
            "unadmitted persistence preflight starved ServerHello"
        );
    });
}

#[test]
fn removed_session_releases_its_pending_persistence_worker() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let executor = table.app.context.game_executor.clone();
        let io = executor.admit_persistence_io().await;
        queue_named_revision(&table, "removed-before-capture".to_string()).await;
        assert_eq!(table.app.game_db.full_saves.pending_games(), 1);
        table
            .app
            .sessions
            .lock()
            .await
            .remove_game(&table.key.game_code);
        drop(io);
        let cleanup = tokio::time::timeout(Duration::from_secs(5), async {
            while table.app.game_db.full_saves.pending_games() != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await;
        table.server.abort();
        cleanup.expect("dead weak session must not strand a worker or sender entry");
    });
}

#[test]
fn retiring_old_persistence_worker_cannot_remove_its_replacement() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let executor = table.app.context.game_executor.clone();
        let db = table.app.game_db.clone();
        let entered = Arc::new(tokio::sync::Notify::new());
        let (release, blocked) = std::sync::mpsc::channel();
        let held = tokio::task::spawn_blocking({
            let db = db.clone();
            let entered = entered.clone();
            move || db.hold_connection_for_test(entered, blocked)
        });
        entered.notified().await;
        queue_named_revision(&table, "cancelled-worker".to_string()).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while executor.persistence_io.available_permits() != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("old worker must enter preflight before cancellation");
        // Its real DB query cannot finish until the replacement is registered.
        // This makes stale-owner cleanup run after, not before, the cutover.
        table.app.game_db.full_saves.cancel(&table.key);
        let latest = queue_named_revision(&table, "replacement-worker".to_string()).await;
        drop(release);
        held.await.unwrap();
        let key = table.key.clone();
        let progress = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let loaded = tokio::task::spawn_blocking({
                    let db = db.clone();
                    move || db.load_active_full_sessions().unwrap()
                })
                .await
                .unwrap();
                if loaded
                    .iter()
                    .any(|save| save.key == key && save.mutation_revision == latest)
                    && db.full_saves.pending_games() == 0
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
        table.server.abort();
        progress.expect("old worker cleanup must preserve the replacement and retire on idle");
    });
}

async fn exhaust_application_quota(socket: &mut ClientSocket) {
    for _ in 0..crate::RATE_LIMIT_MESSAGES {
        send_test_message(socket, &ClientMessage::SubscribeLobby, false).await;
    }
}

async fn receive_quota_refusal(socket: &mut ClientSocket, command_id: u64) {
    loop {
        let frame = receive_command_frame(socket).await;
        if owns_command_completion(&frame, command_id) {
            assert_eq!(
                frame["type"], "ActionFailed",
                "expected quota refusal: {frame}"
            );
            return;
        }
    }
}

#[test]
fn encoded_refusal_keeps_admission_until_actual_socket_flush() {
    run_async_test(|| async {
        use futures_util::StreamExt;
        use tokio_tungstenite::tungstenite::Message;

        let table = NativeTable::new().await;
        let outcome =
            tokio::time::timeout(Duration::from_secs(10), async {
                let mut socket = table.connect(PlayerId(0)).await;
                let count = crate::socket_mailbox::MAX_PENDING_QUOTA_REFUSALS as u64;
                exhaust_application_quota(&mut socket).await;
                let first = table.app.context.socket_hooks.arm_quota_flush();
                send_command_frame(&mut socket, &GameAction::PassPriority, 100).await;
                // The real sink has accepted the encoded frame via start_send and
                // entered poll_flush; this is not a pre-encoding mailbox barrier.
                first.entered.notified().await;
                for id in 101..100 + count {
                    send_command_frame(&mut socket, &GameAction::PassPriority, id).await;
                }
                first.release.notify_one();
                for id in 100..100 + count {
                    receive_quota_refusal(&mut socket, id).await;
                }
                // Reuse of flush-held permits is independent of the bounded
                // inspection window. Start a fresh window before exhausting again.
                tokio::time::sleep(Duration::from_secs(crate::RATE_LIMIT_WINDOW_SECS)).await;
                exhaust_application_quota(&mut socket).await;
                send_command_frame(&mut socket, &GameAction::PassPriority, 100 + count).await;
                receive_quota_refusal(&mut socket, 100 + count).await;
                assert_eq!(
                    table
                        .app
                        .context
                        .metrics
                        .ws_disconnect_count(crate::socket_disconnect::Cause::QuotaRefusalOverflow),
                    0,
                    "a flushed budget must be reusable on the same live socket",
                );

                tokio::time::sleep(Duration::from_secs(crate::RATE_LIMIT_WINDOW_SECS)).await;
                exhaust_application_quota(&mut socket).await;
                let blocked = table.app.context.socket_hooks.arm_quota_flush();
                send_command_frame(&mut socket, &GameAction::PassPriority, 200).await;
                blocked.entered.notified().await;
                for id in 201..200 + count {
                    send_command_frame(&mut socket, &GameAction::PassPriority, id).await;
                }
                send_command_frame(&mut socket, &GameAction::PassPriority, 200 + count).await;
                let overflow =
                    tokio::time::timeout(Duration::from_millis(500), async {
                        while table.app.context.metrics.ws_disconnect_count(
                            crate::socket_disconnect::Cause::QuotaRefusalOverflow,
                        ) == 0
                        {
                            tokio::task::yield_now().await;
                        }
                    })
                    .await;
                // A control Close cannot preempt an in-flight RFC 6455 frame.
                // Release the flush before asserting, including negative controls.
                blocked.release.notify_one();
                overflow.expect("the encoded, unflushed refusal lost its admission permit");
                loop {
                    match socket.next().await.unwrap().unwrap() {
                        Message::Close(Some(close)) => {
                            assert_eq!(u16::from(close.code), 1013);
                            break;
                        }
                        Message::Text(_) | Message::Ping(_) | Message::Pong(_) => {}
                        frame => panic!("unexpected transport frame: {frame:?}"),
                    }
                }
            })
            .await;
        table.server.abort();
        outcome.expect("actual socket flush must own refusal admission");
    });
}

#[test]
fn legitimate_forty_click_bursts_keep_plain_and_gzip_contests_running() {
    run_async_test(|| async {
        use engine::types::contest::{ContestConfig, ContestKind, ContestPhase, ContestState};
        use engine::types::game_state::WaitingFor;
        use futures_util::SinkExt;
        use server_core::protocol::WireFormat;
        use tokio_tungstenite::tungstenite::Message as WsMessage;
        for format in [None, Some(WireFormat::GzipEnvelopeV1)] {
            let table = NativeTable::new().await;
            let work = table.app.context.socket_hooks.arm_parser_work();
            let outcome = tokio::time::timeout(Duration::from_secs(15), async {
                table.keep_all().await;
                let mut socket = table.connect_with_format(PlayerId(0), format).await;
                let _opponent = table.connect(PlayerId(1)).await;
                let session = crate::lock_session(&table.app.sessions, &table.key.game_code).await.unwrap();
                let (lease, ()) = table.app.context.game_executor.with_session(session, |session| {
                    let config = ContestConfig {
                        countdown_ms: 1,
                        inactivity_timeout_ms: 60_000,
                        reconnect_grace_ms: 60_000,
                        max_active_ms: 60_000,
                        ..Default::default()
                    };
                    session.contest.policy.config = config;
                    session.state.phase = engine::types::phase::Phase::PreCombatMain;
                    let source_id = *session.state.objects.keys().next().unwrap();
                    session.state.waiting_for = WaitingFor::PhysicalContest {
                        contest: Box::new(ContestState::new(71, ContestKind::Staring, PlayerId(0), PlayerId(1), config)),
                        source_id,
                    };
                }).await;
                drop(lease);
                crate::ensure_contest_driver(
                    &table.app.context.game_executor, &table.app.sessions, &table.app.connections,
                    &table.app.draft_sessions, &table.app.game_db, &table.app.game_spectators,
                    &table.app.lobby, &table.app.lobby_subscribers, &table.app.tournament_hosting,
                    &table.app.draft_spectators, &table.app.db, &table.app.combos, &table.key.game_code,
                ).await;
                loop {
                    let lease = crate::lock_session(&table.app.sessions, &table.key.game_code).await.unwrap();
                    let active = matches!(&lease.state.waiting_for, WaitingFor::PhysicalContest { contest, .. } if contest.phase == ContestPhase::Active);
                    drop(lease);
                    if active { break; }
                    tokio::task::yield_now().await;
                }
                for seq in 1..=40 {
                    send_test_message(&mut socket, &ClientMessage::ContestClick { contest: 71, seq }, format.is_some()).await;
                }
                // Hello + Reconnect spent two of thirty slots. The frozen quota
                // clock proves all forty clicks arrive in the same work window.
                work.wait_rate_limited(12).await;
                let mut command = serde_json::to_value(ClientMessage::Action { action: GameAction::PassPriority }).unwrap();
                command["command_id"] = serde_json::json!(719_001);
                command["padding"] = serde_json::json!("x".repeat(4096));
                let json = command.to_string();
                assert!(json.len() > 1024, "exercise a command beyond the old compact recovery cap");
                let frame = match crate::wire::encode_json_message_sync(json, format.is_some()).unwrap() {
                    axum::extract::ws::Message::Text(text) => WsMessage::Text(text.to_string().into()),
                    axum::extract::ws::Message::Binary(bytes) => WsMessage::Binary(bytes),
                    _ => unreachable!("an application command is text or binary"),
                };
                socket.send(frame).await.unwrap();
                work.wait_rate_limited(13).await;
                send_test_message(&mut socket, &ClientMessage::Ping { timestamp: 719 }, format.is_some()).await;
                let mut pong = false;
                let mut progress = false;
                let mut refusal = false;
                while !pong || !progress || !refusal {
                    let json = receive_wire_json(&mut socket).await;
                    match serde_json::from_str::<ServerMessage>(&json).unwrap() {
                        ServerMessage::Pong { timestamp: 719 } => pong = true,
                        ServerMessage::ActionFailed { .. } => {
                            let header: serde_json::Value = serde_json::from_str(&json).unwrap();
                            assert_eq!(header["command_id"], 719_001);
                            refusal = true;
                        }
                        ServerMessage::ContestProgress { contest: 71, clicks, .. } => {
                            for (player, count) in clicks {
                                if player == PlayerId(0) {
                                    assert!(count <= 40, "a click was applied twice");
                                    progress |= count == 40;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                assert_eq!(work.counts(), (crate::RATE_LIMIT_MESSAGES as usize + 12, 13),
                    "only twelve recovery-admitted compact clicks get an extra typed parse");
                assert_eq!(table.app.context.metrics.ws_quota_discard_count(), 0);
            }).await;
            table.server.abort();
            outcome.unwrap_or_else(|error| {
                panic!("{format:?} forty-click burst stalled or closed its socket: {error}")
            });
        }
    });
}

#[test]
fn policy_compliant_click_refill_preserves_correlated_completion() {
    run_async_test(|| async {
        use engine::types::contest::{ContestConfig, ContestKind, ContestPhase, ContestState};
        use engine::types::game_state::WaitingFor;
        use futures_util::{SinkExt, StreamExt};
        use server_core::protocol::WireFormat;
        use tokio_tungstenite::tungstenite::Message as WsMessage;

        for format in [None, Some(WireFormat::GzipEnvelopeV1)] {
            let table = NativeTable::new().await;
            let work = table.app.context.socket_hooks.arm_parser_work();
            let outcome = tokio::time::timeout(Duration::from_secs(20), async {
                table.keep_all().await;
                let mut socket = table.connect_with_format(PlayerId(0), format).await;
                let _opponent = table.connect(PlayerId(1)).await;
                let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                    .await
                    .unwrap();
                let (lease, burst) = table
                    .app
                    .context
                    .game_executor
                    .with_session(session, |session| {
                        let config = ContestConfig {
                            countdown_ms: 0,
                            inactivity_timeout_ms: 60_000,
                            reconnect_grace_ms: 60_000,
                            max_active_ms: 60_000,
                            ..Default::default()
                        };
                        session.contest.policy.config = config;
                        session.state.phase = engine::types::phase::Phase::PreCombatMain;
                        let source_id = *session.state.objects.keys().next().unwrap();
                        session.state.waiting_for = WaitingFor::PhysicalContest {
                            contest: Box::new(ContestState::new(
                                72,
                                ContestKind::Staring,
                                PlayerId(0),
                                PlayerId(1),
                                config,
                            )),
                            source_id,
                        };
                        session.contest.policy.click_burst
                    })
                    .await;
                drop(lease);
                let clicks = burst + 20;
                assert!(clicks >= 60, "exercise the old exhausted-refusal boundary");
                crate::ensure_contest_driver(
                    &table.app.context.game_executor,
                    &table.app.sessions,
                    &table.app.connections,
                    &table.app.draft_sessions,
                    &table.app.game_db,
                    &table.app.game_spectators,
                    &table.app.lobby,
                    &table.app.lobby_subscribers,
                    &table.app.tournament_hosting,
                    &table.app.draft_spectators,
                    &table.app.db,
                    &table.app.combos,
                    &table.key.game_code,
                )
                .await;
                loop {
                    let lease = crate::lock_session(&table.app.sessions, &table.key.game_code)
                        .await
                        .unwrap();
                    let active = matches!(&lease.state.waiting_for,
                        WaitingFor::PhysicalContest { contest, .. }
                            if contest.phase == ContestPhase::Active);
                    drop(lease);
                    if active {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
                for seq in 1..=clicks {
                    if seq > burst {
                        // Twenty refill clicks over ~700 ms stay below the
                        // policy's 30/s rate after its initial forty-click burst.
                        tokio::time::sleep(Duration::from_millis(35)).await;
                    }
                    send_test_message(
                        &mut socket,
                        &ClientMessage::ContestClick { contest: 72, seq },
                        format.is_some(),
                    )
                    .await;
                    // One frozen decoder window, without letting ingress
                    // capacity conceal the distinct work-allowance regression.
                    work.wait_completed(2 + seq as usize).await;
                }
                let mut command = serde_json::to_value(ClientMessage::Action {
                    action: GameAction::PassPriority,
                })
                .unwrap();
                command["command_id"] = serde_json::json!(720_001);
                command["padding"] = serde_json::json!("x".repeat(4096));
                let frame =
                    crate::wire::encode_json_message_sync(command.to_string(), format.is_some())
                        .unwrap();
                let frame = match frame {
                    axum::extract::ws::Message::Text(text) => {
                        WsMessage::Text(text.to_string().into())
                    }
                    axum::extract::ws::Message::Binary(bytes) => WsMessage::Binary(bytes),
                    _ => unreachable!("application command encoding"),
                };
                socket.send(frame).await.unwrap();
                work.wait_completed(3 + clicks as usize).await;
                loop {
                    let json = receive_wire_json(&mut socket).await;
                    if matches!(
                        serde_json::from_str::<ServerMessage>(&json).unwrap(),
                        ServerMessage::ActionFailed { .. }
                    ) {
                        let header: serde_json::Value = serde_json::from_str(&json).unwrap();
                        assert_eq!(header["command_id"], 720_001);
                        break;
                    }
                }
                // The frozen probe window may be spent by legitimate clicks;
                // native control liveness does not depend on JSON probe credit.
                socket
                    .send(WsMessage::Ping(vec![72, 1].into()))
                    .await
                    .unwrap();
                loop {
                    match socket.next().await.unwrap().unwrap() {
                        WsMessage::Pong(bytes) if bytes.as_ref() == [72, 1] => break,
                        WsMessage::Text(_)
                        | WsMessage::Binary(_)
                        | WsMessage::Ping(_)
                        | WsMessage::Pong(_) => {}
                        frame => panic!("legitimate policy traffic closed the socket: {frame:?}"),
                    }
                }
                let quota = crate::RATE_LIMIT_MESSAGES as usize;
                let over_quota = clicks as usize - (quota - 2);
                assert_eq!(work.counts(), (quota * 2, over_quota + 1));
                assert_eq!(
                    table.app.context.metrics.ws_quota_discard_count(),
                    (over_quota - quota) as u64,
                );
                assert_eq!(
                    table
                        .app
                        .context
                        .metrics
                        .ws_disconnect_count(crate::socket_disconnect::Cause::QuotaDiscardOverflow),
                    0,
                );
            })
            .await;
            table.server.abort();
            outcome.unwrap_or_else(|error| {
                panic!("{format:?} maximal contest stream lost owned completion: {error}")
            });
        }
    });
}

async fn age_hosted_listing(
    app: &crate::AppState,
    code: &str,
) -> Vec<lobby_broker::LobbyRegistration> {
    let mut broker = app.lobby.lock().await;
    // Preserve the registration generation while advancing its fixture age.
    // No production clock override or five-minute wall-clock sleep is needed.
    let mut snapshot = serde_json::to_value(broker.lobby()).unwrap();
    let game = &mut snapshot["games"][code];
    game["created_at"] = serde_json::json!(0);
    game["last_seen"] = serde_json::json!(0);
    *broker.lobby_mut() = serde_json::from_value(snapshot).unwrap();
    let reported = broker.lobby().check_expired(300, &crate::SysEnv);
    assert!(reported
        .iter()
        .any(|registration| registration.game_code() == code));
    reported
}

#[test]
fn socket_hosted_json_pings_keep_the_listing_alive() {
    run_async_test(|| async {
        for mode in [crate::ServerMode::Full, crate::ServerMode::LobbyOnly] {
            let (url, server, _directory, app) = spawn_server(
                mode,
                crate::draft_pools::DraftPools::default(),
                Arc::new(basic_land_test_database()),
                crate::ServerContext::default(),
            )
            .await;
            let outcome = tokio::time::timeout(Duration::from_secs(15), async {
                let mut socket = connect_and_hello(url).await;
                send_test_message(
                    &mut socket,
                    &ClientMessage::CreateGameWithSettings {
                        deck: DeckData {
                            main_deck: vec!["Network Test Land".to_string(); 60],
                            ..Default::default()
                        },
                        display_name: "Heartbeat Host".to_string(),
                        public: true,
                        password: None,
                        timer_seconds: None,
                        player_count: 2,
                        match_config: Default::default(),
                        ai_seats: Vec::new(),
                        format_config: Some(FormatConfig::free_for_all()),
                        room_name: None,
                        host_peer_id: matches!(mode, crate::ServerMode::LobbyOnly)
                            .then(|| "heartbeat-peer".to_string()),
                        draft_metadata: None,
                        start_when_full: true,
                        ranked: false,
                        requested_code: None,
                        booster_pack_pool: None,
                    },
                    false,
                )
                .await;
                let code = loop {
                    match recv_server_message(&mut socket).await {
                        ServerMessage::GameCreated { game_code, .. } => break game_code,
                        ServerMessage::Error { message, .. } => {
                            panic!("{mode:?} host creation failed: {message}")
                        }
                        _ => {}
                    }
                };
                // Delimit creation through the application FIFO before aging.
                // Only broker-hosted rooms publish a heartbeat registration.
                send_test_message(&mut socket, &ClientMessage::SubscribeLobby, false).await;
                loop {
                    if matches!(
                        recv_server_message(&mut socket).await,
                        ServerMessage::LobbyUpdate { .. }
                    ) {
                        break;
                    }
                }
                for timestamp in 1..=3 {
                    if matches!(mode, crate::ServerMode::LobbyOnly) {
                        let _ = age_hosted_listing(&app, &code).await;
                    }
                    send_test_message(&mut socket, &ClientMessage::Ping { timestamp }, false).await;
                    loop {
                        if matches!(
                            recv_server_message(&mut socket).await,
                            ServerMessage::Pong { timestamp: echoed } if echoed == timestamp
                        ) {
                            break;
                        }
                    }
                    match mode {
                        crate::ServerMode::Full => {
                            // Full rooms are session-owned, not broker-owned.
                            // Force a stale report AFTER the Pong, then drive
                            // the same session/draft and lobby phases as main's
                            // production expiry task. A live host must keep its
                            // room even without a broker heartbeat stamp.
                            let mut reported = age_hosted_listing(&app, &code).await;
                            tokio::time::timeout(Duration::from_secs(5), async {
                                loop {
                                    let drafts =
                                        crate::live_draft_codes(&app.draft_sessions, &reported)
                                            .await;
                                    let sweep = {
                                        let mut sessions = app.sessions.lock().await;
                                        crate::handle_expired_lobby_games(
                                            &mut sessions,
                                            &app.game_db,
                                            &reported,
                                            &drafts,
                                        )
                                    };
                                    let routes = crate::ExpiredLobbyRoutes::capture(
                                        &sweep,
                                        &app.connections,
                                        &app.game_spectators,
                                    )
                                    .await;
                                    crate::finish_lobby_expiry_sweep(
                                        &app.lobby,
                                        &app.lobby_subscribers,
                                        &app.connections,
                                        &app.game_spectators,
                                        &app.sessions,
                                        &app.tournament_hosting,
                                        &app.game_db,
                                        &sweep,
                                        routes,
                                        &crate::SysEnv,
                                    )
                                    .await;
                                    assert!(
                                        app.sessions.lock().await.contains_game(&code),
                                        "lobby age retired a connected Full host's room",
                                    );
                                    let broker = app.lobby.lock().await;
                                    assert!(broker.lobby().public_game(&code).is_some());
                                    reported = broker.lobby().check_expired(300, &crate::SysEnv);
                                    if !reported
                                        .iter()
                                        .any(|registration| registration.game_code() == code)
                                    {
                                        break;
                                    }
                                    drop(broker);
                                    // A busy session is legitimately deferred
                                    // by the sweep; model its next tick.
                                    tokio::task::yield_now().await;
                                }
                            })
                            .await
                            .expect("the production sweep failed to keep a live Full room");
                        }
                        crate::ServerMode::LobbyOnly => {
                            // Pong and HostRefresh are independent. Do not send
                            // another broker command that could mask a missing
                            // refresh from this actual socket heartbeat.
                            tokio::time::timeout(Duration::from_secs(5), async {
                                loop {
                                    let broker = app.lobby.lock().await;
                                    assert!(broker.lobby().public_game(&code).is_some());
                                    if !broker
                                        .lobby()
                                        .check_expired(300, &crate::SysEnv)
                                        .iter()
                                        .any(|registration| registration.game_code() == code)
                                    {
                                        break;
                                    }
                                    drop(broker);
                                    tokio::task::yield_now().await;
                                }
                            })
                            .await
                            .expect("a real JSON Ping failed to refresh its broker-hosted listing");
                        }
                    }
                }
            })
            .await;
            server.abort();
            outcome.unwrap_or_else(|error| {
                panic!("{mode:?} hosted socket lifecycle failed: {error}");
            });
        }
    });
}

fn codec_deck() -> DeckData {
    DeckData {
        main_deck: vec!["Network Test Land".to_string(); 60],
        ..Default::default()
    }
}

async fn codec_create(table: &NativeTable, players: u8) -> (FullSessionKey, CodecPeer) {
    let mut host = codec_hello(&table.url, false, Some(serde_json::json!(["StateCodecV1"]))).await;
    host.send(&crate::socket_test_hooks::room_request(
        codec_deck(),
        players,
        None,
    ))
    .await;
    loop {
        let reply = host.next().await;
        match reply.value["type"].as_str().unwrap() {
            "GameCreated" => {
                return (
                    serde_json::from_value(reply.value["data"]["full_key"].clone()).unwrap(),
                    host,
                )
            }
            "Error" => panic!("create failed: {}", reply.value),
            _ => {}
        }
    }
}

#[test]
fn codec_dual_attachment_cross_game_authority() {
    run_async_test(|| async {
        use crate::socket_test_hooks::ResyncPoint;
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(20), async {
            table.keep_all().await;
            let mut peer = codec_seat(&table, PlayerId(0), false).await;
            let (other_key, mut host) = codec_create(&table, 2).await;
            let mut guest =
                codec_hello(&table.url, false, Some(serde_json::json!(["StateCodecV1"]))).await;
            guest
                .send(&ClientMessage::JoinGame {
                    game_code: other_key.game_code.clone(),
                    deck: codec_deck(),
                })
                .await;
            assert_projection(&guest.state().await.value, &other_key, PlayerId(1));
            assert_projection(&host.state().await.value, &other_key, PlayerId(0));
            assert_ne!(other_key, table.key);
            peer.send(&ClientMessage::SpectatorJoin {
                game_code: other_key.game_code.clone(),
            })
            .await;
            assert_projection(
                &peer.state().await.value,
                &other_key,
                crate::SPECTATOR_PLAYER_ID,
            );
            assert_projection(&peer.resync().await.value, &table.key, PlayerId(0));
            let built = table
                .app
                .context
                .socket_hooks
                .arm_resync(ResyncPoint::Built);
            peer.send(&ClientMessage::ResyncState).await;
            built.entered.notified().await;
            table
                .app
                .connections
                .lock()
                .await
                .get_mut(&table.key.game_code)
                .unwrap()
                .remove(&PlayerId(0));
            built.release.notify_one();
            let public = peer.state().await;
            assert_eq!(public.kind, Some(state_codec::FrameKind::Full));
            assert_projection(&public.value, &other_key, crate::SPECTATOR_PLAYER_ID);
            let session = crate::lock_session(&table.app.sessions, &other_key.game_code)
                .await
                .unwrap();
            let reference = state_update_reference(&session, None);
            assert_eq!(
                public.value, reference,
                "different-game spectator fallback is structural parity"
            );
            drop(session);
            peer.baseline = None;
            assert_projection(
                &peer.resync().await.value,
                &other_key,
                crate::SPECTATOR_PLAYER_ID,
            );
        })
        .await;
        table.server.abort();
        outcome.expect("sequential cross-game leases and selected attachment authority");
    });
}

#[test]
fn codec_prestart_and_builder_provenance() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(20), async {
            let (key, mut host) = codec_create(&table, 4).await;
            let mut joiner =
                codec_hello(&table.url, false, Some(serde_json::json!(["StateCodecV1"]))).await;
            joiner
                .send(&ClientMessage::JoinGame {
                    game_code: key.game_code.clone(),
                    deck: codec_deck(),
                })
                .await;
            let prestart = joiner.state().await;
            assert_eq!(prestart.value["type"], "StateUpdate");
            assert_eq!(prestart.kind, Some(state_codec::FrameKind::Full));
            assert_projection(&prestart.value, &key, PlayerId(1));
            let recovered = joiner.resync().await;
            assert_projection(&recovered.value, &key, PlayerId(1));
            assert_eq!(
                recovered.value["data"]["legal_actions"],
                serde_json::json!([])
            );
            host.resync().await;
            // Draft attachment, direct start, broadcast and reconnect all consume
            // this same session-bound builder; their broader lifecycle is phase 3.
            let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                .await
                .unwrap();
            let decision = crate::DecisionSnapshot::from_state(&session.state);
            for player in [PlayerId(0), PlayerId(1), PlayerId(3)] {
                let message = crate::build_game_started_message(
                    &session,
                    &decision,
                    player,
                    None,
                    Vec::new(),
                );
                assert_projection(&serde_json::to_value(message).unwrap(), &table.key, player);
            }
            let spectator = crate::build_spectator_game_started_message(&session).unwrap();
            assert_projection(
                &serde_json::to_value(spectator).unwrap(),
                &table.key,
                crate::SPECTATOR_PLAYER_ID,
            );
        })
        .await;
        table.server.abort();
        outcome.expect("all native producer builders carry runtime/viewer provenance");
    });
}

/// Controlled ordinary publication for projection fixtures, not gameplay dispatch.
/// Keep the session publication lease through mutation, references and delivery.
async fn lifecycle_publication(
    table: &NativeTable,
    key: &FullSessionKey,
    mutate: impl FnOnce(&mut GameSession) + Send + 'static,
) -> (Vec<serde_json::Value>, u64) {
    lifecycle_publication_before_flush(table, key, mutate, async {}).await
}

/// [`lifecycle_publication`] with `before_flush` run between the seat enqueue
/// and the spectator flush.
async fn lifecycle_publication_before_flush(
    table: &NativeTable,
    key: &FullSessionKey,
    mutate: impl FnOnce(&mut GameSession) + Send + 'static,
    before_flush: impl std::future::Future<Output = ()>,
) -> (Vec<serde_json::Value>, u64) {
    let session = crate::lock_session(&table.app.sessions, &key.game_code)
        .await
        .unwrap();
    let mut publisher = super::StateUpdatePublisher::capture(
        &table.app.connections,
        Some(&table.app.game_spectators),
        key.clone(),
        session.player_count,
        session.state.eliminated_players.clone(),
        session.rewind_options(),
    )
    .await;
    let (lease, (publisher, references, revision)) = table
        .app
        .context
        .game_executor
        .with_session(session, move |session| {
            mutate(session);
            engine::game::public_state::bump_state_revision(&mut session.state);
            engine::game::public_state::mark_public_state_all_dirty(&mut session.state);
            engine::game::public_state::finalize_public_state(&mut session.state);
            session.advance_state_revision();
            let mut references: Vec<_> = (0..session.player_count)
                .map(|seat| state_update_reference(session, Some(PlayerId(seat))))
                .collect();
            references.push(state_update_reference(session, None));
            let decision = crate::DecisionSnapshot::from_state(&session.state);
            let source = super::StateUpdateSource {
                revision: session.state_revision,
                state: &session.state,
                events: std::borrow::Cow::Borrowed(&[]),
                log_entries: &[],
                saying: false,
                decision: Some((&decision).into()),
            };
            source.admissible().unwrap();
            publisher.publish(&source);
            (publisher, references, session.state_revision)
        })
        .await;
    before_flush.await;
    publisher.finish(&table.app.context.game_executor).await;
    drop(lease);
    (references, revision)
}

#[test]
fn codec_bound_socket_withheld_then_delta() {
    run_async_test(|| async {
        use state_codec::FrameKind;

        const CAP: usize = 256 * 1024;
        let table = NativeTable::capped_duel(CAP).await;
        let outcome = tokio::time::timeout(Duration::from_secs(30), async {
            table.keep_all().await;
            let mut peer = codec_seat(&table, PlayerId(0), false).await;
            let baseline = peer.resync().await;
            assert_eq!(baseline.kind, Some(FrameKind::Full));
            assert!(baseline.payload_bytes < CAP);
            peer.fence(false).await;
            let before = peer.baseline.clone().unwrap();
            let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                .await
                .unwrap();
            let id = session.state.players[0].hand[0];
            let name = session.state.objects[&id].name.clone();
            drop(session);
            let (_, withheld_revision) =
                lifecycle_publication(&table, &table.key, move |session| {
                    session.state.objects.get_mut(&id).unwrap().name = "x".repeat(CAP * 2);
                })
                .await;
            let notice = loop {
                let reply = peer.next().await;
                if reply.value["type"] == "StateWithheld" {
                    break reply;
                }
                assert_ne!(
                    reply.value["type"], "StateUpdate",
                    "oversized state was sent"
                );
            };
            assert_eq!(notice.value["data"]["state_revision"], withheld_revision);
            assert_eq!(
                notice.value["data"]["withheld"],
                serde_json::json!({ "type": "StateUpdate" })
            );
            assert!(notice.payload_bytes <= CAP);
            assert!(notice.kind.is_none());
            assert_eq!(
                peer.baseline.as_ref().unwrap().as_bytes(),
                before.as_bytes()
            );
            assert_eq!(
                peer.baseline.as_ref().unwrap().revision(),
                before.revision()
            );
            let (references, revision) =
                lifecycle_publication(&table, &table.key, move |session| {
                    session.state.objects.get_mut(&id).unwrap().name = name;
                    session.state.players[0].life -= 1;
                })
                .await;
            let next = peer.state().await;
            assert_eq!(next.kind, Some(FrameKind::Delta));
            assert_eq!(next.value["data"]["state_revision"], revision);
            assert_eq!(next.value, references[0]);
            assert!(next.payload_bytes <= CAP);
            peer.fence(false).await;
        })
        .await;
        table.server.abort();
        outcome.expect("bounded codec socket recovery");
    });
}

/// One spectator, no AI or connected seats: real publication/transport and HTTP
/// collection, not command-driven full-game or resource acceptance.
#[test]
fn ws_sent_payload_negotiated_full_delta_totals() {
    run_async_test(|| async {
        use state_codec::FrameKind;
        for gzip in [false, true] {
            let table = NativeTable::new().await;
            let outcome = tokio::time::timeout(Duration::from_secs(30), async {
                table.keep_all().await;
                let mut peer = codec_hello(&table.url, gzip, Some(serde_json::json!(["StateCodecV1"]))).await;
                peer.send(&ClientMessage::SpectatorJoin { game_code: table.key.game_code.clone() }).await;
                let bootstrap = peer.state().await;
                assert_eq!(bootstrap.kind, Some(FrameKind::Full));
                assert_projection(&bootstrap.value, &table.key, crate::SPECTATOR_PLAYER_ID);
                assert!(bootstrap.payload_bytes > 0);
                let mut full = bootstrap.payload_bytes as u64;
                let mut delta = 0_u64;
                println!("P4-5 gzip={gzip}: bootstrap Full payload={}", bootstrap.payload_bytes);
                for expected in [FrameKind::Full, FrameKind::Delta] {
                    let before = peer.baseline.clone().unwrap();
                    let (references, _) = lifecycle_publication(&table, &table.key, |_| {}).await;
                    let reply = peer.state().await;
                    assert_eq!(state_codec::encode(Some(&before), peer.baseline.as_ref().unwrap()).unwrap().kind(), expected, "codec-alone exact pair premise");
                    assert_eq!(reply.kind, Some(expected));
                    assert_eq!(&reply.value, references.last().unwrap());
                    assert!(reply.payload_bytes > 0);
                    match expected { FrameKind::Full => full += reply.payload_bytes as u64, FrameKind::Delta => delta += reply.payload_bytes as u64 }
                    println!("P4-5 gzip={gzip}: ordinary {expected:?} payload={}", reply.payload_bytes);
                }
                let recovery = peer.resync().await;
                full += recovery.payload_bytes as u64;
                let before = peer.baseline.clone().unwrap();
                lifecycle_publication(&table, &table.key, |_| {}).await;
                let reply = peer.state().await;
                assert_eq!(state_codec::encode(Some(&before), peer.baseline.as_ref().unwrap()).unwrap().kind(), FrameKind::Delta);
                assert_eq!(reply.kind, Some(FrameKind::Delta));
                delta += reply.payload_bytes as u64;
                peer.fence(false).await;
                let url = format!("http://{}/metrics", table.url.strip_prefix("ws://").unwrap().strip_suffix("/ws").unwrap());
                for _ in 0..2 {
                    let body = reqwest::get(&url).await.unwrap().error_for_status().unwrap().text().await.unwrap();
                    for (label, expected) in [("full", full), ("delta", delta), ("state_update", 0), ("game_started", 0)] {
                        let sample = format!("phase_ws_sent_payload_bytes_total{{frame_type=\"{label}\"}} {expected}");
                        assert_eq!(body.lines().filter(|line| *line == sample).count(), 1, "{sample}\n{body}");
                    }
                    assert_eq!(body.lines().filter(|line| line.starts_with("phase_ws_sent_payload_bytes_total{")).count(), 6);
                    for label in ["full", "delta", "state_update", "game_started", "other", "control"] {
                        let prefix = format!("phase_ws_sent_payload_bytes_total{{frame_type=\"{label}\"}} ");
                        assert_eq!(body.lines().filter(|line| line.starts_with(&prefix)).count(), 1);
                    }
                }
                println!("P4-5 gzip={gzip}: HTTP full={full} delta={delta}, legacy=0; two scrapes after FIFO fence");
            }).await;
            table.server.abort();
            outcome.expect("negotiated state bytes must equal the public metrics scrape");
        }
    });
}

#[test]
fn codec_lifecycle_visibility_revocation_delta() {
    run_async_test(|| async {
        use engine::types::zones::Zone;
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(30), async {
            table.keep_all().await;
            let viewer = PlayerId(0);
            let owner = PlayerId(1);
            let mut peer = codec_seat(&table, viewer, false).await;
            let mut owner_peer = codec_seat(&table, owner, false).await;
            peer.fence(true).await;
            owner_peer.fence(true).await;
            let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                .await
                .unwrap();
            let id = session.state.players[usize::from(owner.0)].hand[0];
            let identity = session.state.objects[&id].name.clone();
            assert_eq!(session.state.objects[&id].owner, owner);
            assert_eq!(session.state.objects[&id].zone, Zone::Hand);
            assert_ne!(owner, viewer);
            assert!(!session.state.debug_mode);
            assert!(session.state.active_full_turn_control.is_none());
            assert!(session.state.active_combat_phase_control.is_none());
            assert!(!session.state.private_look_ids.contains(&id));
            assert!(!session.state.revealed_cards.contains(&id));
            assert!(!session.state.public_revealed_cards.contains(&id));
            assert!(!session.state.holds_stack_bound_reveal(id));
            assert!(!session.state.viewer_knows_card_identity(viewer, id));
            let object_key = id.0.to_string();
            let hidden_before = state_update_reference(&session, Some(viewer));
            assert_eq!(
                hidden_before["data"]["state"]["objects"][&object_key]["id"],
                id.0
            );
            // GameObject serde omits false display visibility; absence is the
            // exact hidden wire representation, not JSON null or false.
            assert!(hidden_before["data"]["state"]["objects"][&object_key]
                .get("display_visible_to_viewer")
                .is_none());
            assert_ne!(
                hidden_before["data"]["state"]["objects"][&object_key]["name"],
                identity
            );
            drop(session);

            // Arrange ONLY the public reveal precondition. This is not a
            // command-produced reveal/bounce: revocation below uses real engine
            // zone placement, finalization, projection and ordinary publication.
            let (visible, visible_revision) =
                lifecycle_publication(&table, &table.key, move |session| {
                    session.state.public_revealed_cards.insert(id);
                })
                .await;
            let visible_frame = peer.state().await;
            let visible_owner = owner_peer.state().await;
            assert_eq!(visible_frame.value["type"], "StateUpdate");
            assert_eq!(visible_frame.kind, Some(state_codec::FrameKind::Full));
            assert_projection(&visible_frame.value, &table.key, viewer);
            assert_eq!(visible_frame.value, visible[usize::from(viewer.0)]);
            assert_eq!(visible_owner.value, visible[usize::from(owner.0)]);
            for reference in [&visible_frame.value, &visible_owner.value] {
                let object = &reference["data"]["state"]["objects"][&object_key];
                assert_eq!(object["name"], identity);
                assert_eq!(object["display_visible_to_viewer"], true);
            }
            let baseline = peer.baseline.clone().unwrap();

            // CR 400.7: each real zone exit revokes prior-occurrence disclosure.
            // CR 400.2: a returned opponent hand card has hidden identity.
            let (hidden, hidden_revision) =
                lifecycle_publication(&table, &table.key, move |session| {
                    let mut move_events = Vec::new();
                    engine::game::zones::move_to_zone(
                        &mut session.state,
                        id,
                        Zone::Library,
                        &mut move_events,
                    );
                    assert!(session.state.players[usize::from(owner.0)]
                        .library
                        .contains(&id));
                    assert!(!session.state.players[usize::from(owner.0)]
                        .hand
                        .contains(&id));
                    engine::game::zones::move_to_zone(
                        &mut session.state,
                        id,
                        Zone::Hand,
                        &mut move_events,
                    );
                    assert!(!move_events.is_empty());
                    assert!(session.state.players[usize::from(owner.0)]
                        .hand
                        .contains(&id));
                    assert!(!session.state.players[usize::from(owner.0)]
                        .library
                        .contains(&id));
                    assert_eq!(session.state.objects[&id].zone, Zone::Hand);
                    assert!(!session.state.public_revealed_cards.contains(&id));
                    assert!(!session.state.viewer_knows_card_identity(viewer, id));
                    // Deliberately publish EMPTY events, matching the reference;
                    // shared land names cannot prove object-specific filtering.
                })
                .await;
            let hidden_frame = peer.state().await;
            let hidden_owner = owner_peer.state().await;
            assert_eq!(hidden_owner.value, hidden[usize::from(owner.0)]);
            let owner_object = &hidden_owner.value["data"]["state"]["objects"][&object_key];
            assert_eq!(owner_object["name"], identity);
            assert_eq!(owner_object["display_visible_to_viewer"], true);
            let hidden_object =
                &hidden[usize::from(viewer.0)]["data"]["state"]["objects"][&object_key];
            assert_eq!(
                hidden_object["id"], id.0,
                "hidden object is retained, not removed"
            );
            assert_eq!(
                hidden_object["name"].as_str().unwrap(),
                hidden_before["data"]["state"]["objects"][&object_key]["name"]
                    .as_str()
                    .unwrap()
            );
            assert!(hidden_object.get("display_visible_to_viewer").is_none());
            assert_ne!(hidden_object["name"], identity);
            let candidate = peer.baseline.as_ref().unwrap();
            let selection = state_codec::encode(Some(&baseline), candidate)
                .unwrap()
                .kind();
            eprintln!(
                "F receipt: id={id:?} owner={owner:?} viewer={viewer:?} identity={identity:?} \
                 memberships=Hand->Library->Hand public_marker=false authorities=public-only->none \
                 finalized_revisions={visible_revision}->{hidden_revision} \
                 viewer=visible->hidden owner=visible codec_alone={selection:?} delivered={:?}",
                hidden_frame.kind
            );
            assert!(hidden_revision > visible_revision);
            assert_eq!(selection, state_codec::FrameKind::Delta);
            assert_eq!(hidden_frame.kind, Some(state_codec::FrameKind::Delta));
            assert_projection(&hidden_frame.value, &table.key, viewer);
            assert_eq!(hidden_frame.value, hidden[usize::from(viewer.0)]);
            assert_eq!(
                hidden_frame.value["data"]["state"]["objects"][&object_key],
                *hidden_object
            );
            peer.fence(false).await;
            owner_peer.fence(false).await;
        })
        .await;
        table.server.abort();
        outcome.expect("F production projection and same-viewer delivered Delta premise");
    });
}

#[test]
fn codec_lifecycle_spectator_dual_attachment_cross_game() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(30), async {
            table.keep_all().await;
            let mut peer = codec_seat(&table, PlayerId(0), false).await;
            let (other_key, mut host) = codec_create(&table, 2).await;
            let mut guest =
                codec_hello(&table.url, false, Some(serde_json::json!(["StateCodecV1"]))).await;
            guest
                .send(&ClientMessage::JoinGame {
                    game_code: other_key.game_code.clone(),
                    deck: codec_deck(),
                })
                .await;
            assert_eq!(guest.state().await.value["type"], "GameStarted");
            assert_eq!(host.state().await.value["type"], "GameStarted");
            peer.send(&ClientMessage::SpectatorJoin {
                game_code: other_key.game_code.clone(),
            })
            .await;
            let bootstrap = peer.state().await;
            assert_eq!(bootstrap.kind, Some(state_codec::FrameKind::Full));
            assert_projection(&bootstrap.value, &other_key, crate::SPECTATOR_PLAYER_ID);
            assert!(
                table.app.connections.lock().await[&table.key.game_code].contains_key(&PlayerId(0))
            );
            assert_eq!(
                table.app.game_spectators.lock().await[&other_key.game_code].len(),
                1
            );
            let mut sequence = Vec::new();
            for (key, viewer, expected) in [
                (&table.key, PlayerId(0), state_codec::FrameKind::Full),
                (&table.key, PlayerId(0), state_codec::FrameKind::Delta),
                (
                    &other_key,
                    crate::SPECTATOR_PLAYER_ID,
                    state_codec::FrameKind::Full,
                ),
                (
                    &other_key,
                    crate::SPECTATOR_PLAYER_ID,
                    state_codec::FrameKind::Delta,
                ),
            ] {
                let baseline = peer.baseline.clone().unwrap();
                let (references, revision) = lifecycle_publication(&table, key, |_| {}).await;
                let reply = peer.state().await;
                let selection =
                    state_codec::encode(Some(&baseline), peer.baseline.as_ref().unwrap())
                        .unwrap()
                        .kind();
                sequence.push((
                    key.game_code.clone(),
                    viewer,
                    revision,
                    reply.kind,
                    selection,
                ));
                eprintln!("cross-game receipt: {sequence:?}");
                assert_projection(&reply.value, key, viewer);
                let reference = if viewer == crate::SPECTATOR_PLAYER_ID {
                    references.last().unwrap()
                } else {
                    &references[usize::from(viewer.0)]
                };
                assert_eq!(&reply.value, reference);
                if expected == state_codec::FrameKind::Delta {
                    assert_eq!(selection, expected, "exact consecutive same-view pair");
                }
                assert_eq!(reply.kind, Some(expected), "{sequence:?}");
            }
            peer.fence(false).await;
        })
        .await;
        table.server.abort();
        outcome.expect("cross-game A,A,B,B ordinary publications with both routes intact");
    });
}

#[test]
fn codec_lifecycle_ai_burst_preserves_every_revision() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(30), async {
            // Reconnect itself runs AI. Attach BOTH humans before enabling it.
            let mut host = codec_seat(&table, PlayerId(0), false).await;
            let mut pending = codec_seat(&table, PlayerId(3), true).await;
            let mut spectator = codec_spectator(&table, false).await;
            let mut legacy = codec_hello(&table.url, false, None).await;
            legacy
                .send(&ClientMessage::SpectatorJoin {
                    game_code: table.key.game_code.clone(),
                })
                .await;
            assert_eq!(legacy.state().await.kind, None);
            host.fence(true).await;
            pending.fence(true).await;
            spectator.fence(true).await;
            pending.resync().await;
            spectator.resync().await;
            let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                .await
                .unwrap();
            let (lease, initial_revision) = table
                .app
                .context
                .game_executor
                .with_session(session, |session| {
                    enable_ai(session, [PlayerId(1), PlayerId(2)]);
                    session.state_revision
                })
                .await;
            drop(lease);
            let gate = table.app.context.game_executor.arm_historical_publication();
            host.send(&ClientMessage::Action {
                action: GameAction::MulliganDecision {
                    choice: MulliganChoice::Keep,
                },
            })
            .await;
            gate.entered.notified().await;
            gate.release.notify_one();
            let mut revisions = Vec::new();
            let mut selections = Vec::new();
            let (final_frame, final_legacy) = loop {
                let baseline = pending.baseline.clone().unwrap();
                let reply = pending.state().await;
                let selection =
                    state_codec::encode(Some(&baseline), pending.baseline.as_ref().unwrap())
                        .unwrap()
                        .kind();
                let revision = reply.value["data"]["state_revision"].as_u64().unwrap();
                revisions.push(revision);
                selections.push((selection, reply.kind));
                let spectator_baseline = spectator.baseline.clone().unwrap();
                let public = spectator.state().await;
                let public_selection = state_codec::encode(
                    Some(&spectator_baseline),
                    spectator.baseline.as_ref().unwrap(),
                )
                .unwrap()
                .kind();
                let old_public = legacy.state().await;
                assert_eq!(old_public.kind, None);
                assert_eq!(public.value, old_public.value);
                assert_eq!(public.value["data"]["state_revision"], revision);
                assert_eq!(public.kind, Some(public_selection));
                assert_projection(&reply.value, &table.key, PlayerId(3));
                assert_eq!(revision, initial_revision + revisions.len() as u64);
                assert_eq!(reply.kind, Some(selection));
                if !reply.value["data"]["legal_actions"]
                    .as_array()
                    .unwrap()
                    .is_empty()
                {
                    break (reply, old_public);
                }
                assert_eq!(reply.value["data"]["auto_pass_recommended"], false);
                for key in [
                    "end_continuous_effect_offers",
                    "mana_payment_shortcut_actions",
                    "spell_costs",
                    "legal_actions_by_object",
                    "activation_block_reasons",
                ] {
                    assert!(reply.value["data"].get(key).is_none(), "intermediate {key}");
                }
                assert!(
                    revisions.len() < 128,
                    "AI never reached pending human: {}",
                    reply.value
                );
            };
            let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                .await
                .unwrap();
            eprintln!(
                "AI receipt: human=PlayerId(0) action=Keep AI=[1,2] \
                 revisions={initial_revision}->{revisions:?} selections={selections:?} \
                 waiting_for={:?} final_legal_actions={}",
                session.state.waiting_for, final_frame.value["data"]["legal_actions"]
            );
            assert_eq!(session.state_revision, *revisions.last().unwrap());
            assert!(revisions.len() >= 3, "human plus >1 actual AI transition");
            assert!(
                selections
                    .windows(2)
                    .any(|pair| pair.iter().all(|entry| *entry
                        == (
                            state_codec::FrameKind::Delta,
                            Some(state_codec::FrameKind::Delta)
                        ))),
                "two consecutive exact eligible/delivered Delta pairs: {selections:?}"
            );
            assert!(!final_frame.value["data"]["legal_actions"]
                .as_array()
                .unwrap()
                .is_empty());
            // Independent legacy delivery supplies the actual final batch
            // inputs; live canonical state and decision supply projection.
            // This is transport parity, not an independent AI/rules oracle.
            let events: Vec<engine::types::events::GameEvent> =
                serde_json::from_value(final_legacy.value["data"]["events"].clone()).unwrap();
            let logs: Vec<engine::types::log::GameLogEntry> = serde_json::from_value(
                final_legacy.value["data"]
                    .get("log_entries")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!([])),
            )
            .unwrap();
            let decision = crate::DecisionSnapshot::from_state(&session.state);
            let source = super::StateUpdateSource {
                revision: session.state_revision,
                state: &session.state,
                events: std::borrow::Cow::Borrowed(&events),
                log_entries: &logs,
                saying: false,
                decision: Some((&decision).into()),
            };
            let expected = crate::build_state_update_message(
                &source,
                &table.key,
                PlayerId(3),
                session.rewind_options(),
                &session.state.eliminated_players,
            );
            assert_eq!(final_frame.value, serde_json::to_value(expected).unwrap());
            drop(session);
            pending.fence(false).await;
            spectator.fence(false).await;
            legacy.fence(false).await;
        })
        .await;
        table.server.abort();
        outcome.expect("AI burst premise and final pending-human decision");
    });
}

#[test]
fn codec_lifecycle_approved_takeback_is_automatic() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(30), async {
            table.keep_all().await;
            let mut peers = Vec::new();
            for seat in 0..4 {
                peers.push(codec_seat(&table, PlayerId(seat), false).await);
            }
            for peer in &mut peers {
                peer.fence(true).await;
            }
            let (actor, action) = current_action(&table).await;
            let (before, before_state, _) = resync_reference(&table, Some(actor)).await;
            peers[usize::from(actor.0)]
                .send(&ClientMessage::Action {
                    action: action.clone(),
                })
                .await;
            for peer in &mut peers {
                peer.state().await;
            }
            let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                .await
                .unwrap();
            assert_eq!(session.hosting(), server_core::session::HostingMode::Shared);
            let (requester, recorded_before) = session.takeback.history().next_back().unwrap();
            assert_eq!(
                requester, actor,
                "requester comes from actual recorded action"
            );
            assert_eq!(
                serde_json::to_value(&recorded_before.players).unwrap(),
                before_state["players"]
            );
            let voters = session.human_seats();
            let preapproval_revision = session.state_revision;
            drop(session);
            let baseline = peers[usize::from(requester.0)].baseline.clone().unwrap();
            peers[usize::from(requester.0)]
                .send(&ClientMessage::RequestTakeback(None))
                .await;
            for peer in &mut peers {
                let prompt = peer.next().await;
                assert_eq!(
                    prompt.value["type"], "TakebackRequested",
                    "{}",
                    prompt.value
                );
                assert_eq!(prompt.value["data"]["requester"], requester.0);
            }
            let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                .await
                .unwrap();
            let approvals: Vec<_> = voters.iter().copied().filter(|p| *p != requester).collect();
            let ai_seats: Vec<_> = session.ai_seats.iter().copied().collect();
            let vote = session
                .takeback
                .pending_vote(&session.state, &ai_seats)
                .unwrap();
            assert_eq!(vote.requester, requester);
            assert_eq!(vote.voters, approvals);
            let approved = session.takeback.approvals().unwrap();
            assert_eq!(approved.len(), 1);
            assert!(approved.contains(&requester));
            drop(session);
            for (index, voter) in approvals.iter().enumerate() {
                peers[usize::from(voter.0)]
                    .send(&ClientMessage::RespondTakeback { approve: true })
                    .await;
                if index + 1 != approvals.len() {
                    peers[usize::from(voter.0)].fence(false).await;
                    let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                        .await
                        .unwrap();
                    assert_eq!(session.takeback.approvals().unwrap().len(), index + 2);
                }
            }
            let mut approved_frames = Vec::new();
            for peer in &mut peers {
                let approved = peer.state().await;
                let resolved = peer.next().await;
                assert_eq!(resolved.value["type"], "TakebackResolved");
                assert_eq!(resolved.value["data"]["resolution"], "approved");
                approved_frames.push(approved);
            }
            let approved = &approved_frames[usize::from(requester.0)];
            let selection = state_codec::encode(
                Some(&baseline),
                peers[usize::from(requester.0)].baseline.as_ref().unwrap(),
            )
            .unwrap()
            .kind();
            let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                .await
                .unwrap();
            eprintln!(
                "takeback receipt: recorded_action={action:?} requester={requester:?} \
                 voters={voters:?} approvals={approvals:?} pending_then_resolved={} \
                 revisions={preapproval_revision}->{} codec_alone={selection:?} delivered={:?}",
                !session.takeback.is_pending(),
                session.state_revision,
                approved.kind
            );
            assert!(!session.takeback.is_pending());
            assert!(session.state_revision > preapproval_revision);
            assert_eq!(selection, state_codec::FrameKind::Delta);
            assert_eq!(approved.kind, Some(state_codec::FrameKind::Delta));
            for (seat, reply) in approved_frames.iter().enumerate() {
                assert_eq!(
                    reply.value,
                    state_update_reference(&session, Some(PlayerId(seat as u8)))
                );
                assert!(reply.value.get("command_id").is_none());
                assert_eq!(reply.value["data"]["events"], serde_json::json!([]));
                assert!(reply.value["data"].get("log_entries").is_none());
            }
            for field in [
                "phase",
                "priority_player",
                "active_player",
                "turn_number",
                "waiting_for",
            ] {
                assert_eq!(
                    approved.value["data"]["state"].get(field).unwrap(),
                    before["data"]["state"].get(field).unwrap(),
                    "restored {field}"
                );
            }
            drop(session);
            let (actor, action) = current_action(&table).await;
            peers[usize::from(actor.0)]
                .send(&ClientMessage::Action { action })
                .await;
            for peer in &mut peers {
                let baseline = peer.baseline.clone().unwrap();
                let next = peer.state().await;
                let selection =
                    state_codec::encode(Some(&baseline), peer.baseline.as_ref().unwrap())
                        .unwrap()
                        .kind();
                assert_eq!(selection, state_codec::FrameKind::Delta);
                assert_eq!(next.kind, Some(state_codec::FrameKind::Delta));
                peer.fence(false).await;
            }
        })
        .await;
        table.server.abort();
        outcome.expect("actual unanimous approved takeback uses automatic monotonic Delta");
    });
}

async fn lifecycle_seats(table: &NativeTable, gzip: bool) -> Vec<CodecPeer> {
    let mut peers = Vec::new();
    for seat in 0..4 {
        peers.push(codec_seat(table, PlayerId(seat), gzip).await);
    }
    for peer in &mut peers {
        peer.fence(true).await;
    }
    peers
}

/// Predict only the engine's event/log inputs on a throwaway canonical clone;
/// the command, mutation, routes and delivered snapshots remain production.
/// References use the resulting live state and the ordinary decision builder,
/// not resync's empty-event approximation.
async fn lifecycle_action(
    table: &NativeTable,
    key: &FullSessionKey,
    peers: &mut [CodecPeer],
    command_id: Option<u64>,
) -> (PlayerId, Vec<CodecReply>, Vec<serde_json::Value>) {
    let session = crate::lock_session(&table.app.sessions, &key.game_code)
        .await
        .unwrap();
    let (lease, (actor, action, events, logs)) = table
        .app
        .context
        .game_executor
        .with_session(session, |session| {
            assert!(session.ai_seats.is_empty());
            let actor = server_core::acting_players(&session.state)[0];
            let decision = crate::DecisionSnapshot::from_state(&session.state);
            let action = decision
                .legal_actions
                .iter()
                .find(|action| matches!(action, GameAction::PassPriority))
                .or_else(|| decision.legal_actions.first())
                .unwrap()
                .clone();
            let mut predicted = session.state.clone();
            let result =
                engine::game::engine::apply(&mut predicted, actor, action.clone()).unwrap();
            (actor, action, result.events, result.log_entries)
        })
        .await;
    drop(lease);
    if let Some(id) = command_id {
        send_command_frame(&mut peers[usize::from(actor.0)].socket, &action, id).await;
    } else {
        peers[usize::from(actor.0)]
            .send(&ClientMessage::Action { action })
            .await;
    }
    let mut replies = Vec::new();
    for peer in peers.iter_mut() {
        let baseline = peer.baseline.clone();
        let reply = peer.state().await;
        if let Some(kind) = reply.kind {
            let selection = state_codec::encode(baseline.as_ref(), peer.baseline.as_ref().unwrap())
                .unwrap()
                .kind();
            assert_eq!(kind, selection, "exact ordinary pair selection");
        }
        replies.push(reply);
    }
    let session = crate::lock_session(&table.app.sessions, &key.game_code)
        .await
        .unwrap();
    let (lease, references) = table
        .app
        .context
        .game_executor
        .with_session(session, move |session| {
            let decision = crate::DecisionSnapshot::from_state(&session.state);
            let source = super::StateUpdateSource {
                revision: session.state_revision,
                state: &session.state,
                events: std::borrow::Cow::Borrowed(&events),
                log_entries: &logs,
                saying: false,
                decision: Some((&decision).into()),
            };
            let mut references = Vec::new();
            for seat in 0..session.player_count {
                let message = crate::build_state_update_message(
                    &source,
                    &session.full_runtime.as_ref().unwrap().key,
                    PlayerId(seat),
                    session.rewind_options(),
                    &session.state.eliminated_players,
                );
                let mut value = serde_json::to_value(message).unwrap();
                if actor == PlayerId(seat) {
                    if let Some(id) = command_id {
                        value["command_id"] = id.into();
                    }
                }
                references.push(value);
            }
            references.push(
                serde_json::to_value(
                    crate::build_spectator_state_update_message(
                        &session.full_runtime.as_ref().unwrap().key,
                        &session.state,
                        &events,
                        &logs,
                        session.state_revision,
                    )
                    .unwrap(),
                )
                .unwrap(),
            );
            references
        })
        .await;
    drop(lease);
    for (seat, reply) in replies.iter().enumerate() {
        assert_eq!(
            reply.value, references[seat],
            "complete seat {seat} ordinary Envelope"
        );
    }
    (actor, replies, references)
}

#[test]
fn codec_lifecycle_player_reconnect_full_then_delta() {
    run_async_test(|| async {
        for gzip in [false, true] {
            let table = NativeTable::new().await;
            let outcome = tokio::time::timeout(Duration::from_secs(30), async {
                table.keep_all().await;
                let mut peers = lifecycle_seats(&table, gzip).await;
                let (_, first, _) = lifecycle_action(&table, &table.key, &mut peers, None).await;
                assert!(first
                    .iter()
                    .all(|reply| reply.kind == Some(state_codec::FrameKind::Full)));
                let (_, second, _) = lifecycle_action(&table, &table.key, &mut peers, None).await;
                assert!(second
                    .iter()
                    .all(|reply| reply.kind == Some(state_codec::FrameKind::Delta)));
                let (returning, _) = current_action(&table).await;
                let slot = usize::from(returning.0);
                peers[slot].socket.close(None).await.unwrap();
                let mut fresh =
                    codec_hello(&table.url, gzip, Some(serde_json::json!(["StateCodecV1"]))).await;
                assert!(fresh.baseline.is_none());
                fresh
                    .send(&ClientMessage::Reconnect {
                        game_code: table.key.game_code.clone(),
                        player_token: table.tokens[slot].clone(),
                        full_key: table.key.clone(),
                    })
                    .await;
                let bootstrap = fresh.state().await;
                assert_eq!(bootstrap.kind, Some(state_codec::FrameKind::Full));
                assert_eq!(bootstrap.value["type"], "GameStarted");
                assert_projection(&bootstrap.value, &table.key, returning);
                assert!(!bootstrap.value["data"]["legal_actions"]
                    .as_array()
                    .unwrap()
                    .is_empty());
                let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                    .await
                    .unwrap();
                let decision = crate::DecisionSnapshot::from_state(&session.state);
                assert_eq!(
                    bootstrap.value,
                    serde_json::to_value(crate::build_game_started_message(
                        &session,
                        &decision,
                        returning,
                        None,
                        Vec::new(),
                    ))
                    .unwrap()
                );
                drop(session);
                peers[slot] = fresh;
                for (seat, peer) in peers.iter_mut().enumerate() {
                    peer.fence(seat != slot).await;
                }
                let (_, first, _) = lifecycle_action(&table, &table.key, &mut peers, None).await;
                assert_eq!(first[slot].kind, Some(state_codec::FrameKind::Full));
                let (_, second, _) = lifecycle_action(&table, &table.key, &mut peers, None).await;
                assert_eq!(second[slot].kind, Some(state_codec::FrameKind::Delta));
                for peer in &mut peers {
                    peer.fence(false).await;
                }
            })
            .await;
            table.server.abort();
            outcome.expect("fresh reconnect bootstrap then ordinary Full/Delta without resync");
        }
    });
}

#[test]
fn codec_lifecycle_replaced_socket_is_fenced() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(30), async {
            table.keep_all().await;
            let mut peers = lifecycle_seats(&table, false).await;
            lifecycle_action(&table, &table.key, &mut peers, None).await;
            let (_, old_frames, _) = lifecycle_action(&table, &table.key, &mut peers, None).await;
            assert_eq!(old_frames[0].kind, Some(state_codec::FrameKind::Delta));
            let old_sender =
                table.app.connections.lock().await[&table.key.game_code][&PlayerId(0)].clone();
            let replacement = codec_seat(&table, PlayerId(0), false).await;
            let new_sender =
                table.app.connections.lock().await[&table.key.game_code][&PlayerId(0)].clone();
            assert!(!old_sender.same_channel(&new_sender));
            let mut old = std::mem::replace(&mut peers[0], replacement);
            for (seat, peer) in peers.iter_mut().enumerate() {
                peer.fence(seat != 0).await;
            }
            // Replacement can announce PlayerCount on the old socket. Drain
            // ordinary controls, while forbidding any post-cutover state.
            old.fence(false).await;
            send_command_frame(&mut old.socket, &GameAction::PassPriority, 8301).await;
            let denied = loop {
                let reply = old.next().await;
                match reply.value["type"].as_str().unwrap() {
                    "ActionFailed" => break reply,
                    "StateUpdate" | "GameStarted" | "Error" | "ActionRejected" => panic!(
                        "stale action disclosed state or changed failure class: {}",
                        reply.value
                    ),
                    // SubscribeLobby also emits ordinary tournament controls
                    // after its LobbyUpdate delimiter.
                    _ => {}
                }
            };
            assert_eq!(denied.value["type"], "ActionFailed");
            assert_eq!(
                denied.value["data"]["message"],
                crate::FULL_SOCKET_AUTHORITY_REJECTION
            );
            assert_eq!(denied.value["command_id"], 8301);
            old.send(&ClientMessage::ResyncState).await;
            old.denial(crate::FULL_SOCKET_AUTHORITY_REJECTION).await;
            lifecycle_action(&table, &table.key, &mut peers, None).await;
            let (_, continuing, _) = lifecycle_action(&table, &table.key, &mut peers, None).await;
            assert_eq!(continuing[0].kind, Some(state_codec::FrameKind::Delta));
            // lifecycle_action acquired the publication lease after all sends;
            // only now is this local FIFO a no-stale-publication proof.
            old.fence(false).await;
        })
        .await;
        table.server.abort();
        outcome.expect("replacement owns the route; stale command and resync disclose no state");
    });
}

async fn lifecycle_second_game(table: &NativeTable) -> (FullSessionKey, Vec<CodecPeer>) {
    let (key, mut host) = codec_create(table, 2).await;
    let mut guest = codec_hello(&table.url, false, Some(serde_json::json!(["StateCodecV1"]))).await;
    guest
        .send(&ClientMessage::JoinGame {
            game_code: key.game_code.clone(),
            deck: codec_deck(),
        })
        .await;
    assert_eq!(guest.state().await.value["type"], "GameStarted");
    assert_eq!(host.state().await.value["type"], "GameStarted");
    (key, vec![host, guest])
}

#[test]
fn codec_lifecycle_spectator_join_and_switch() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(30), async {
            table.keep_all().await;
            let mut peers = lifecycle_seats(&table, false).await;
            let mut spectator = codec_spectator(&table, true).await;
            for expected in [state_codec::FrameKind::Full, state_codec::FrameKind::Delta] {
                let baseline = spectator.baseline.clone().unwrap();
                let (_, seats, references) =
                    lifecycle_action(&table, &table.key, &mut peers, None).await;
                let public = spectator.state().await;
                assert_eq!(public.kind, Some(expected));
                assert_eq!(
                    state_codec::encode(Some(&baseline), spectator.baseline.as_ref().unwrap())
                        .unwrap()
                        .kind(),
                    expected
                );
                assert_eq!(&public.value, references.last().unwrap());
                assert!(seats.iter().all(|reply| reply.kind == Some(expected)));
                let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                    .await
                    .unwrap();
                let id = session.state.players[0].hand[0];
                let object_key = id.0.to_string();
                assert_eq!(
                    seats[0].value["data"]["state"]["objects"][&object_key]["name"],
                    session.state.objects[&id].name
                );
                assert_eq!(
                    seats[0].value["data"]["state"]["objects"][&object_key]
                        ["display_visible_to_viewer"],
                    true
                );
                assert!(public.value["data"]["state"]["objects"][&object_key]
                    .get("display_visible_to_viewer")
                    .is_none());
                assert_eq!(public.value["data"]["legal_actions"], serde_json::json!([]));
            }
            let (other_key, mut other_peers) = lifecycle_second_game(&table).await;
            assert_ne!(other_key, table.key);
            spectator
                .send(&ClientMessage::SpectatorJoin {
                    game_code: other_key.game_code.clone(),
                })
                .await;
            let bootstrap = spectator.state().await;
            assert_eq!(bootstrap.value["type"], "GameStarted");
            assert_eq!(bootstrap.kind, Some(state_codec::FrameKind::Full));
            assert_projection(&bootstrap.value, &other_key, crate::SPECTATOR_PLAYER_ID);
            for expected in [state_codec::FrameKind::Full, state_codec::FrameKind::Delta] {
                let baseline = spectator.baseline.clone().unwrap();
                let (_, _, references) =
                    lifecycle_action(&table, &other_key, &mut other_peers, None).await;
                let public = spectator.state().await;
                assert_eq!(public.kind, Some(expected));
                assert_eq!(
                    state_codec::encode(Some(&baseline), spectator.baseline.as_ref().unwrap())
                        .unwrap()
                        .kind(),
                    expected
                );
                assert_projection(&public.value, &other_key, crate::SPECTATOR_PLAYER_ID);
                assert_eq!(&public.value, references.last().unwrap());
            }
            spectator.fence(false).await;
        })
        .await;
        table.server.abort();
        outcome.expect("spectator public bootstrap and key switch each reach ordinary Delta");
    });
}

#[test]
fn codec_lifecycle_spectator_switch_discards_captured_publication() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(30), async {
            table.keep_all().await;
            let mut spectator = codec_spectator(&table, false).await;
            let (other_key, mut other_peers) = lifecycle_second_game(&table).await;
            spectator.fence(false).await;
            for peer in &mut other_peers {
                peer.fence(true).await;
            }
            let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                .await
                .unwrap();
            let mut publisher = super::StateUpdatePublisher::capture(
                &table.app.connections,
                Some(&table.app.game_spectators),
                table.key.clone(),
                session.player_count,
                session.state.eliminated_players.clone(),
                session.rewind_options(),
            )
            .await;
            let (lease, publisher) = table
                .app
                .context
                .game_executor
                .with_session(session, move |session| {
                    let decision = crate::DecisionSnapshot::from_state(&session.state);
                    let source = super::StateUpdateSource {
                        revision: session.state_revision,
                        state: &session.state,
                        events: std::borrow::Cow::Borrowed(&[]),
                        log_entries: &[],
                        saying: false,
                        decision: Some((&decision).into()),
                    };
                    publisher.publish(&source);
                    assert_eq!(
                        publisher.spectator_frames.len(),
                        1,
                        "positive captured A route/frame"
                    );
                    publisher
                })
                .await;
            spectator
                .send(&ClientMessage::SpectatorJoin {
                    game_code: other_key.game_code.clone(),
                })
                .await;
            let bootstrap = spectator.state().await;
            assert_eq!(bootstrap.kind, Some(state_codec::FrameKind::Full));
            assert_projection(&bootstrap.value, &other_key, crate::SPECTATOR_PLAYER_ID);
            spectator.fence(false).await;
            for peer in &mut other_peers {
                peer.fence(false).await;
            }
            let state_totals = || {
                use crate::metrics::WsFrameType;
                [WsFrameType::Full, WsFrameType::Delta]
                    .map(|kind| table.app.context.metrics.ws_sent_payload_bytes(kind))
            };
            let before_discard = state_totals();
            publisher.finish(&table.app.context.game_executor).await;
            drop(lease);
            spectator.fence(false).await;
            assert_eq!(
                state_totals(),
                before_discard,
                "staged A frame discarded before writer"
            );
            println!("P4-6 staged A=1, quiet state totals before/after discard={before_discard:?}");
            for expected in [state_codec::FrameKind::Full, state_codec::FrameKind::Delta] {
                let baseline = spectator.baseline.clone().unwrap();
                let (_, _, references) =
                    lifecycle_action(&table, &other_key, &mut other_peers, None).await;
                let public = spectator.state().await;
                assert_projection(&public.value, &other_key, crate::SPECTATOR_PLAYER_ID);
                assert_eq!(public.kind, Some(expected));
                assert_eq!(
                    state_codec::encode(Some(&baseline), spectator.baseline.as_ref().unwrap())
                        .unwrap()
                        .kind(),
                    expected
                );
                assert_eq!(&public.value, references.last().unwrap());
            }
            spectator.fence(false).await;
        })
        .await;
        table.server.abort();
        outcome.expect("captured A publication cannot follow B bootstrap or poison its baseline");
    });
}

#[test]
fn codec_lifecycle_prestart_join_then_start() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(30), async {
            let (key, host) = codec_create(&table, 4).await;
            let mut peers = vec![host];
            for seat in 1..4 {
                let mut peer =
                    codec_hello(&table.url, false, Some(serde_json::json!(["StateCodecV1"]))).await;
                peer.send(&ClientMessage::JoinGame {
                    game_code: key.game_code.clone(),
                    deck: codec_deck(),
                })
                .await;
                let first = peer.state().await;
                assert_eq!(first.kind, Some(state_codec::FrameKind::Full));
                assert_projection(&first.value, &key, PlayerId(seat));
                if seat < 3 {
                    assert_eq!(first.value["type"], "StateUpdate");
                    assert_eq!(first.value["data"]["legal_actions"], serde_json::json!([]));
                    let session = crate::lock_session(&table.app.sessions, &key.game_code)
                        .await
                        .unwrap();
                    assert!(!session.game_started);
                    assert_eq!(
                        session
                            .player_tokens
                            .iter()
                            .filter(|token| !token.is_empty())
                            .count(),
                        usize::from(seat) + 1
                    );
                } else {
                    assert_eq!(first.value["type"], "GameStarted");
                }
                peers.push(peer);
            }
            for (seat, peer) in peers.iter_mut().enumerate().take(3) {
                let bootstrap = peer.state().await;
                assert_eq!(bootstrap.value["type"], "GameStarted");
                assert_eq!(bootstrap.kind, Some(state_codec::FrameKind::Full));
                assert_projection(&bootstrap.value, &key, PlayerId(seat as u8));
            }
            for expected in [state_codec::FrameKind::Full, state_codec::FrameKind::Delta] {
                let (_, updates, _) = lifecycle_action(&table, &key, &mut peers, None).await;
                assert!(updates.iter().all(|reply| reply.kind == Some(expected)));
            }
        })
        .await;
        table.server.abort();
        outcome.expect("prestart join state then started bootstrap and ordinary Full/Delta");
    });
}

#[test]
fn codec_lifecycle_reconnect_does_not_replay_older_history() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(30), async {
            let mut host = codec_seat(&table, PlayerId(0), false).await;
            let _old = codec_seat(&table, PlayerId(3), false).await;
            host.fence(true).await;
            let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                .await
                .unwrap();
            let (lease, initial) = table
                .app
                .context
                .game_executor
                .with_session(session, |session| {
                    enable_ai(session, [PlayerId(1), PlayerId(2)]);
                    session.state_revision
                })
                .await;
            drop(lease);
            let gate = table.app.context.game_executor.arm_historical_publication();
            host.send(&ClientMessage::Action {
                action: GameAction::MulliganDecision {
                    choice: MulliganChoice::Keep,
                },
            })
            .await;
            gate.entered.notified().await;
            let mut returning =
                codec_hello(&table.url, false, Some(serde_json::json!(["StateCodecV1"]))).await;
            returning
                .send(&ClientMessage::Reconnect {
                    game_code: table.key.game_code.clone(),
                    player_token: table.tokens[3].clone(),
                    full_key: table.key.clone(),
                })
                .await;
            returning
                .send(&ClientMessage::Ping { timestamp: 8319 })
                .await;
            let mut bootstrap = None;
            loop {
                let reply = returning.next().await;
                match reply.value["type"].as_str().unwrap() {
                    "Pong" => {
                        assert_eq!(reply.value["data"]["timestamp"], 8319);
                        break;
                    }
                    "GameStarted" => {
                        bootstrap = Some(reply);
                    }
                    "StateUpdate" | "Error" => {
                        panic!("reconnect before bootstrap: {}", reply.value)
                    }
                    _ => {}
                }
            }
            gate.release.notify_one();
            let bootstrap = match bootstrap {
                Some(reply) => reply,
                None => returning.state().await,
            };
            assert_eq!(bootstrap.kind, Some(state_codec::FrameKind::Full));
            assert_eq!(bootstrap.value["type"], "GameStarted");
            assert_projection(&bootstrap.value, &table.key, PlayerId(3));
            let revision = bootstrap.value["data"]["state_revision"].as_u64().unwrap();
            assert!(revision >= initial + 3);
            assert!(!bootstrap.value["data"]["legal_actions"]
                .as_array()
                .unwrap()
                .is_empty());
            // Join the historical publication before the local application
            // fence; Ping above established only reader admission.
            loop {
                let reply = host.state().await;
                if reply.value["data"]["state_revision"].as_u64().unwrap() >= revision {
                    break;
                }
            }
            returning.fence(false).await;
            returning
                .send(&ClientMessage::Action {
                    action: GameAction::MulliganDecision {
                        choice: MulliganChoice::Keep,
                    },
                })
                .await;
            let next = returning.state().await;
            assert!(next.value["data"]["state_revision"].as_u64().unwrap() > revision);
        })
        .await;
        table.server.abort();
        outcome.expect("codec replacement bootstrap fences already-captured AI history");
    });
}

/// After a seat was sent a counter event with its number, the frames that bring the seat back carry
/// the state and don't repeat the event: `GameStarted` on a reconnect, and a resync's update.
#[test]
fn codec_lifecycle_reconnect_does_not_replay_counter_recipient_incarnation() {
    use engine::game::scenario::GameScenario;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::identifiers::ObjectId;
    use engine::types::mana::{ManaType, ManaUnit};
    use engine::types::phase::Phase;
    use engine::types::zones::Zone;

    fn counter_events(frame: &serde_json::Value) -> Vec<serde_json::Value> {
        let events = frame["data"]["events"].as_array();
        events
            .into_iter()
            .flatten()
            .filter(|event| event["type"] == "CounterAdded")
            .map(|event| event["data"].clone())
            .collect()
    }

    run_async_test(|| async {
        // Battlegrowth on the stack over a Bears that no action has touched yet.
        let db = engine::database::card_db::CardDatabase::from_integration_fixture().unwrap();
        let mut scenario = GameScenario::new_with_format(FormatConfig::free_for_all(), 4, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let bears = scenario.add_real_card(PlayerId(0), "Grizzly Bears", Zone::Battlefield, &db);
        let growth = scenario.add_real_card(PlayerId(0), "Battlegrowth", Zone::Hand, &db);
        scenario.with_mana_pool(
            PlayerId(0),
            vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![])],
        );
        let mut runner = scenario.build();
        runner.cast(growth).target_object(bears).commit();
        let state = runner.state().clone();
        assert_eq!(state.stack.len(), 1);

        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(60), async {
            table.keep_all().await;
            let mut peers = lifecycle_seats(&table, false).await;
            let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                .await
                .unwrap();
            let (lease, ()) = table
                .app
                .context
                .game_executor
                .with_session(session, move |session| {
                    session.state = state;
                    session.advance_state_revision();
                })
                .await;
            drop(lease);

            // Every seat passes, and Battlegrowth resolves.
            let mut sent = None;
            for _ in 0..4 {
                let (actor, action) = current_action(&table).await;
                assert_eq!(action, GameAction::PassPriority);
                peers[usize::from(actor.0)]
                    .send(&ClientMessage::Action { action })
                    .await;
                let mut last = None;
                for peer in &mut peers {
                    last = Some(peer.state().await.value);
                }
                sent = last.filter(|frame| !counter_events(frame).is_empty());
                if sent.is_some() {
                    break;
                }
            }
            let sent = sent.expect("seat 3 is sent the counter event");
            let id = bears.0.to_string();
            let number = sent["data"]["state"]["objects"][&id]["incarnation"].clone();
            assert!(number.is_u64(), "reach: {number}");
            let [counter]: [serde_json::Value; 1] =
                counter_events(&sent).try_into().expect("one counter event");
            assert_eq!(counter["object_id"], bears.0);
            assert_eq!(counter["count"], 1);
            assert_eq!(counter["battlefield_incarnation"], number);

            let mut returning = codec_seat(&table, PlayerId(3), false).await;
            let started: serde_json::Value =
                serde_json::from_slice(returning.baseline.as_ref().unwrap().as_bytes()).unwrap();
            let resynced = returning.resync().await.value;
            for (frame, kind) in [(started, "GameStarted"), (resynced, "StateUpdate")] {
                assert_eq!(frame["type"], kind);
                let object = &frame["data"]["state"]["objects"][&id];
                assert_eq!(object["incarnation"], number, "{kind} carries the state");
                assert_eq!(object["counters"]["P1P1"], 1, "{kind} carries the counter");
                assert!(
                    !frame.to_string().contains(r#""type":"CounterAdded""#),
                    "{kind} repeats no event"
                );
            }
        })
        .await;
        table.server.abort();
        outcome.expect("reconnect and resync after a counter event");
    });
}

#[test]
fn codec_lifecycle_mixed_views_and_completion() {
    run_async_test(|| async {
        let table = NativeTable::new().await;
        let outcome = tokio::time::timeout(Duration::from_secs(30), async {
            table.keep_all().await;
            let mut peers = Vec::new();
            for (seat, offers) in [
                Some(serde_json::json!(["StateCodecV1"])),
                Some(serde_json::json!(["UnknownCodec"])),
                None,
                Some(serde_json::json!(["StateCodecV1"])),
            ]
            .into_iter()
            .enumerate()
            {
                let mut peer = codec_hello(&table.url, false, offers).await;
                peer.send(&ClientMessage::Reconnect {
                    game_code: table.key.game_code.clone(),
                    player_token: table.tokens[seat].clone(),
                    full_key: table.key.clone(),
                })
                .await;
                let bootstrap = peer.state().await;
                assert_eq!(bootstrap.kind.is_some(), seat == 0 || seat == 3);
                peers.push(peer);
            }
            let mut spectator = codec_spectator(&table, true).await;
            let mut legacy = codec_hello(&table.url, false, None).await;
            legacy
                .send(&ClientMessage::SpectatorJoin {
                    game_code: table.key.game_code.clone(),
                })
                .await;
            assert_eq!(legacy.state().await.kind, None);
            for peer in &mut peers {
                peer.fence(true).await;
            }
            let (actor, _) = current_action(&table).await;
            let (own, _, _) = resync_reference(&table, Some(actor)).await;
            assert!(!own["data"]["legal_actions"].as_array().unwrap().is_empty());
            for (step, command_id) in [Some(8401), None, None, None].into_iter().enumerate() {
                let (actor, replies, references) =
                    lifecycle_action(&table, &table.key, &mut peers, command_id).await;
                let baseline = spectator.baseline.clone().unwrap();
                let public = spectator.state().await;
                let old_public = legacy.state().await;
                assert_eq!(old_public.kind, None);
                assert_eq!(public.value, old_public.value);
                assert_eq!(&public.value, references.last().unwrap());
                assert_eq!(
                    state_codec::encode(Some(&baseline), spectator.baseline.as_ref().unwrap())
                        .unwrap()
                        .kind(),
                    public.kind.unwrap()
                );
                assert!(public.value.get("command_id").is_none());
                for (seat, reply) in replies.iter().enumerate() {
                    assert_eq!(reply.kind.is_some(), seat == 0 || seat == 3);
                    match command_id {
                        Some(id) if PlayerId(seat as u8) == actor => {
                            assert_eq!(reply.value["command_id"], id)
                        }
                        Some(_) | None => assert!(reply.value.get("command_id").is_none()),
                    }
                }
                let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                    .await
                    .unwrap();
                // All opening decisions are complete. Require a single post-action
                // actor so wrong-audience checks cannot pass in a simultaneous decision.
                // Derive authority from live state, not the command submitter or builder.
                let post_action_actors = server_core::acting_players(&session.state);
                assert_eq!(post_action_actors.len(), 1, "single-actor audience fixture");
                let acting_reply = &replies[usize::from(post_action_actors[0].0)];
                assert!(
                    !acting_reply.value["data"]["legal_actions"]
                        .as_array()
                        .unwrap()
                        .is_empty(),
                    "delivered post-action actor has legal actions"
                );
                for (seat, reply) in replies.iter().enumerate() {
                    assert_eq!(
                        reply.value["data"]["state_revision"], session.state_revision,
                        "seat {seat} audience matches the resulting authoritative state"
                    );
                    if post_action_actors.contains(&PlayerId(seat as u8)) {
                        continue;
                    }
                    assert!(
                        reply.value["data"]["legal_actions"]
                            .as_array()
                            .unwrap()
                            .is_empty(),
                        "non-acting seat {seat} must not receive legal actions"
                    );
                    assert_eq!(
                        reply.value["data"]["auto_pass_recommended"], false,
                        "non-acting seat {seat} must not receive an auto-pass recommendation"
                    );
                    for key in [
                        "end_continuous_effect_offers",
                        "mana_payment_shortcut_actions",
                        "spell_costs",
                        "legal_actions_by_object",
                        "activation_block_reasons",
                    ] {
                        assert!(
                            reply.value["data"].get(key).is_none(),
                            "non-acting seat {seat} must omit {key}"
                        );
                    }
                }
                let id = session.state.players[0].hand[0];
                let object_key = id.0.to_string();
                assert_eq!(
                    replies[0].value["data"]["state"]["objects"][&object_key]["name"],
                    session.state.objects[&id].name
                );
                assert_eq!(
                    replies[0].value["data"]["state"]["objects"][&object_key]
                        ["display_visible_to_viewer"],
                    true
                );
                for value in [
                    &replies[1].value,
                    &replies[2].value,
                    &replies[3].value,
                    &public.value,
                ] {
                    assert!(value["data"]["state"]["objects"][&object_key]
                        .get("display_visible_to_viewer")
                        .is_none());
                }
                drop(session);
                if step == 1 {
                    let independent = peers[3].baseline.clone().unwrap();
                    let recovered = peers[0].resync().await;
                    assert_projection(&recovered.value, &table.key, PlayerId(0));
                    for peer in peers.iter_mut().skip(1) {
                        peer.fence(false).await;
                    }
                    spectator.fence(false).await;
                    legacy.fence(false).await;
                    assert_eq!(
                        peers[3].baseline.as_ref().unwrap().as_bytes(),
                        independent.as_bytes()
                    );
                }
                if step >= 2 {
                    assert_eq!(replies[0].kind, Some(state_codec::FrameKind::Delta));
                    assert_eq!(replies[3].kind, Some(state_codec::FrameKind::Delta));
                }
            }
            for peer in &mut peers {
                peer.fence(false).await;
            }
            spectator.fence(false).await;
            legacy.fence(false).await;
        })
        .await;
        table.server.abort();
        outcome.expect(
            "mixed recipient-local histories, complete projections and one-shot completion",
        );
    });
}

#[derive(Clone, Copy, Debug)]
enum CapabilityCase {
    Absent,
    UnknownOnly,
    Codec,
    Mixed,
}

#[derive(Clone, Copy, Debug)]
enum Audience {
    Seat(PlayerId),
    Spectator,
}

impl CapabilityCase {
    fn recipient(self, index: usize, seats: u8) -> Self {
        match self {
            Self::Absent | Self::UnknownOnly | Self::Codec => self,
            Self::Mixed => {
                if index == 0 {
                    Self::Absent
                } else if index == usize::from(seats) || (seats == 4 && index == 1) {
                    Self::UnknownOnly
                } else {
                    Self::Codec
                }
            }
        }
    }

    fn offers(self) -> Option<serde_json::Value> {
        match self {
            Self::Absent => None,
            Self::UnknownOnly => Some(serde_json::json!(["FutureStateCodec"])),
            Self::Codec => Some(serde_json::json!(["StateCodecV1"])),
            Self::Mixed => unreachable!("resolve the recipient before negotiation"),
        }
    }
}

async fn complete_peer(
    table: &NativeTable,
    audience: Audience,
    capability: CapabilityCase,
    gzip: bool,
) -> CodecPeer {
    let mut peer = codec_hello(&table.url, gzip, capability.offers()).await;
    peer.observation = Some(StateReceipts::default());
    // Include hello in the real ingress window, even though it carries no state.
    peer.pacing = Some(std::collections::VecDeque::from([
        tokio::time::Instant::now(),
    ]));
    let viewer = match audience {
        Audience::Seat(player) => {
            peer.send(&ClientMessage::Reconnect {
                game_code: table.key.game_code.clone(),
                player_token: table.tokens[usize::from(player.0)].clone(),
                full_key: table.key.clone(),
            })
            .await;
            player
        }
        Audience::Spectator => {
            peer.send(&ClientMessage::SpectatorJoin {
                game_code: table.key.game_code.clone(),
            })
            .await;
            crate::SPECTATOR_PLAYER_ID
        }
    };
    let bootstrap = peer.state().await;
    assert_eq!(bootstrap.value["type"], "GameStarted");
    assert_eq!(
        bootstrap.kind,
        matches!(capability, CapabilityCase::Codec).then_some(state_codec::FrameKind::Full)
    );
    assert_projection(&bootstrap.value, &table.key, viewer);
    // Observe any legitimate StateUpdate bootstrap through the same decoder.
    peer.fence(true).await;
    peer
}

fn receipt_epoch(
    peer: &mut CodecPeer,
    capability: CapabilityCase,
    index: usize,
    epoch: usize,
) -> StateReceipts {
    let receipt = peer.observation.take().unwrap();
    match capability {
        CapabilityCase::Codec => {
            assert!(
                receipt.frames[0] > 0 && receipt.frames[1] > 0,
                "Full and ordinary Delta in every epoch"
            );
            println!("P5 recipient={index} epoch={epoch} frames={:?} payload_bytes={:?} delta_ratio={:.6}",
                receipt.frames, receipt.bytes, receipt.frames[1] as f64 / (receipt.frames[0] + receipt.frames[1]) as f64);
        }
        CapabilityCase::Absent | CapabilityCase::UnknownOnly => {
            assert_eq!(&receipt.frames[..2], &[0, 0]);
            assert!(receipt.frames[2] > 0 && receipt.frames[3] > 0);
            println!(
                "P5 recipient={index} epoch={epoch} frames={:?} payload_bytes={:?} legacy",
                receipt.frames, receipt.bytes
            );
        }
        CapabilityCase::Mixed => unreachable!("recipient capability is concrete"),
    }
    receipt
}

/// Every decision is an engine-provided action sent over a real socket. The
/// retained session is final authority even after production retires its key.
async fn run_complete_socket_game(
    player_count: u8,
    capability: CapabilityCase,
    gzip: bool,
) -> Vec<crate::socket_mailbox::Envelope> {
    use engine::types::game_state::WaitingFor;
    use std::time::Instant;

    let table =
        NativeTable::with_player_count(GameExecutor::new(NonZeroUsize::MIN), player_count).await;
    let retained = table
        .app
        .sessions
        .lock()
        .await
        .session(&table.key.game_code)
        .unwrap();
    let started = Instant::now();
    let outcome = tokio::time::timeout(Duration::from_secs(15 * 60), async {
        let mut peers = Vec::new();
        let audiences: Vec<_> = (0..player_count).map(|seat| Audience::Seat(PlayerId(seat)))
            .chain([Audience::Spectator, Audience::Spectator]).collect();
        let capabilities: Vec<_> = (0..audiences.len()).map(|index| capability.recipient(index, player_count)).collect();
        for (audience, capability) in audiences.iter().zip(&capabilities) {
            peers.push(complete_peer(&table, *audience, *capability, gzip).await);
        }
        let recovery_seat = capabilities.iter().take(usize::from(player_count))
            .position(|case| matches!(case, CapabilityCase::Codec)).unwrap_or(0);
        let recovery_spectator = capabilities.iter().enumerate().skip(usize::from(player_count))
            .find(|(_, case)| matches!(case, CapabilityCase::Codec)).map(|(index, _)| index).unwrap_or(usize::from(player_count));
        let recovery_slots = [recovery_seat, recovery_spectator];
        let mut retired = Vec::new();
        let mut after_resync = None;
        let mut after_reconnect = None;
        for peer in &mut peers {
            peer.fence(true).await;
        }
        let initial = retained.lock().await;
        let libraries: Vec<_> = initial.state.players.iter().map(|p| p.library.len()).collect();
        let starting_actors = server_core::acting_players(&initial.state);
        println!("P5 G1 start case={capability:?} gzip={gzip} seats={player_count} libraries={libraries:?} actors={starting_actors:?}");
        assert!(initial.ai_seats.is_empty());
        drop(initial);
        let mut actions = 0_usize;
        let mut keeps = 0_usize;
        let mut cleanups = 0_usize;
        let mut state_bytes = 0_usize;
        let mut last_turn = 0;
        let mut eliminated = Vec::new();
        loop {
            let session = retained.lock().await;
            assert!(actions < 20_000, "action cap: {:?}", session.state.waiting_for);
            assert!(session.state.turn_number <= 256, "turn cap");
            let actor = server_core::acting_players(&session.state)[0];
            let decision = crate::DecisionSnapshot::from_state(&session.state);
            let action = decision
                .legal_actions
                .iter()
                .find(|action| matches!(action, GameAction::PassPriority))
                .or_else(|| {
                    decision.legal_actions.iter().find(|action| match action {
                        GameAction::MulliganDecision { choice } => *choice == MulliganChoice::Keep,
                        GameAction::SelectCards { .. } => {
                            matches!(session.state.waiting_for, WaitingFor::DiscardToHandSize { .. })
                        }
                        GameAction::DeclareAttackers { attacks, .. } => attacks.is_empty(),
                        GameAction::DeclareBlockers { assignments } => assignments.is_empty(),
                        _ => false,
                    })
                })
                .unwrap_or_else(|| panic!(
                    "unexpected prompt {:?}, legal={:?}",
                    session.state.waiting_for, decision.legal_actions
                ))
                .clone();
            assert!(!matches!(action, GameAction::Concede { .. }));
            keeps += usize::from(matches!(action, GameAction::MulliganDecision { .. }));
            // CR 514.1: Discard to maximum hand size using the legal cleanup choice.
            cleanups += usize::from(matches!(action, GameAction::SelectCards { .. }));
            let mut predicted = session.state.clone();
            let result = engine::game::engine::apply(&mut predicted, actor, action.clone()).unwrap();
            drop(session);
            let slot = usize::from(actor.0);
            peers[slot].send(&ClientMessage::Action { action }).await;
            let replies = futures_util::future::join_all(peers.iter_mut().map(CodecPeer::state)).await;
            actions += 1;
            let session = retained.lock().await;
            let decision = crate::DecisionSnapshot::from_state(&session.state);
            let source = super::StateUpdateSource {
                revision: session.state_revision,
                state: &session.state,
                events: std::borrow::Cow::Borrowed(&result.events),
                log_entries: &result.log_entries,
                saying: false,
                decision: Some((&decision).into()),
            };
            let mut projected = Vec::with_capacity(peers.len());
            for (index, reply) in replies.iter().enumerate() {
                assert_eq!(reply.kind.is_some(), matches!(capabilities[index], CapabilityCase::Codec));
                assert_eq!(reply.value["type"], "StateUpdate");
                let reference = if index < usize::from(player_count) {
                    crate::build_state_update_message(
                        &source,
                        &table.key,
                        PlayerId(index as u8),
                        session.rewind_options(),
                        &session.state.eliminated_players,
                    )
                } else {
                    crate::build_spectator_state_update_message(
                        &table.key,
                        &session.state,
                        &result.events,
                        &result.log_entries,
                        session.state_revision,
                    )
                    .unwrap()
                };
                assert_eq!(
                    reply.value,
                    serde_json::to_value(&reference).unwrap(),
                    "complete ordinary Envelope recipient={index} action={actions}"
                );
                state_bytes += reply.payload_bytes;
                projected.push(crate::socket_mailbox::Envelope {
                    message: reference,
                    command_id: None,
                    quota_refusal: None,
                    state_encoding: crate::socket_mailbox::StateEncoding::Automatic,
                });
            }
            if session.state.turn_number != last_turn
                || session.state.eliminated_players != eliminated
            {
                last_turn = session.state.turn_number;
                eliminated = session.state.eliminated_players.clone();
                println!(
                    "P5 G1 progress seats={player_count} turn={last_turn} actions={actions} elapsed={:.3}s libraries={:?} eliminated={eliminated:?} state_update_payload_bytes={state_bytes}",
                    started.elapsed().as_secs_f64(),
                    session.state.players.iter().map(|p| p.library.len()).collect::<Vec<_>>(),
                );
            }
            if let WaitingFor::GameOver { winner } = session.state.waiting_for {
                // CR 104.3c + CR 704.5b: Empty-library draws eliminate players.
                // CR 104.2a: The sole remaining player wins immediately.
                let winner = winner.expect("natural decking must leave a winner");
                assert!(winner.0 < player_count);
                assert!(!session.state.eliminated_players.contains(&winner));
                assert_eq!(session.state.eliminated_players.len(), usize::from(player_count - 1));
                assert_eq!(keeps, usize::from(player_count));
                assert!(cleanups > 0);
                assert!(last_turn > 1);
                assert!(session.state.players.iter().zip(&libraries).any(|(p, initial)| p.library.len() < *initial));
                let revision = session.state_revision;
                drop(session);
                for peer in peers.iter_mut().take(usize::from(player_count)) {
                    loop {
                        let reply = peer.next().await;
                        match reply.value["type"].as_str().unwrap() {
                            "TerminalResult" => {
                                let delivery = &reply.value["data"]["delivery"];
                                assert_eq!(delivery["key"], serde_json::to_value(&table.key).unwrap());
                                assert_eq!(delivery["terminalRevision"], revision);
                                assert_eq!(delivery["display"]["winner"], serde_json::to_value(winner).unwrap());
                                break;
                            }
                            "Error" | "ActionFailed" | "ActionRejected" => panic!("{}", reply.value),
                            _ => {}
                        }
                    }
                }
                for peer in &mut peers {
                    peer.fence(false).await;
                }
                assert!(table.app.sessions.lock().await.session(&table.key.game_code).is_none());
                assert!(actions > 52, "two ordinary updates after both recovery windows");
                let mut bytes = [0_u64; 4];
                for (index, peer) in peers.iter_mut().enumerate() {
                    let epoch = usize::from(recovery_slots.contains(&index));
                    retired.push(receipt_epoch(peer, capabilities[index], index, epoch));
                }
                for receipt in &retired {
                    for (sum, value) in bytes.iter_mut().zip(receipt.bytes) {
                        *sum += value;
                    }
                }
                let url = format!("http://{}/metrics", table.url.strip_prefix("ws://").unwrap().strip_suffix("/ws").unwrap());
                let body = reqwest::get(url).await.unwrap().error_for_status().unwrap().text().await.unwrap();
                for (label, expected) in ["full", "delta", "state_update", "game_started"].into_iter().zip(bytes) {
                    let sample = format!("phase_ws_sent_payload_bytes_total{{frame_type=\"{label}\"}} {expected}");
                    assert_eq!(body.lines().filter(|line| *line == sample).count(), 1, "{sample}\n{body}");
                }
                assert_eq!(body.lines().filter(|line| line.starts_with("phase_ws_sent_payload_bytes_total{")).count(), 6);
                for label in ["full", "delta", "state_update", "game_started", "other", "control"] {
                    let prefix = format!("phase_ws_sent_payload_bytes_total{{frame_type=\"{label}\"}} ");
                    assert_eq!(body.lines().filter(|line| line.starts_with(&prefix)).count(), 1);
                }
                println!(
                    "P5 G1/G2/G3 terminal case={capability:?} gzip={gzip} seats={player_count} turn={last_turn} actions={actions} keeps={keeps} cleanups={cleanups} elapsed={:.3}s winner={winner:?} eliminated={eliminated:?} all_epoch_state_payload_bytes={bytes:?}; no concessions, all recipient Envelopes exact; metrics exact",
                    started.elapsed().as_secs_f64(),
                );
                break projected;
            }
            drop(session);
            if actions == 24 {
                let mut counts = Vec::new();
                for index in recovery_slots {
                    if matches!(capabilities[index], CapabilityCase::Codec) {
                        assert!(peers[index].observation.as_ref().unwrap().frames[1] > 0);
                        peers[index].baseline = None;
                        let recovered = peers[index].resync().await;
                        let session = retained.lock().await;
                        let reference = state_update_reference(&session, match audiences[index] {
                            Audience::Seat(player) => Some(player),
                            Audience::Spectator => None,
                        });
                        assert_eq!(recovered.value, reference, "same-revision authorized resync");
                        counts.push((index, peers[index].observation.as_ref().unwrap().frames[1]));
                    }
                }
                for peer in &mut peers { peer.fence(false).await; }
                after_resync = Some(counts);
            }
            if actions == 26 {
                for (index, before) in after_resync.take().unwrap() {
                    assert!(peers[index].observation.as_ref().unwrap().frames[1] > before, "ordinary Delta after resync");
                    println!("P5 G3 resync recipient={index}: Full from None then ordinary Delta");
                }
            }
            if actions == 48 {
                for peer in &mut peers { peer.fence(false).await; }
                for index in recovery_slots {
                    retired.push(receipt_epoch(&mut peers[index], capabilities[index], index, 0));
                    peers[index].socket.close(None).await.unwrap();
                    peers[index] = complete_peer(&table, audiences[index], capabilities[index], gzip).await;
                }
                for peer in &mut peers { peer.fence(true).await; }
                after_reconnect = Some(recovery_slots.map(|index| (index, peers[index].observation.as_ref().unwrap().frames[1])));
            }
            if actions == 52 {
                for (index, before) in after_reconnect.take().unwrap() {
                    if matches!(capabilities[index], CapabilityCase::Codec) {
                        assert!(peers[index].observation.as_ref().unwrap().frames[1] > before, "ordinary Delta after fresh reconnect, no resync");
                    } else {
                        assert!(peers[index].observation.as_ref().unwrap().frames[2] >= 2);
                    }
                    println!("P5 G3 reconnect recipient={index}: fresh bootstrap then ordinary updates");
                }
            }
        }
    })
    .await;
    if outcome.is_err() {
        let session = retained.lock().await;
        eprintln!(
            "P5 G1 timeout seats={player_count} elapsed={:?} turn={} prompt={:?} libraries={:?}",
            started.elapsed(),
            session.state.turn_number,
            session.state.waiting_for,
            session
                .state
                .players
                .iter()
                .map(|p| p.library.len())
                .collect::<Vec<_>>()
        );
    }
    table.server.abort();
    outcome.expect("natural terminal premise must finish within the unchanged caps")
}

#[test]
#[ignore = "optimized native full-game acceptance; run explicitly with --profile server-release"]
fn codec_complete_game_absent() {
    if cfg!(debug_assertions) {
        panic!("use --profile server-release");
    }
    run_async_test(|| async {
        for player_count in [2, 4] {
            for gzip in [false, true] {
                run_complete_socket_game(player_count, CapabilityCase::Absent, gzip).await;
            }
        }
    });
}

#[test]
#[ignore = "optimized native full-game acceptance; run explicitly with --profile server-release"]
fn codec_complete_game_unknown() {
    if cfg!(debug_assertions) {
        panic!("use --profile server-release");
    }
    run_async_test(|| async {
        for player_count in [2, 4] {
            for gzip in [false, true] {
                run_complete_socket_game(player_count, CapabilityCase::UnknownOnly, gzip).await;
            }
        }
    });
}

#[test]
#[ignore = "optimized native full-game acceptance; run explicitly with --profile server-release"]
fn codec_complete_game_negotiated() {
    if cfg!(debug_assertions) {
        panic!("use --profile server-release");
    }
    run_async_test(|| async {
        for player_count in [2, 4] {
            for gzip in [false, true] {
                run_complete_socket_game(player_count, CapabilityCase::Codec, gzip).await;
            }
        }
    });
}

#[test]
#[ignore = "optimized native full-game acceptance; run explicitly with --profile server-release"]
fn codec_complete_game_mixed() {
    if cfg!(debug_assertions) {
        panic!("use --profile server-release");
    }
    run_async_test(|| async {
        for player_count in [2, 4] {
            for gzip in [false, true] {
                run_complete_socket_game(player_count, CapabilityCase::Mixed, gzip).await;
            }
        }
    });
}

/// Resource setup reuses the proven live game, not the nonterminal budget round.
pub(super) async fn completed_terminal_envelopes() -> Vec<crate::socket_mailbox::Envelope> {
    run_complete_socket_game(4, CapabilityCase::Mixed, false).await
}

mod oversized_publication {
    use super::*;
    use engine::ai_support::legal_actions;
    use engine::analysis::decision_template::IterationCount;
    use engine::analysis::loop_check::ShortcutResponse;
    use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::ability::{AbilityKind, TargetRef};
    use engine::types::events::GameEvent;
    use engine::types::game_state::{CastPaymentMode, GameState, LoopDetectionMode, WaitingFor};
    use engine::types::identifiers::ObjectId;
    use engine::types::log::{GameLogEntry, LogImportance, LogSegment};
    use engine::types::mana::{ManaCost, ManaCostShard};
    use engine::types::phase::Phase;
    use engine::types::zones::Zone;
    use server_core::game_state_snapshot_wire_guard::{
        MAX_SNAPSHOT_EVENTS, MAX_SNAPSHOT_SPELL_COSTS,
    };

    const SMAUG: &str = "Smaug the Impenetrable";
    const TAKE: u32 = 120;

    fn act(runner: &mut GameRunner, action: GameAction) {
        let shown = format!("{action:?}");
        runner
            .act(action)
            .unwrap_or_else(|error| panic!("{shown}: {error:?}"));
    }

    /// Resolves pending choices, preferring actions that name the combo pieces.
    fn settle(runner: &mut GameRunner, score: &dyn Fn(&GameAction) -> i32) {
        for _ in 0..400 {
            match &runner.state().waiting_for {
                WaitingFor::LoopShortcut { .. } | WaitingFor::GameOver { .. } => return,
                WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
                WaitingFor::Priority { .. } => act(runner, GameAction::PassPriority),
                _ => {
                    let best = legal_actions(runner.state())
                        .into_iter()
                        .filter(|action| {
                            !matches!(
                                action,
                                GameAction::PassPriority
                                    | GameAction::CancelCast
                                    | GameAction::DeclineShortcut
                                    | GameAction::DeclareShortcut { .. }
                                    | GameAction::UntapLandForMana { .. }
                                    | GameAction::UnspendPoolMana { .. }
                                    | GameAction::BackToManaPayment
                                    | GameAction::Concede { .. }
                            )
                        })
                        .enumerate()
                        .max_by_key(|(at, action)| (score(action), std::cmp::Reverse(*at)))
                        .map(|(_, action)| action)
                        .unwrap_or(GameAction::PassPriority);
                    act(runner, best);
                }
            }
        }
        panic!("the Smaug board did not settle");
    }

    fn card_db() -> engine::database::card_db::CardDatabase {
        engine::database::card_db::CardDatabase::from_integration_fixture().unwrap()
    }

    /// Smaug + Mayhem Devil with Treasure mana: each Treasure sacrificed for
    /// mana deals Smaug 1 damage, which creates a Treasure, until the engine
    /// offers a loop shortcut.
    fn smaug_offer() -> GameState {
        let db = card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let smaug = scenario.add_real_card(P0, SMAUG, Zone::Battlefield, &db);
        let devil = scenario.add_real_card(P0, "Mayhem Devil", Zone::Battlefield, &db);
        let breaker =
            scenario.add_real_card(P0, "Professional Face-Breaker", Zone::Battlefield, &db);
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, &db);
        let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, &db);
        for _ in 0..60 {
            scenario.add_real_card(P0, "Swamp", Zone::Library, &db);
            scenario.add_real_card(P1, "Swamp", Zone::Library, &db);
        }
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
        let score = move |action: &GameAction| {
            let related = action.related_object_ids();
            2 * i32::from(related.contains(&smaug))
                + i32::from(related.contains(&devil))
                + i32::from(related.contains(&breaker))
        };
        let card_id = runner.state().objects[&shock].card_id;
        act(
            &mut runner,
            GameAction::CastSpell {
                object_id: shock,
                card_id,
                targets: vec![smaug],
                payment_mode: CastPaymentMode::Auto,
            },
        );
        settle(&mut runner, &score);
        for _ in 0..8 {
            let state = runner.state();
            let treasure = state
                .battlefield
                .iter()
                .copied()
                .find(|id| state.objects[id].name == "Treasure" && !state.objects[id].tapped)
                .expect("an untapped Treasure");
            let ability_index = mana_ability(state, treasure);
            act(
                &mut runner,
                GameAction::ActivateAbility {
                    source_id: treasure,
                    ability_index,
                    payment_mode: CastPaymentMode::Auto,
                },
            );
            settle(&mut runner, &score);
            if matches!(runner.state().waiting_for, WaitingFor::LoopShortcut { .. }) {
                return runner.state().clone();
            }
        }
        panic!("no loop shortcut offer: {:?}", runner.state().waiting_for);
    }

    /// Sprout Swarm cast with buyback under Witherbloom, Chatterfang and Doubling Season, each
    /// cast convoked by one untapped creature, until the engine offers a loop shortcut. Every
    /// iteration creates tokens, so a take grows the state.
    fn sprout_offer() -> GameState {
        let db = card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        for name in [
            "Witherbloom, the Balancer",
            "Chatterfang, Squirrel General",
            "Doubling Season",
        ] {
            scenario.add_real_card(P0, name, Zone::Battlefield, &db);
        }
        let elf = scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, &db);
        for _ in 0..2 {
            scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, &db);
        }
        for _ in 0..60 {
            scenario.add_real_card(P0, "Forest", Zone::Library, &db);
            scenario.add_real_card(P1, "Forest", Zone::Library, &db);
        }
        let sprout = scenario.add_real_card(P0, "Sprout Swarm", Zone::Hand, &db);
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
        let mut convoker = elf;
        for _ in 0..40 {
            runner
                .cast(sprout)
                .accept_optional()
                .convoke_with(&[convoker])
                .commit()
                .resolve();
            match &runner.state().waiting_for {
                WaitingFor::LoopShortcut { .. } => return runner.state().clone(),
                WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                    let state = runner.state();
                    convoker = state
                        .battlefield
                        .iter()
                        .copied()
                        .find(|id| state.objects[id].is_token && !state.objects[id].tapped)
                        .expect("an untapped token to convoke with");
                }
                other => panic!("unexpected prompt before the shortcut offer: {other:?}"),
            }
        }
        panic!("no loop shortcut offer: {:?}", runner.state().waiting_for);
    }

    fn mana_ability(state: &GameState, id: ObjectId) -> usize {
        state.objects[&id]
            .abilities
            .iter()
            .position(|ability| {
                ability.kind == AbilityKind::Activated
                    && engine::game::mana_abilities::is_mana_ability(ability)
            })
            .expect("a Treasure mana ability")
    }

    fn smaug_damage_in(state: &GameState) -> u64 {
        state
            .objects
            .values()
            .find(|object| object.name == SMAUG)
            .map(|object| u64::from(object.damage_marked(Reader::Outside)))
            .unwrap()
    }

    fn objects_named<'a>(update: &'a serde_json::Value, name: &str) -> Vec<&'a serde_json::Value> {
        let objects = &update["data"]["state"]["objects"];
        let mut all = objects
            .as_object()
            .map(|map| map.values().collect::<Vec<_>>())
            .or_else(|| objects.as_array().map(|list| list.iter().collect()))
            .unwrap();
        all.retain(|object| object["name"] == name);
        all
    }

    fn smaug_damage(update: &serde_json::Value) -> u64 {
        objects_named(update, SMAUG)[0]["damage_marked"]
            .as_u64()
            .unwrap()
    }

    static SERVER_LOG: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());

    struct ServerLog;

    impl std::io::Write for ServerLog {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            SERVER_LOG.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Sends this process's tracing output to [`SERVER_LOG`]; the server's worker threads
    /// only see a global subscriber.
    fn capture_server_log() {
        static INSTALL: std::sync::Once = std::sync::Once::new();
        INSTALL.call_once(|| {
            tracing_subscriber::fmt()
                .with_writer(|| ServerLog)
                .with_ansi(false)
                .init();
        });
    }

    fn trim_warned(game_code: &str) -> bool {
        String::from_utf8_lossy(&SERVER_LOG.lock().unwrap())
            .lines()
            .any(|line| {
                line.contains("events/log trimmed to broadcast bounds") && line.contains(game_code)
            })
    }

    /// Ravenous Trap resolved: P1's whole graveyard is in exile and the update carries only the
    /// newest MAX_SNAPSHOT_EVENTS events.
    fn assert_trap_resolved(update: &serde_json::Value) {
        assert_eq!(update["type"], "StateUpdate", "{update}");
        assert_eq!(
            update["data"]["events"].as_array().unwrap().len(),
            MAX_SNAPSHOT_EVENTS
        );
        let exiled = objects_named(update, "Grizzly Bears");
        assert_eq!(exiled.len(), GRAVEYARD);
        assert!(exiled.iter().all(|card| card["zone"] == "Exile"));
    }

    /// Enough cards in P1's graveyard that exiling it, and P1's concession from a multiplayer
    /// game (CR 104.3a + CR 800.4a), each emit more than MAX_SNAPSHOT_EVENTS events.
    const GRAVEYARD: usize = 2_000;

    /// P0 has cast Ravenous Trap ("Exile target player's graveyard.") at P1's graveyard of
    /// [`GRAVEYARD`] Grizzly Bears, and P1 holds priority: P1's pass resolves it (CR 117.4).
    fn trap_on_the_stack() -> GameState {
        trap_held_by(GameScenario::new(), P1)
    }

    /// Ravenous Trap cast by P0 at P1's graveyard; every seat before `holder` has passed, so
    /// `holder`'s pass resolves it (CR 117.4).
    fn trap_held_by(mut scenario: GameScenario, holder: PlayerId) -> GameState {
        let db = card_db();
        scenario.at_phase(Phase::PreCombatMain);
        let trap = scenario.add_real_card(P0, "Ravenous Trap", Zone::Hand, &db);
        for _ in 0..4 {
            scenario.add_real_card(P0, "Swamp", Zone::Battlefield, &db);
        }
        for _ in 0..GRAVEYARD {
            scenario.add_real_card(P1, "Grizzly Bears", Zone::Graveyard, &db);
        }
        let mut runner = scenario.build();
        let card_id = runner.state().objects[&trap].card_id;
        act(
            &mut runner,
            GameAction::CastSpell {
                object_id: trap,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            },
        );
        act(
            &mut runner,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            },
        );
        while runner.state().waiting_for != (WaitingFor::Priority { player: holder }) {
            act(&mut runner, GameAction::PassPriority);
            assert_eq!(runner.state().stack.len(), 1);
        }
        runner.state().clone()
    }

    pub(super) async fn install(table: &NativeTable, state: GameState, ai: &[PlayerId]) {
        let ai = ai.to_vec();
        let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
            .await
            .unwrap();
        let (lease, ()) = table
            .app
            .context
            .game_executor
            .with_session(session, move |session| {
                session.state = state;
                enable_ai(session, ai);
                session.advance_state_revision();
            })
            .await;
        drop(lease);
    }

    async fn completion(socket: &mut ClientSocket, command_id: u64) -> serde_json::Value {
        loop {
            let frame = receive_command_frame(socket).await;
            if owns_command_completion(&frame, command_id) {
                return frame;
            }
        }
    }

    async fn next_decision(socket: &mut ClientSocket) -> serde_json::Value {
        loop {
            let frame = receive_command_frame(socket).await;
            if frame["type"] == "StateUpdate"
                && frame["data"]["legal_actions"]
                    .as_array()
                    .is_some_and(|actions| !actions.is_empty())
            {
                return frame;
            }
        }
    }

    /// Repetition elision keeps the take under MAX_SNAPSHOT_EVENTS, first and last marker included.
    fn assert_whole_take(update: &serde_json::Value, before: u64) {
        assert_eq!(update["type"], "StateUpdate", "{update}");
        assert!(LegReport::events(update).len() < MAX_SNAPSHOT_EVENTS);
        assert_eq!(LegReport::markers(update), [(P0, 1), (P0, TAKE)]);
        assert_eq!(smaug_damage(update), before + u64::from(TAKE));
    }

    async fn declare(declarer: &mut ClientSocket) {
        send_command_frame(
            declarer,
            &GameAction::DeclareShortcut {
                count: IterationCount::Fixed(TAKE),
                template: None,
            },
            1,
        )
        .await;
        assert_eq!(completion(declarer, 1).await["type"], "StateUpdate");
    }

    const ACCEPT: GameAction = GameAction::RespondToShortcut {
        response: ShortcutResponse::Accept,
    };

    #[test]
    fn human_accept_reaches_both_humans_whole() {
        run_async_test(|| async {
            let offer = smaug_offer();
            let before = smaug_damage_in(&offer);
            let table = NativeTable::duel().await;
            install(&table, offer, &[]).await;
            let outcome = tokio::time::timeout(Duration::from_secs(120), async {
                let mut declarer = table.connect(P0).await;
                let mut accepter = table.connect(P1).await;
                declare(&mut declarer).await;
                send_command_frame(&mut accepter, &ACCEPT, 7).await;
                // Poll both peers while the take runs so neither misses native heartbeats.
                let (accepted, decision) =
                    tokio::join!(completion(&mut accepter, 7), next_decision(&mut declarer));
                assert_whole_take(&accepted, before);
                assert_eq!(smaug_damage(&decision), before + u64::from(TAKE));
            })
            .await;
            table.server.abort();
            outcome.expect("the oversized human take was not published");
        });
    }

    #[test]
    fn ai_accept_reaches_the_declarer_whole() {
        run_async_test(|| async {
            let offer = smaug_offer();
            let before = smaug_damage_in(&offer);
            let table = NativeTable::duel().await;
            install(&table, offer, &[P1]).await;
            let outcome = tokio::time::timeout(Duration::from_secs(120), async {
                let mut declarer = table.connect(P0).await;
                declare(&mut declarer).await;
                assert_whole_take(&next_decision(&mut declarer).await, before);
            })
            .await;
            table.server.abort();
            outcome.expect("the oversized AI take was not published");
        });
    }

    #[test]
    fn human_accept_with_an_ai_followup_is_published_whole() {
        run_async_test(|| async {
            let offer = smaug_offer();
            let before = smaug_damage_in(&offer);
            let table = NativeTable::duel().await;
            install(&table, offer, &[]).await;
            let outcome = tokio::time::timeout(Duration::from_secs(120), async {
                let mut declarer = table.connect(P0).await;
                let mut accepter = table.connect(P1).await;
                declare(&mut declarer).await;
                let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                    .await
                    .unwrap();
                let (lease, ()) = table
                    .app
                    .context
                    .game_executor
                    .with_session(session, |session| enable_ai(session, [P0]))
                    .await;
                drop(lease);
                send_command_frame(&mut accepter, &ACCEPT, 7).await;
                let (accepted, seen) = tokio::join!(
                    completion(&mut accepter, 7),
                    until_type(&mut declarer, "StateUpdate")
                );
                assert_whole_take(&seen, before);
                assert_whole_take(&accepted, before);
                assert_eq!(accepted["data"]["legal_actions"], serde_json::json!([]));
                let revision = accepted["data"]["state_revision"].as_u64().unwrap();
                loop {
                    let frame = receive_command_frame(&mut accepter).await;
                    if frame["type"] == "StateUpdate" {
                        assert!(frame["data"]["state_revision"].as_u64().unwrap() > revision);
                        break;
                    }
                }
            })
            .await;
            table.server.abort();
            outcome.expect("the oversized take with an AI follow-up was not published");
        });
    }

    #[test]
    fn oversized_exile_reaches_both_humans_trimmed() {
        run_async_test(|| async {
            capture_server_log();
            let state = trap_on_the_stack();
            let table = NativeTable::duel().await;
            let outcome = tokio::time::timeout(Duration::from_secs(120), async {
                let mut caster = table.connect(P0).await;
                let mut passer = table.connect(P1).await;
                install(&table, state, &[]).await;
                send_command_frame(&mut passer, &GameAction::PassPriority, 7).await;
                // The observer must also read during the held game call, not
                // only after the command socket receives its completion.
                let (resolved, seen) = tokio::join!(
                    completion(&mut passer, 7),
                    until_type(&mut caster, "StateUpdate")
                );
                assert_trap_resolved(&resolved);
                assert_eq!(
                    seen["data"]["state_revision"],
                    resolved["data"]["state_revision"]
                );
                assert_trap_resolved(&seen);
            })
            .await;
            table.server.abort();
            outcome.expect("the oversized exile was not published");
            assert!(trim_warned(&table.key.game_code));
        });
    }

    #[test]
    fn oversized_exile_with_an_ai_followup_is_published_trimmed() {
        run_async_test(|| async {
            capture_server_log();
            let state = trap_on_the_stack();
            let table = NativeTable::duel().await;
            let outcome = tokio::time::timeout(Duration::from_secs(120), async {
                let mut passer = table.connect(P1).await;
                install(&table, state, &[P0]).await;
                send_command_frame(&mut passer, &GameAction::PassPriority, 7).await;
                let resolved = completion(&mut passer, 7).await;
                assert_trap_resolved(&resolved);
                assert_eq!(resolved["data"]["legal_actions"], serde_json::json!([]));
                let revision = resolved["data"]["state_revision"].as_u64().unwrap();
                loop {
                    let frame = receive_command_frame(&mut passer).await;
                    if frame["type"] == "StateUpdate" {
                        assert!(frame["data"]["state_revision"].as_u64().unwrap() > revision);
                        break;
                    }
                }
            })
            .await;
            table.server.abort();
            outcome.expect("the oversized exile with an AI follow-up was not published");
            assert!(trim_warned(&table.key.game_code));
        });
    }

    /// CR 800.1 + CR 800.4a: P1's concession in a game that began with three players
    /// takes P1's whole graveyard out of the game, and P0 and P2 play on. (A concession
    /// that ends a two-player game moves nothing, so it would emit no oversized update.)
    #[test]
    fn oversized_concession_reaches_the_opponent_trimmed() {
        run_async_test(|| async {
            capture_server_log();
            let state = trap_held_by(GameScenario::new_n_player(3, 42), P1);
            let table = NativeTable::seated(
                GameExecutor::new(NonZeroUsize::MIN),
                3,
                FormatConfig::free_for_all(),
            )
            .await;
            let outcome = tokio::time::timeout(Duration::from_secs(120), async {
                let mut opponent = table.connect(P0).await;
                let mut conceder = table.connect(P1).await;
                install(&table, state, &[]).await;
                send_test_message(&mut conceder, &ClientMessage::Concede, false).await;
                let update = loop {
                    let frame = receive_command_frame(&mut opponent).await;
                    match frame["type"].as_str() {
                        Some("StateUpdate")
                            if frame["data"]["eliminated_players"] == serde_json::json!([P1]) =>
                        {
                            break frame;
                        }
                        Some("Conceded" | "TerminalResult" | "ActionFailed" | "Error") => {
                            panic!("no concession update before {frame}")
                        }
                        _ => {}
                    }
                };
                assert_eq!(
                    update["data"]["events"].as_array().unwrap().len(),
                    MAX_SNAPSHOT_EVENTS
                );
            })
            .await;
            table.server.abort();
            outcome.expect("the oversized concession was not published");
            assert!(trim_warned(&table.key.game_code));
        });
    }

    #[test]
    fn oversized_ai_pass_on_reconnect_reaches_the_observer_trimmed() {
        run_async_test(|| async {
            capture_server_log();
            const AI: PlayerId = PlayerId(2);
            let state = trap_held_by(GameScenario::new_n_player(3, 42), AI);
            let table = NativeTable::seated(
                GameExecutor::new(NonZeroUsize::MIN),
                3,
                FormatConfig::free_for_all(),
            )
            .await;
            let outcome = tokio::time::timeout(Duration::from_secs(120), async {
                let mut observer = table.connect(P0).await;
                install(&table, state, &[AI]).await;
                // Poll the observer while P1's reconnect runs the AI pass.
                // The formatted handshake and observer both service native heartbeats.
                let (_returning, update) = tokio::join!(
                    table.connect_with_format(
                        P1,
                        Some(server_core::protocol::WireFormat::GzipEnvelopeV1),
                    ),
                    until_type(&mut observer, "StateUpdate")
                );
                assert_trap_resolved(&update);
            })
            .await;
            table.server.abort();
            outcome.expect("the oversized reconnect AI update was not published");
            assert!(trim_warned(&table.key.game_code));
        });
    }

    #[test]
    fn post_ai_gate_ignores_the_decision_the_followup_replaces() {
        run_async_test(|| async {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let bolts: Vec<_> = (0..=MAX_SNAPSHOT_SPELL_COSTS)
                .map(|_| scenario.add_bolt_to_hand(P0))
                .collect();
            let mut runner = scenario.build();
            let state = runner.state_mut();
            for bolt in bolts {
                state.objects.get_mut(&bolt).unwrap().mana_cost = ManaCost::Cost {
                    shards: vec![ManaCostShard::Red],
                    generic: 0,
                };
            }
            state.active_player = P1;
            state.priority_player = P1;
            state.waiting_for = WaitingFor::Priority { player: P1 };
            let state = runner.state().clone();
            let table = NativeTable::duel().await;
            install(&table, state, &[P0]).await;
            let outcome = tokio::time::timeout(Duration::from_secs(60), async {
                let mut human = table.connect(P1).await;
                send_command_frame(&mut human, &GameAction::PassPriority, 3).await;
                let passed = completion(&mut human, 3).await;
                assert_eq!(passed["type"], "StateUpdate", "{passed}");
                let revision = passed["data"]["state_revision"].as_u64().unwrap();
                loop {
                    let frame = receive_command_frame(&mut human).await;
                    if frame["type"] == "StateUpdate" {
                        assert!(frame["data"]["state_revision"].as_u64().unwrap() > revision);
                        break;
                    }
                }
            })
            .await;
            table.server.abort();
            outcome.expect("the human pass was not published");
        });
    }

    #[test]
    fn a_blocked_game_call_refuses_overflow_without_closing_the_socket() {
        run_async_test(|| async {
            use futures_util::SinkExt;
            use tokio_tungstenite::tungstenite::Message;

            let (entered_tx, entered) = tokio::sync::oneshot::channel();
            let entered_tx = parking_lot::Mutex::new(Some(entered_tx));
            let (release, released) = std::sync::mpsc::channel::<()>();
            let released = parking_lot::Mutex::new(released);
            let executor = GameExecutor::new(NonZeroUsize::MIN).with_ai_step_hook(move |_| {
                if let Some(entered) = entered_tx.lock().take() {
                    let _ = entered.send(());
                    released
                        .lock()
                        .recv_timeout(Duration::from_secs(60))
                        .expect("the test opens the gate");
                }
            });
            let table = NativeTable::with_executor(executor).await;
            let outcome = tokio::time::timeout(Duration::from_secs(60), async {
                // Connect first: a reconnect may itself run pending AI decisions.
                let mut host = table.connect(PlayerId(0)).await;
                let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                    .await
                    .unwrap();
                let (lease, ()) = table
                    .app
                    .context
                    .game_executor
                    .with_session(session, |session| {
                        enable_ai(session, [PlayerId(1), PlayerId(2), PlayerId(3)])
                    })
                    .await;
                drop(lease);
                let keep = GameAction::MulliganDecision {
                    choice: MulliganChoice::Keep,
                };
                send_command_frame(&mut host, &keep, 5).await;
                entered.await.unwrap();
                let emote = serde_json::to_string(&ClientMessage::Emote {
                    emote: "Hello".to_string(),
                })
                .unwrap();
                for _ in 0..70 {
                    host.send(Message::Text(emote.clone().into()))
                        .await
                        .unwrap();
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                send_command_frame(&mut host, &GameAction::PassPriority, 6).await;
                let refused = completion(&mut host, 6).await;
                assert_eq!(refused["type"], "ActionFailed", "{refused}");
                assert_eq!(
                    refused["data"]["message"],
                    crate::socket_mailbox::RefusalReason::GameBusy.message()
                );
                send_test_message(&mut host, &ClientMessage::Ping { timestamp: 9 }, false).await;
                while receive_command_frame(&mut host).await["type"] != "Pong" {}
                release.send(()).unwrap();
                assert_eq!(completion(&mut host, 5).await["type"], "StateUpdate");
            })
            .await;
            table.server.abort();
            outcome.expect("a blocked game call closed or stalled its socket");
        });
    }

    /// What one full-length take did to its sockets and what it published.
    #[derive(Debug, Default)]
    struct LegReport {
        count: u32,
        declare_hold: Option<Duration>,
        /// Each accept's hold, in order; the last runs the take.
        accept_holds: Vec<(PlayerId, Duration)>,
        /// Each Ping: its seat, when it was sent after the declaration, and its Pong's delay.
        pings: Vec<(PlayerId, Duration, Option<Duration>)>,
        /// Each Close, read error or end of stream, with its seat and time.
        broken: Vec<String>,
        /// The answer to the correlated action sent after the burst, and when it arrived.
        refusal: Option<(Duration, serde_json::Value)>,
        /// When the held command was sent and when its answer arrived.
        held: Option<(Duration, Option<Duration>)>,
        export: Option<Duration>,
        /// The completion of the command the game held.
        completion: Option<serde_json::Value>,
        /// The declarer's first StateUpdate with legal actions after the hold began.
        decision: Option<(Duration, serde_json::Value)>,
    }

    impl LegReport {
        fn events(update: &serde_json::Value) -> Vec<GameEvent> {
            serde_json::from_value(update["data"]["events"].clone()).unwrap()
        }

        fn markers(update: &serde_json::Value) -> Vec<(PlayerId, u32)> {
            Self::events(update)
                .into_iter()
                .filter_map(|event| match event {
                    GameEvent::ShortcutRepetition {
                        controller,
                        repetition,
                        ..
                    } => Some((controller, repetition)),
                    _ => None,
                })
                .collect()
        }

        /// The entries the game log's default view lists, as text.
        fn timeline(update: &serde_json::Value) -> Vec<String> {
            let entries: Vec<GameLogEntry> =
                serde_json::from_value(update["data"]["log_entries"].clone()).unwrap_or_default();
            entries
                .iter()
                .filter(|entry| {
                    matches!(
                        entry.presentation.importance,
                        LogImportance::Essential | LogImportance::Context
                    )
                })
                .map(|entry| {
                    entry
                        .segments
                        .iter()
                        .map(|segment| match segment {
                            LogSegment::Text(text) => text.clone(),
                            LogSegment::CardName { name, .. }
                            | LogSegment::PlayerName { name, .. } => name.clone(),
                            LogSegment::Number(number) => number.to_string(),
                            other => format!("{other:?}"),
                        })
                        .collect()
                })
                .collect()
        }

        fn unanswered_pings(&self) -> usize {
            self.pings
                .iter()
                .filter(|(_, _, pong)| !pong.is_some_and(|delay| delay <= PONG_BUDGET))
                .count()
        }

        /// Whether each Ping sent during the hold, until `PONG_RACE` before its answer, had its
        /// Pong before that answer.
        fn pongs_during_hold(&self) -> Vec<bool> {
            let Some((sent, Some(answered))) = self.held else {
                return Vec::new();
            };
            self.pings
                .iter()
                .filter(|(_, at, _)| *at >= sent && *at + PONG_RACE < answered)
                .map(|(_, at, pong)| pong.is_some_and(|delay| *at + delay < answered))
                .collect()
        }

        fn line(&self) -> String {
            let pings: Vec<String> = self
                .pings
                .iter()
                .map(|(seat, sent, pong)| format!("P{}@{:.1?}:{pong:.1?}", seat.0, sent))
                .collect();
            let decision = self.decision.as_ref().map(|(at, update)| {
                format!(
                    "at {at:.1?}: markers {:?}, {} events, {} log entries, timeline {:?}",
                    Self::markers(update),
                    update["data"]["events"].as_array().map_or(0, Vec::len),
                    update["data"]["log_entries"].as_array().map_or(0, Vec::len),
                    Self::timeline(update),
                )
            });
            format!(
                "LegReport count={} declare_hold={:.1?} accept_holds={:.1?} pings=[{}] \
                 unanswered={} broken={:?} refusal={} held={:.1?} export={:.1?} decision={}",
                self.count,
                self.declare_hold,
                self.accept_holds,
                pings.join(" "),
                self.unanswered_pings(),
                self.broken,
                self.refusal
                    .as_ref()
                    .map_or("none".to_string(), |(at, frame)| format!(
                        "{} at {at:.1?}",
                        frame["data"]["message"]
                    )),
                self.held,
                self.export,
                decision.unwrap_or_else(|| "none".to_string()),
            )
        }
    }

    /// The client's silence budget: a socket whose Ping goes unanswered this long is dropped.
    const PONG_BUDGET: Duration = Duration::from_secs(45);
    /// A Ping sent this close to the held answer may see its Pong cross that answer on the wire.
    const PONG_RACE: Duration = Duration::from_secs(1);
    const FULL_LENGTH_BUDGET: Duration = Duration::from_secs(30 * 60);
    const BURST: usize = 70;
    const HELD_ACCEPT: u64 = 7;
    const AFTER_BURST: u64 = 8;

    /// A socket frame, or why the socket stopped.
    async fn next_frame(socket: &mut ClientSocket) -> Result<serde_json::Value, String> {
        use futures_util::StreamExt;
        use tokio_tungstenite::tungstenite::Message;
        loop {
            match socket.next().await {
                Some(Ok(Message::Text(text))) => return Ok(serde_json::from_str(&text).unwrap()),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Close(frame))) => return Err(format!("close {frame:?}")),
                Some(Ok(frame)) => return Err(format!("unexpected frame {frame:?}")),
                Some(Err(error)) => return Err(format!("read error {error}")),
                None => return Err("end of stream".to_string()),
            }
        }
    }

    /// The seat a StateUpdate asks to answer the shortcut, and whether others answer after it.
    fn responder(update: &serde_json::Value) -> Option<(PlayerId, bool)> {
        let waiting = &update["data"]["state"]["waiting_for"];
        (waiting["type"] == "RespondToShortcut").then(|| {
            let seat = waiting["data"]["player"].as_u64().unwrap();
            let others = waiting["data"]["remaining_players"]
                .as_array()
                .is_some_and(|rest| !rest.is_empty());
            (PlayerId(u8::try_from(seat).unwrap()), others)
        })
    }

    /// The sockets of one full-length leg and what they have seen.
    struct Leg {
        seats: Vec<(PlayerId, ClientSocket)>,
        report: LegReport,
        started: tokio::time::Instant,
        deadline: tokio::time::Instant,
        /// When the held command was sent; the export, burst and decision belong to it.
        hold: Option<tokio::time::Instant>,
        /// Each correlated answer, by command id, with when it arrived.
        answers: std::collections::HashMap<u64, (Duration, serde_json::Value)>,
        /// Each unanswered Ping's index in the report, by timestamp.
        pending: std::collections::HashMap<u64, usize>,
        timestamp: u64,
    }

    impl Leg {
        fn socket(&mut self, seat: PlayerId) -> &mut ClientSocket {
            &mut self
                .seats
                .iter_mut()
                .find(|(connected, _)| *connected == seat)
                .expect("a connected seat")
                .1
        }

        /// Sends `action` as `command` from `seat`; when it was sent.
        async fn send(&mut self, seat: PlayerId, action: &GameAction, command: u64) -> Duration {
            send_command_frame(self.socket(seat), action, command).await;
            self.started.elapsed()
        }

        /// The answer to `command` and how long after `sent` it arrived.
        fn answer(&self, command: u64, sent: Duration) -> Option<(Duration, serde_json::Value)> {
            self.answers
                .get(&command)
                .map(|(at, frame)| (*at - sent, frame.clone()))
        }

        /// Whether the held command, the burst, the export and the declarer's decision are all
        /// answered, and no Ping is still within its budget.
        fn settled(&self, held: u64) -> bool {
            let now = self.started.elapsed();
            self.answers.contains_key(&held)
                && self.answers.contains_key(&AFTER_BURST)
                && self.report.export.is_some()
                && self.report.decision.is_some()
                && self
                    .pending
                    .values()
                    .all(|index| now > self.report.pings[*index].1 + PONG_BUDGET)
        }

        /// Reads every socket, and pings each every 5 s, until `done` holds, a socket breaks or
        /// the budget runs out; `burst` names the holder and its held command, and the holder
        /// sends the burst and then the correlated action.
        async fn pump(&mut self, burst: Option<(PlayerId, u64)>, done: impl Fn(&Self) -> bool) {
            use futures_util::SinkExt;
            use tokio_tungstenite::tungstenite::Message;

            let emote = serde_json::to_string(&ClientMessage::Emote {
                emote: "Hello".to_string(),
            })
            .unwrap();
            let mut pings = tokio::time::interval(Duration::from_secs(5));
            // Only frames within the rate quota are retained toward the command budget, and the
            // held command spends one; pacing two under the quota keeps every window inside it.
            let mut tick = tokio::time::interval(
                Duration::from_secs(crate::RATE_LIMIT_WINDOW_SECS)
                    / (crate::RATE_LIMIT_MESSAGES - 2),
            );
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut sent = 0;
            while !done(self) && self.report.broken.is_empty() {
                tokio::select! {
                    () = tokio::time::sleep_until(self.deadline) => break,
                    _ = pings.tick() => {
                        let held = burst.is_some_and(|(_, held)| self.answers.contains_key(&held));
                        if !held {
                            self.ping().await;
                        }
                    }
                    _ = tick.tick(), if burst.is_some() && sent <= BURST => {
                        let (seat, _) = burst.unwrap();
                        let socket = self.socket(seat);
                        if sent < BURST {
                            socket.send(Message::Text(emote.clone().into())).await.unwrap();
                        } else {
                            send_command_frame(socket, &GameAction::PassPriority, AFTER_BURST)
                                .await;
                        }
                        sent += 1;
                    }
                    (seat, frame) = async {
                        let reads = self.seats.iter_mut().map(|(seat, socket)| {
                            Box::pin(async move { (*seat, next_frame(socket).await) })
                        });
                        futures_util::future::select_all(reads).await.0
                    } => self.read(seat, frame),
                }
            }
        }

        async fn ping(&mut self) {
            let at = self.started.elapsed();
            for (seat, socket) in &mut self.seats {
                self.timestamp += 1;
                let ping = ClientMessage::Ping {
                    timestamp: self.timestamp,
                };
                send_test_message(socket, &ping, false).await;
                self.pending.insert(self.timestamp, self.report.pings.len());
                self.report.pings.push((*seat, at, None));
            }
        }

        fn read(&mut self, seat: PlayerId, frame: Result<serde_json::Value, String>) {
            let at = self.started.elapsed();
            let frame = match frame {
                Ok(frame) => frame,
                Err(why) => {
                    self.report
                        .broken
                        .push(format!("P{} at {at:.1?}: {why}", seat.0));
                    return;
                }
            };
            if frame["type"] == "Pong" {
                let stamp = frame["data"]["timestamp"].as_u64().unwrap();
                if let Some(index) = self.pending.remove(&stamp) {
                    let ping = &mut self.report.pings[index];
                    ping.2 = Some(at - ping.1);
                }
                return;
            }
            if let Some(command) = frame.get("command_id").and_then(serde_json::Value::as_u64) {
                self.answers.insert(command, (at, frame.clone()));
            }
            let Some(hold) = self.hold.filter(|_| seat == P0) else {
                return;
            };
            if frame["type"] == "AuthoritativeStateExport" {
                self.report.export = Some(hold.elapsed());
            } else if self.report.decision.is_none()
                && frame["type"] == "StateUpdate"
                && frame["data"]["legal_actions"]
                    .as_array()
                    .is_some_and(|actions| !actions.is_empty())
            {
                self.report.decision = Some((hold.elapsed(), frame));
            }
        }

        /// Sends the held command, then P0's export, and reads until everything is answered.
        async fn run_held(
            &mut self,
            seat: PlayerId,
            action: &GameAction,
            command: u64,
        ) -> Duration {
            let sent = self.send(seat, action, command).await;
            self.hold = Some(tokio::time::Instant::now());
            send_test_message(
                self.socket(P0),
                &ClientMessage::ExportAuthoritativeState,
                false,
            )
            .await;
            self.pump(Some((seat, command)), |leg| leg.settled(command))
                .await;
            self.report.refusal = self.answers.get(&AFTER_BURST).cloned();
            self.report.held = Some((sent, self.answers.get(&command).map(|(at, _)| *at)));
            sent
        }
    }

    /// CR 733.2a + CR 733.2c: P0 declares the take of `offer` at `count` and every human seat
    /// accepts it, while every connected seat reads its socket and pings each 5 s. During the
    /// command that runs the take (the declaration when no human answers it, else the last
    /// accept) P0 asks for an export and the holder sends a burst then a correlated action. The
    /// report records what the sockets saw until each answer arrived or `budget` ran out.
    async fn full_length_take(
        table: &NativeTable,
        offer: GameState,
        ai: &[PlayerId],
        count: u32,
        budget: Duration,
    ) -> LegReport {
        let seats = offer.players.len();
        install(table, offer, ai).await;
        let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
            .await
            .unwrap();
        let (lease, ()) = table
            .app
            .context
            .game_executor
            .with_session(session, |session| {
                session.set_hosting(server_core::session::HostingMode::SingleUser);
            })
            .await;
        drop(lease);

        let mut connected = vec![(P0, table.connect_uncapped(P0).await)];
        for seat in (1..seats).map(|seat| PlayerId(u8::try_from(seat).unwrap())) {
            if !ai.contains(&seat) {
                connected.push((seat, table.connect_uncapped(seat).await));
            }
        }
        let started = tokio::time::Instant::now();
        let mut leg = Leg {
            seats: connected,
            report: LegReport {
                count,
                ..Default::default()
            },
            started,
            deadline: started + budget,
            hold: None,
            answers: Default::default(),
            pending: Default::default(),
            timestamp: 0,
        };
        let declare = GameAction::DeclareShortcut {
            count: IterationCount::Fixed(count),
            template: None,
        };
        let held = if leg.seats.len() == 1 {
            let sent = leg.run_held(P0, &declare, 1).await;
            leg.report.declare_hold = leg.answer(1, sent).map(|(hold, _)| hold);
            1
        } else {
            let sent = leg.send(P0, &declare, 1).await;
            leg.pump(None, |leg| leg.answers.contains_key(&1)).await;
            let Some((hold, mut update)) = leg.answer(1, sent) else {
                return leg.report;
            };
            leg.report.declare_hold = Some(hold);
            let mut command = 100;
            loop {
                let (seat, others) = responder(&update).expect("a seat answers the shortcut");
                if !others {
                    let sent = leg.run_held(seat, &ACCEPT, HELD_ACCEPT).await;
                    if let Some((hold, _)) = leg.answer(HELD_ACCEPT, sent) {
                        leg.report.accept_holds.push((seat, hold));
                    }
                    break HELD_ACCEPT;
                }
                command += 1;
                let sent = leg.send(seat, &ACCEPT, command).await;
                leg.pump(None, |leg| leg.answers.contains_key(&command))
                    .await;
                let Some((hold, answer)) = leg.answer(command, sent) else {
                    return leg.report;
                };
                leg.report.accept_holds.push((seat, hold));
                update = answer;
            }
        };
        leg.report.completion = leg.answers.remove(&held).map(|(_, frame)| frame);
        leg.report
    }

    /// The shared assertions of a full-length leg: no socket dropped, every Ping answered in
    /// time and each Pong during the hold before the held answer, the burst refused rather than
    /// closed, the export answered, and the decision made.
    fn assert_full_length(report: &LegReport) {
        assert!(report.broken.is_empty(), "{}", report.line());
        assert!(!report.pings.is_empty(), "{}", report.line());
        assert_eq!(report.unanswered_pings(), 0, "{}", report.line());
        let pongs = report.pongs_during_hold();
        assert!(
            !pongs.is_empty(),
            "no Ping during the hold: {}",
            report.line()
        );
        assert!(
            pongs.iter().all(|before| *before),
            "a Pong waited for the held answer: {}",
            report.line()
        );
        let (_, held) = report.held.expect("a command is held");
        let held = held.expect("the held command is answered");
        let (refused, refusal) = report.refusal.as_ref().expect("the burst is answered");
        assert!(
            *refused < held,
            "precondition: the hold must outlast the burst; {}",
            report.line()
        );
        assert_eq!(refusal["type"], "ActionFailed", "{}", report.line());
        assert_eq!(
            refusal["data"]["message"],
            crate::socket_mailbox::RefusalReason::GameBusy.message()
        );
        assert!(report.export.is_some(), "{}", report.line());
        assert!(report.decision.is_some(), "{}", report.line());
    }

    /// The offer's own count: what a player taking the default declares.
    fn default_count(offer: &GameState) -> u32 {
        let WaitingFor::LoopShortcut { schema, .. } = &offer.waiting_for else {
            panic!("an offer");
        };
        let IterationCount::Fixed(count) = schema.iteration_count else {
            panic!("a fixed default: {:?}", schema.iteration_count);
        };
        count
    }

    /// CR 733.2a: the default count of the Smaug the Impenetrable + Mayhem Devil loop, 1000,
    /// taken in full by a human accept over real sockets. Each repetition is Mayhem Devil's 1
    /// damage to Smaug (CR 120.3e), so Smaug's damage rises by 1000.
    /// Run: `cargo nextest run -p phase-server --cargo-profile server-release --run-ignored only
    /// --no-capture -E 'test(/full_length/)'`.
    #[test]
    #[ignore = "full length: minutes per leg"]
    fn full_length_human_accept_keeps_every_socket() {
        run_async_test(|| async {
            let offer = smaug_offer();
            let before = smaug_damage_in(&offer);
            let count = default_count(&offer);
            assert_eq!(count, 1000);
            let table = NativeTable::duel().await;
            let report = full_length_take(&table, offer, &[], count, FULL_LENGTH_BUDGET).await;
            table.server.abort();
            println!("{}", report.line());
            assert_full_length(&report);
            let accepted = report.completion.as_ref().expect("the accept completes");
            assert_eq!(accepted["type"], "StateUpdate", "{}", report.line());
            assert_eq!(LegReport::markers(accepted), [(P0, 1), (P0, count)]);
            assert!(LegReport::events(accepted).len() < MAX_SNAPSHOT_EVENTS);
            assert_eq!(smaug_damage(accepted), before + u64::from(count));
        });
    }

    /// The same take accepted by an AI seat: the game holds P0's declaration while the AI accepts.
    /// Run as [`full_length_human_accept_keeps_every_socket`].
    #[test]
    #[ignore = "full length: minutes per leg"]
    fn full_length_ai_accept_keeps_every_socket() {
        run_async_test(|| async {
            let offer = smaug_offer();
            let before = smaug_damage_in(&offer);
            let count = default_count(&offer);
            assert_eq!(count, 1000);
            let table = NativeTable::duel().await;
            let report = full_length_take(&table, offer, &[P1], count, FULL_LENGTH_BUDGET).await;
            table.server.abort();
            println!("{}", report.line());
            assert_full_length(&report);
            let (_, decision) = report.decision.as_ref().expect("the declarer decides");
            assert_eq!(LegReport::markers(decision), [(P0, 1), (P0, count)]);
            assert_eq!(smaug_damage(decision), before + u64::from(count));
        });
    }

    /// The frame bound the Sprout Swarm legs run at: the offer's frames fit under it, every
    /// frame after the take does not, the next turns included.
    const SPROUT_CAP: usize = 512 * 1024;

    async fn session_read<T: Send + 'static>(
        table: &NativeTable,
        read: impl FnOnce(&mut crate::game_executor::SessionJob<'_>) -> T + Send + 'static,
    ) -> T {
        let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
            .await
            .unwrap();
        let (lease, value) = table
            .app
            .context
            .game_executor
            .with_session(session, read)
            .await;
        drop(lease);
        value
    }

    async fn server_revision(table: &NativeTable) -> u64 {
        session_read(table, |session| session.state_revision).await
    }

    async fn server_spells_cast(table: &NativeTable) -> u32 {
        session_read(table, |session| session.state.spells_cast_this_turn).await
    }

    fn spells_cast(update: &serde_json::Value) -> u32 {
        update["data"]["state"]["spells_cast_this_turn"]
            .as_u64()
            .and_then(|count| u32::try_from(count).ok())
            .unwrap()
    }

    async fn until_type(socket: &mut ClientSocket, kind: &str) -> serde_json::Value {
        loop {
            let frame = receive_command_frame(socket).await;
            if frame["type"] == kind {
                return frame;
            }
        }
    }

    /// Reads `socket` until a frame of `kind` at `revision` arrives.
    async fn at_revision(
        socket: &mut ClientSocket,
        kind: &str,
        revision: u64,
    ) -> serde_json::Value {
        loop {
            let frame = until_type(socket, kind).await;
            if frame["data"]["state_revision"] == revision {
                return frame;
            }
        }
    }

    async fn ping_pong(socket: &mut ClientSocket, timestamp: u64) {
        send_test_message(socket, &ClientMessage::Ping { timestamp }, false).await;
        while until_type(socket, "Pong").await["data"]["timestamp"] != timestamp {}
    }

    /// The revision of a withheld-`StateUpdate` notice.
    fn withheld_update(frame: &serde_json::Value) -> u64 {
        assert_eq!(frame["type"], "StateWithheld", "{frame}");
        assert_eq!(
            frame["data"]["withheld"],
            serde_json::json!({ "type": "StateUpdate" }),
            "{frame}"
        );
        assert_eq!(
            frame["data"]["reason"],
            crate::socket_mailbox::STATE_UPDATE_WITHHELD
        );
        frame["data"]["state_revision"].as_u64().unwrap()
    }

    async fn request_takeback(requester: &mut ClientSocket) {
        send_test_message(requester, &ClientMessage::RequestTakeback(None), false).await;
    }

    async fn approve_takeback(approver: &mut ClientSocket) {
        send_test_message(
            approver,
            &ClientMessage::RespondTakeback { approve: true },
            false,
        )
        .await;
    }

    async fn assert_requested(socket: &mut ClientSocket, requester: PlayerId) -> serde_json::Value {
        let requested = until_type(socket, "TakebackRequested").await;
        assert_eq!(requested["data"]["requester"], requester.0, "{requested}");
        requested
    }

    /// Plain text length and value of the next application frame.
    async fn receive_sized(socket: &mut ClientSocket) -> (usize, serde_json::Value) {
        use futures_util::StreamExt;
        use tokio_tungstenite::tungstenite::Message;
        loop {
            match socket.next().await.expect("live").expect("valid frame") {
                Message::Text(text) => return (text.len(), serde_json::from_str(&text).unwrap()),
                Message::Ping(_) | Message::Pong(_) => {}
                frame => panic!("expected plain JSON, got {frame:?}"),
            }
        }
    }

    fn stripped_len(update: &serde_json::Value) -> usize {
        let mut update = update.clone();
        update["data"]["events"] = serde_json::json!([]);
        update["data"]
            .as_object_mut()
            .unwrap()
            .remove("log_entries");
        serde_json::to_string(&update).unwrap().len()
    }

    async fn server_exiled_bears(table: &NativeTable) -> usize {
        session_read(table, |session| {
            session
                .state
                .objects
                .values()
                .filter(|object| object.name == "Grizzly Bears" && object.zone == Zone::Exile)
                .count()
        })
        .await
    }

    /// Ravenous Trap's resolution arrives whole but stripped of events and log.
    fn assert_trap_stripped(update: &serde_json::Value, revision: u64, exiled: usize) {
        assert_eq!(update["type"], "StateUpdate", "{update}");
        assert_eq!(update["data"]["state_revision"], revision);
        assert_eq!(update["data"]["events"], serde_json::json!([]));
        assert!(update["data"].get("log_entries").is_none());
        let bears = objects_named(update, "Grizzly Bears");
        assert_eq!(bears.len(), GRAVEYARD);
        assert!(bears.iter().all(|card| card["zone"] == "Exile"));
        assert_eq!(bears.len(), exiled);
    }

    /// CR 733.2a + CR 733.2c: the take an accept runs, at a bound its frames exceed.
    async fn declare_and_accept_withheld(
        table: &NativeTable,
        declarer: &mut ClientSocket,
        accepter: &mut ClientSocket,
        before: u32,
    ) -> u64 {
        declare(declarer).await;
        send_command_frame(accepter, &ACCEPT, 7).await;
        let revision = withheld_update(&completion(accepter, 7).await);
        assert_eq!(revision, server_revision(table).await);
        assert_eq!(server_spells_cast(table).await, before + TAKE);
        let seen = at_revision(declarer, "StateWithheld", revision).await;
        assert_eq!(withheld_update(&seen), revision);
        assert!(seen.get("command_id").is_none());
        revision
    }

    async fn pass_withheld(
        table: &NativeTable,
        passer: &mut ClientSocket,
        other: &mut ClientSocket,
        command: u64,
    ) {
        send_command_frame(passer, &GameAction::PassPriority, command).await;
        let revision = withheld_update(&completion(passer, command).await);
        assert_eq!(revision, server_revision(table).await);
        withheld_update(&at_revision(other, "StateWithheld", revision).await);
    }

    #[test]
    fn over_bound_export_is_refused_and_the_socket_kept() {
        run_async_test(|| async {
            const CAP: usize = 2 * 1024 * 1024;
            let table = NativeTable::capped_duel(CAP).await;
            install(&table, smaug_offer(), &[]).await;
            session_read(&table, |session| {
                session.set_hosting(server_core::session::HostingMode::SingleUser);
            })
            .await;
            let outcome = tokio::time::timeout(Duration::from_secs(120), async {
                let mut host = table.connect_bridged(P0, CAP).await;
                let mut accepter = table.connect_bridged(P1, CAP).await;
                let export = ClientMessage::ExportAuthoritativeState;
                send_test_message(&mut host, &export, false).await;
                until_type(&mut host, "AuthoritativeStateExport").await;
                declare(&mut host).await;
                send_command_frame(&mut accepter, &ACCEPT, 7).await;
                completion(&mut accepter, 7).await;
                for _ in 0..2 {
                    send_test_message(&mut host, &export, false).await;
                    let refused = until_type(&mut host, "AuthoritativeStateExportFailed").await;
                    let message = refused["data"]["message"].as_str().unwrap();
                    assert!(message.starts_with("too large to send: "), "{message}");
                    assert!(message.contains("at most 2097152 allowed"), "{message}");
                }
                ping_pong(&mut host, 11).await;
            })
            .await;
            table.server.abort();
            outcome.expect("the over-bound export closed or stalled its socket");
        });
    }

    /// The next application message of `kind`, reassembled from chunked text frames, with the
    /// count and largest size of the frames that carried it.
    async fn until_chunked(
        socket: &mut ClientSocket,
        kind: &str,
    ) -> Result<(serde_json::Value, usize, usize), tokio_tungstenite::tungstenite::Error> {
        use futures_util::StreamExt;
        use tokio_tungstenite::tungstenite::Message;
        let (mut joined, mut frames, mut largest) = (String::new(), 0, 0);
        loop {
            match socket.next().await.expect("live socket")? {
                Message::Text(text) => {
                    frames += 1;
                    largest = largest.max(text.len());
                    if let Some(head) = text.strip_prefix(crate::wire::CHUNK_CONTINUES) {
                        joined.push_str(head);
                        continue;
                    }
                    joined.push_str(&text);
                    let message: serde_json::Value = serde_json::from_str(&joined).unwrap();
                    if message["type"] == kind {
                        return Ok((message, frames, largest));
                    }
                    (joined, frames, largest) = (String::new(), 0, 0);
                }
                Message::Ping(_) | Message::Pong(_) => {}
                frame => panic!("expected text frames, got {frame:?}"),
            }
        }
    }

    /// CR 733.2c: takes the Smaug shortcut, then exports the board through 2 MiB readers.
    async fn take_then_export_through_capped_readers(
        chunked: bool,
    ) -> (
        Result<(serde_json::Value, usize, usize), tokio_tungstenite::tungstenite::Error>,
        usize,
    ) {
        const CAP: usize = 2 * 1024 * 1024;
        let table = NativeTable::duel().await;
        install(&table, smaug_offer(), &[]).await;
        session_read(&table, |session| {
            session.set_hosting(server_core::session::HostingMode::SingleUser);
        })
        .await;
        let outcome = tokio::time::timeout(Duration::from_secs(120), async {
            let (mut host, mut accepter) = if chunked {
                (
                    table.connect_bridged_chunked(P0, CAP).await,
                    table.connect_bridged_chunked(P1, CAP).await,
                )
            } else {
                (
                    table.connect_bridged(P0, CAP).await,
                    table.connect_bridged(P1, CAP).await,
                )
            };
            declare(&mut host).await;
            send_command_frame(&mut accepter, &ACCEPT, 7).await;
            let accepted = completion(&mut accepter, 7).await;
            assert_eq!(accepted["type"], "StateUpdate", "{accepted}");
            assert_eq!(
                accepted["data"]["state_revision"],
                server_revision(&table).await
            );
            send_test_message(&mut host, &ClientMessage::ExportAuthoritativeState, false).await;
            let answer = until_chunked(&mut host, "AuthoritativeStateExport").await;
            if answer.is_ok() {
                ping_pong(&mut host, 11).await;
            }
            let objects = session_read(&table, |session| session.state.objects.len()).await;
            (answer, objects)
        })
        .await;
        table.server.abort();
        outcome.expect("the export stalled")
    }

    #[test]
    fn chunked_text_carries_an_export_over_the_reader_cap_whole() {
        run_async_test(|| async {
            let (answer, objects) = take_then_export_through_capped_readers(true).await;
            let (answer, frames, largest) = answer.expect("chunks fit the reader");
            assert_eq!(exported_state(&answer).objects.len(), objects);
            assert!(frames >= 2, "{frames} frames");
            assert!(largest <= crate::wire::MAX_CHUNKED_TEXT_FRAME_BYTES);

            let (unchunked, _) = take_then_export_through_capped_readers(false).await;
            assert!(
                matches!(
                    unchunked,
                    Err(tokio_tungstenite::tungstenite::Error::Capacity(_))
                ),
                "{unchunked:?}"
            );
        });
    }

    /// `socket`'s answer to an authoritative-state export.
    async fn export(socket: &mut ClientSocket) -> serde_json::Value {
        send_test_message(socket, &ClientMessage::ExportAuthoritativeState, false).await;
        loop {
            let frame = receive_command_frame(socket).await;
            if frame["type"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("AuthoritativeStateExport"))
            {
                return frame;
            }
        }
    }

    /// The game state a successful export `answer` carries.
    fn exported_state(answer: &serde_json::Value) -> GameState {
        assert_eq!(answer["type"], "AuthoritativeStateExport", "{answer}");
        serde_json::from_str::<engine::types::game_state::TrustedGameStateEnvelope>(
            answer["data"]["state"].as_str().unwrap(),
        )
        .unwrap()
        .into_game_state()
    }

    /// Waits for `table`'s ended game to leave the registry.
    async fn until_retired(table: &NativeTable) {
        while crate::lock_session(&table.app.sessions, &table.key.game_code)
            .await
            .is_ok()
        {
            tokio::task::yield_now().await;
        }
    }

    /// Issue #9079: a native game leaves the registry the moment it ends, and
    /// its host reports how it ended by exporting it from the finished board.
    #[test]
    fn ended_game_stays_exportable_to_its_local_host() {
        use server_core::session::HostingMode;

        async fn end_and_export(hosting: HostingMode) -> [serde_json::Value; 2] {
            let table = NativeTable::duel().await;
            session_read(&table, move |session| session.set_hosting(hosting)).await;
            let mut host = table.connect_uncapped(P0).await;
            let mut guest = table.connect_uncapped(P1).await;
            send_test_message(&mut guest, &ClientMessage::Concede, false).await;
            until_type(&mut host, "TerminalResult").await;
            until_retired(&table).await;
            let answers = [export(&mut host).await, export(&mut guest).await];
            table.server.abort();
            answers
        }

        run_async_test(|| async {
            let run = async {
                let [host, guest] = end_and_export(HostingMode::SingleUser).await;
                assert_eq!(
                    exported_state(&host).waiting_for,
                    WaitingFor::GameOver { winner: Some(P0) }
                );
                // The other seat is refused the host's unredacted state.
                assert_eq!(
                    guest["data"]["message"],
                    crate::FULL_SOCKET_AUTHORITY_REJECTION
                );

                // A shared server keeps no ended game for export.
                for answer in end_and_export(HostingMode::Shared).await {
                    assert_eq!(
                        answer["data"]["message"],
                        crate::FULL_SOCKET_AUTHORITY_REJECTION
                    );
                }
            };
            tokio::time::timeout(Duration::from_secs(120), run)
                .await
                .expect("the ended game's export was never answered");
        });
    }

    /// A later local game that reuses an ended game's code is exported to its own
    /// host only; the ended game's host still gets the game it hosted.
    #[test]
    fn a_reused_code_exports_each_host_its_own_game() {
        use server_core::session::HostingMode;

        run_async_test(|| async {
            let run = async {
                let mut table = NativeTable::duel().await;
                session_read(&table, |session| {
                    session.set_hosting(HostingMode::SingleUser)
                })
                .await;
                let mut old_host = table.connect_uncapped(P0).await;
                let mut old_guest = table.connect_uncapped(P1).await;
                send_test_message(&mut old_guest, &ClientMessage::Concede, false).await;
                until_type(&mut old_host, "TerminalResult").await;
                until_retired(&table).await;

                let code = table.key.game_code.clone();
                (table.key, table.tokens) = NativeTable::start_game(
                    &table.app,
                    Some(code.clone()),
                    2,
                    FormatConfig::standard(),
                )
                .await;
                assert_eq!(table.key.game_code, code);
                session_read(&table, |session| {
                    session.set_hosting(HostingMode::SingleUser)
                })
                .await;
                let mut new_host = table.connect_uncapped(P0).await;

                assert_eq!(
                    exported_state(&export(&mut old_host).await).waiting_for,
                    WaitingFor::GameOver { winner: Some(P0) }
                );
                let live = session_read(&table, |session| session.state.waiting_for.clone()).await;
                assert!(!matches!(live, WaitingFor::GameOver { .. }));
                assert_eq!(
                    exported_state(&export(&mut new_host).await).waiting_for,
                    live
                );
                table.server.abort();
            };
            tokio::time::timeout(Duration::from_secs(120), run)
                .await
                .expect("an export was never answered");
        });
    }

    #[test]
    fn over_bound_update_arrives_stripped_of_events_and_log() {
        run_async_test(|| async {
            let measured = NativeTable::duel().await;
            let sizes = tokio::time::timeout(Duration::from_secs(120), async {
                let mut caster = measured.connect_uncapped(P0).await;
                let mut passer = measured.connect_uncapped(P1).await;
                install(&measured, trap_on_the_stack(), &[]).await;
                send_command_frame(&mut passer, &GameAction::PassPriority, 7).await;
                let (passer_len, resolved) = loop {
                    let (len, frame) = receive_sized(&mut passer).await;
                    if owns_command_completion(&frame, 7) {
                        break (len, frame);
                    }
                };
                let revision = resolved["data"]["state_revision"].as_u64().unwrap();
                let (caster_len, seen) = loop {
                    let (len, frame) = receive_sized(&mut caster).await;
                    if frame["type"] == "StateUpdate" && frame["data"]["state_revision"] == revision
                    {
                        break (len, frame);
                    }
                };
                let full = passer_len.min(caster_len);
                let stripped = stripped_len(&resolved).max(stripped_len(&seen));
                assert!(stripped < full, "stripped {stripped} vs full {full}");
                (stripped + full) / 2
            })
            .await;
            measured.server.abort();
            let cap = sizes.expect("the measuring table did not publish");

            let table = NativeTable::capped_duel(cap).await;
            let outcome = tokio::time::timeout(Duration::from_secs(120), async {
                let mut caster = table.connect_bridged(P0, cap).await;
                let mut passer = table.connect_bridged(P1, cap).await;
                install(&table, trap_on_the_stack(), &[]).await;
                send_command_frame(&mut passer, &GameAction::PassPriority, 7).await;
                let resolved = completion(&mut passer, 7).await;
                let revision = server_revision(&table).await;
                let exiled = server_exiled_bears(&table).await;
                assert_trap_stripped(&resolved, revision, exiled);
                let seen = at_revision(&mut caster, "StateUpdate", revision).await;
                assert_trap_stripped(&seen, revision, exiled);
                ping_pong(&mut passer, 21).await;
                ping_pong(&mut caster, 22).await;
            })
            .await;
            table.server.abort();
            outcome.expect("the stripped update was not delivered");
        });
    }

    #[test]
    fn consecutive_over_bound_updates_stay_withheld_across_the_turn_boundary() {
        run_async_test(|| async {
            let offer = sprout_offer();
            let before = offer.spells_cast_this_turn;
            let table = NativeTable::capped_duel(SPROUT_CAP).await;
            install(&table, offer, &[]).await;
            let outcome = tokio::time::timeout(Duration::from_secs(120), async {
                let mut p0 = table.connect_bridged(P0, SPROUT_CAP).await;
                let mut p1 = table.connect_bridged(P1, SPROUT_CAP).await;
                let mut previous =
                    declare_and_accept_withheld(&table, &mut p0, &mut p1, before).await;
                let turn = || session_read(&table, |session| session.state.turn_number);
                let start_turn = turn().await;
                let mut withheld = 0;
                let mut timestamp = 30;
                let mut sockets = [p0, p1];
                for command in 100.. {
                    assert!(command < 150, "the turn did not pass");
                    let waiting =
                        session_read(&table, |session| session.state.waiting_for.clone()).await;
                    let (actor, action) = match waiting {
                        WaitingFor::Priority { player } => (player, GameAction::PassPriority),
                        WaitingFor::DeclareAttackers { player, .. } => (
                            player,
                            GameAction::DeclareAttackers {
                                attacks: vec![],
                                bands: vec![],
                            },
                        ),
                        other => panic!("unexpected decision {other:?}"),
                    };
                    let [s0, s1] = &mut sockets;
                    let (mine, other) = if actor == P0 { (s0, s1) } else { (s1, s0) };
                    send_command_frame(mine, &action, command).await;
                    let revision = withheld_update(&completion(mine, command).await);
                    assert_eq!(revision, server_revision(&table).await);
                    assert_eq!(revision, previous + 1);
                    previous = revision;
                    withheld_update(&at_revision(other, "StateWithheld", revision).await);
                    if turn().await == start_turn + 1 {
                        break;
                    }
                    withheld += 1;
                    if withheld <= 2 {
                        for socket in [&mut *mine, &mut *other] {
                            timestamp += 1;
                            ping_pong(socket, timestamp).await;
                        }
                    }
                }
                assert!(
                    withheld >= 2,
                    "only {withheld} withheld updates before the turn passed"
                );
            })
            .await;
            table.server.abort();
            outcome.expect("the withheld turns closed or stalled a socket");
        });
    }

    #[test]
    fn over_bound_reconnect_stays_attached_and_recovers_by_takeback() {
        run_async_test(|| async {
            let offer = sprout_offer();
            let before = offer.spells_cast_this_turn;
            let table = NativeTable::capped_duel(SPROUT_CAP).await;
            install(&table, offer, &[]).await;
            let outcome = tokio::time::timeout(Duration::from_secs(120), async {
                let mut p0 = table.connect_bridged(P0, SPROUT_CAP).await;
                let mut p1 = table.connect_bridged(P1, SPROUT_CAP).await;
                declare_and_accept_withheld(&table, &mut p0, &mut p1, before).await;
                let mut fresh = connect_and_hello_with(
                    table.url.clone(),
                    Some(bridge_config(SPROUT_CAP)),
                    Vec::new(),
                )
                .await;
                send_test_message(
                    &mut fresh,
                    &ClientMessage::Reconnect {
                        game_code: table.key.game_code.clone(),
                        player_token: table.tokens[0].clone(),
                        full_key: table.key.clone(),
                    },
                    false,
                )
                .await;
                let notice = loop {
                    let frame = receive_command_frame(&mut fresh).await;
                    assert_ne!(frame["type"], "GameStarted", "{frame}");
                    if frame["type"] == "StateWithheld" {
                        break frame;
                    }
                };
                assert_eq!(
                    notice["data"]["withheld"],
                    serde_json::json!({ "type": "GameStarted", "data": { "your_player": P0 } }),
                    "{notice}"
                );
                assert_eq!(
                    notice["data"]["reason"],
                    crate::socket_mailbox::GAME_STARTED_WITHHELD
                );
                assert_eq!(
                    notice["data"]["state_revision"],
                    server_revision(&table).await
                );
                request_takeback(&mut fresh).await;
                assert_requested(&mut p1, P0).await;
                approve_takeback(&mut p1).await;
                let restored = until_type(&mut fresh, "StateUpdate").await;
                assert_eq!(
                    restored["data"]["state_revision"],
                    server_revision(&table).await
                );
                assert_eq!(spells_cast(&restored), before);
                assert_eq!(server_spells_cast(&table).await, before);
                ping_pong(&mut fresh, 41).await;
                drop(p0);
            })
            .await;
            table.server.abort();
            outcome.expect("the withheld reconnect did not recover");
        });
    }

    #[test]
    fn takeback_recovers_from_consecutive_withheld_updates() {
        run_async_test(|| async {
            let offer = sprout_offer();
            let pre = offer.spells_cast_this_turn;
            let table = NativeTable::capped_duel(SPROUT_CAP).await;
            install(&table, offer, &[]).await;
            let outcome = tokio::time::timeout(Duration::from_secs(120), async {
                let mut p0 = table.connect_bridged(P0, SPROUT_CAP).await;
                let mut p1 = table.connect_bridged(P1, SPROUT_CAP).await;
                declare_and_accept_withheld(&table, &mut p0, &mut p1, pre).await;
                assert_eq!(
                    session_read(&table, |session| session.state.waiting_for.clone()).await,
                    WaitingFor::Priority { player: P0 }
                );
                pass_withheld(&table, &mut p0, &mut p1, 8).await;

                request_takeback(&mut p1).await;
                assert_requested(&mut p1, P1).await;
                assert_requested(&mut p0, P1).await;
                approve_takeback(&mut p0).await;
                for socket in [&mut p0, &mut p1] {
                    let restored = until_type(socket, "StateUpdate").await;
                    assert!(restored.get("command_id").is_none());
                    assert_eq!(restored["data"]["events"], serde_json::json!([]));
                    assert_eq!(
                        restored["data"]["state_revision"],
                        server_revision(&table).await
                    );
                    assert_eq!(spells_cast(&restored), pre);
                    let resolved = until_type(socket, "TakebackResolved").await;
                    assert_eq!(
                        resolved["data"],
                        serde_json::json!({ "resolution": "approved", "resolved_by": 0 })
                    );
                }
                assert_eq!(server_spells_cast(&table).await, pre);
                ping_pong(&mut p0, 51).await;
                ping_pong(&mut p1, 52).await;

                // P0's own last action is then the post-take pass: its first rollback is still
                // over the bound, its second reaches its proposal.
                send_command_frame(&mut p1, &ACCEPT, 9).await;
                let revision = withheld_update(&completion(&mut p1, 9).await);
                withheld_update(&at_revision(&mut p0, "StateWithheld", revision).await);
                pass_withheld(&table, &mut p0, &mut p1, 10).await;
                request_takeback(&mut p0).await;
                assert_requested(&mut p1, P0).await;
                approve_takeback(&mut p1).await;
                for socket in [&mut p0, &mut p1] {
                    let notice = until_type(socket, "StateWithheld").await;
                    assert!(notice.get("command_id").is_none());
                    assert_eq!(withheld_update(&notice), server_revision(&table).await);
                    until_type(socket, "TakebackResolved").await;
                }
                request_takeback(&mut p0).await;
                assert_requested(&mut p1, P0).await;
                approve_takeback(&mut p1).await;
                for socket in [&mut p0, &mut p1] {
                    let restored = until_type(socket, "StateUpdate").await;
                    assert_eq!(
                        restored["data"]["state_revision"],
                        server_revision(&table).await
                    );
                    assert_eq!(spells_cast(&restored), pre);
                }
                assert_eq!(server_spells_cast(&table).await, pre);
            })
            .await;
            table.server.abort();
            outcome.expect("the takeback did not recover the withheld game");
        });
    }

    #[test]
    fn awaited_seats_reach_a_player_whose_states_are_withheld() {
        run_async_test(|| async {
            let offer = sprout_offer();
            let before = offer.spells_cast_this_turn;
            let table = NativeTable::capped_duel(SPROUT_CAP).await;
            install(&table, offer, &[]).await;
            let outcome = tokio::time::timeout(Duration::from_secs(120), async {
                let mut p0 = table.connect_bridged(P0, SPROUT_CAP).await;
                let mut p1 = table.connect_bridged(P1, SPROUT_CAP).await;
                declare_and_accept_withheld(&table, &mut p0, &mut p1, before).await;
                drop(p1);
                let awaited = until_type(&mut p0, "AwaitedSeats").await;
                let seats = awaited["data"]["seats"].as_array().unwrap();
                assert_eq!(seats.len(), 1, "{awaited}");
                assert_eq!(seats[0]["player"], P1.0, "{awaited}");

                send_command_frame(&mut p0, &GameAction::PassPriority, 8).await;
                withheld_update(&completion(&mut p0, 8).await);

                let mut returned = connect_and_hello_with(
                    table.url.clone(),
                    Some(bridge_config(SPROUT_CAP)),
                    Vec::new(),
                )
                .await;
                send_test_message(
                    &mut returned,
                    &ClientMessage::Reconnect {
                        game_code: table.key.game_code.clone(),
                        player_token: table.tokens[1].clone(),
                        full_key: table.key.clone(),
                    },
                    false,
                )
                .await;
                let awaited = until_type(&mut p0, "AwaitedSeats").await;
                assert_eq!(awaited["data"]["seats"], serde_json::json!([]), "{awaited}");
            })
            .await;
            table.server.abort();
            outcome.expect("the list did not reach a table whose states are withheld");
        });
    }

    /// Concessions while a takeback vote is open, through real sockets.
    mod concession_takeback {
        use super::*;
        use engine::types::mana::ManaColor;
        use engine::types::match_config::MatchType;

        const P2: PlayerId = PlayerId(2);
        const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";

        fn add_bolt(scenario: &mut GameScenario, owner: PlayerId) -> ObjectId {
            scenario
                .add_spell_to_hand_from_oracle(owner, "Lightning Bolt", true, LIGHTNING_BOLT)
                .with_mana_cost(ManaCost::Cost {
                    shards: vec![ManaCostShard::Red],
                    generic: 0,
                })
                .id()
        }

        fn cast_bolt(runner: &mut GameRunner, bolt: ObjectId, target: PlayerId) {
            let card_id = runner.state().objects[&bolt].card_id;
            act(
                runner,
                GameAction::CastSpell {
                    object_id: bolt,
                    card_id,
                    targets: vec![],
                    payment_mode: CastPaymentMode::Auto,
                },
            );
            act(
                runner,
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(target)),
                },
            );
        }

        /// Three seats at P0's precombat main: P0 passed, P1 cast Lightning Bolt
        /// at P0, and P1 and P2 passed, so P0 holds priority with the Bolt on
        /// the stack.
        fn bolt_at_p0() -> GameState {
            let mut scenario = GameScenario::new_n_player(3, 29);
            scenario.at_phase(Phase::PreCombatMain);
            scenario.add_basic_land(P1, ManaColor::Red);
            let bolt = add_bolt(&mut scenario, P1);
            let mut runner = scenario.build();
            act(&mut runner, GameAction::PassPriority);
            cast_bolt(&mut runner, bolt, P0);
            act(&mut runner, GameAction::PassPriority);
            act(&mut runner, GameAction::PassPriority);
            assert_eq!(
                runner.state().waiting_for,
                WaitingFor::Priority { player: P0 }
            );
            assert_eq!(runner.state().stack.len(), 1);
            runner.state().clone()
        }

        /// Bolt-AI: three seats at P0's precombat main. P0 holds a Mountain on
        /// the battlefield and one in hand and has cast Lightning Bolt at P2 (3
        /// life); P1 is to be an AI seat. P0 holds priority with the Bolt on
        /// the stack.
        fn bolt_ai() -> GameState {
            let mut scenario = GameScenario::new_n_player(3, 31);
            scenario.at_phase(Phase::PreCombatMain);
            scenario.with_life(P2, 3);
            scenario.add_basic_land(P0, ManaColor::Red);
            scenario.add_land_to_hand(P0, "Mountain");
            let bolt = add_bolt(&mut scenario, P0);
            let mut runner = scenario.build();
            cast_bolt(&mut runner, bolt, P2);
            assert_eq!(runner.state().stack.len(), 1);
            runner.state().clone()
        }

        /// A two-seat Bo3 game 1 at P0's precombat main, P0 holding priority.
        fn bo3_duel() -> GameState {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let mut state = scenario.build().state().clone();
            state.match_config.match_type = MatchType::Bo3;
            state.game_number = 1;
            state
        }

        /// Reads `socket` until the takeback withdrawal attributed to
        /// `conceding`, refusing a concession `StateUpdate` before it, then
        /// reads and returns the concession's `StateUpdate`.
        async fn withdrawal_then_state(
            socket: &mut ClientSocket,
            conceding: PlayerId,
        ) -> serde_json::Value {
            loop {
                let frame = receive_command_frame(socket).await;
                match frame["type"].as_str() {
                    Some("TakebackResolved") => {
                        assert_eq!(
                            frame["data"],
                            serde_json::json!({ "resolution": "withdrawn", "resolved_by": conceding.0 })
                        );
                        break;
                    }
                    Some("StateUpdate") | Some("ActionRejected") | Some("RequestRejected") => {
                        panic!("expected the withdrawal first, got {frame}")
                    }
                    _ => {}
                }
            }
            let update = until_type(socket, "StateUpdate").await;
            assert_eq!(
                update["data"]["eliminated_players"],
                serde_json::json!([conceding.0]),
                "{update}"
            );
            update
        }

        async fn three_human_vote(table: &NativeTable) -> [ClientSocket; 3] {
            let mut p0 = table.connect(P0).await;
            let mut p1 = table.connect(P1).await;
            let mut p2 = table.connect(P2).await;
            send_command_frame(&mut p0, &GameAction::PassPriority, 1).await;
            completion(&mut p0, 1).await;
            request_takeback(&mut p0).await;
            for socket in [&mut p0, &mut p1, &mut p2] {
                assert_requested(socket, P0).await;
            }
            [p0, p1, p2]
        }

        async fn three_human_table() -> NativeTable {
            let table = NativeTable::seated(
                GameExecutor::new(NonZeroUsize::MIN),
                3,
                FormatConfig::free_for_all(),
            )
            .await;
            install(&table, bolt_at_p0(), &[]).await;
            table
        }

        /// N1. `ClientMessage::Concede` during a vote: every seat gets the
        /// withdrawal before the concession's state.
        #[test]
        fn a_concede_message_during_a_vote_reaches_every_seat_after_the_withdrawal() {
            run_async_test(|| async {
                let table = three_human_table().await;
                let outcome = tokio::time::timeout(Duration::from_secs(30), async {
                    let [mut p0, mut p1, mut p2] = three_human_vote(&table).await;
                    send_test_message(&mut p2, &ClientMessage::Concede, false).await;
                    for socket in [&mut p2, &mut p0, &mut p1] {
                        withdrawal_then_state(socket, P2).await;
                    }
                })
                .await;
                table.server.abort();
                outcome.expect("the withdrawal or the concession never arrived");
            });
        }

        /// N2. The same through a `GameAction::Concede` command frame.
        #[test]
        fn a_concede_action_during_a_vote_reaches_every_seat_after_the_withdrawal() {
            run_async_test(|| async {
                let table = three_human_table().await;
                let outcome = tokio::time::timeout(Duration::from_secs(30), async {
                    let [mut p0, mut p1, mut p2] = three_human_vote(&table).await;
                    send_command_frame(&mut p2, &GameAction::Concede { player_id: P2 }, 2).await;
                    for socket in [&mut p2, &mut p0, &mut p1] {
                        withdrawal_then_state(socket, P2).await;
                    }
                })
                .await;
                table.server.abort();
                outcome.expect("the withdrawal or the concession never arrived");
            });
        }

        /// N3. `ConcedeMatch` during a vote: the withdrawal precedes the
        /// concession's state.
        #[test]
        fn a_match_concession_during_a_vote_follows_the_withdrawal() {
            run_async_test(|| async {
                let table = NativeTable::duel().await;
                install(&table, bo3_duel(), &[]).await;
                let outcome = tokio::time::timeout(Duration::from_secs(30), async {
                    let mut p0 = table.connect(P0).await;
                    let mut p1 = table.connect(P1).await;
                    send_command_frame(&mut p0, &GameAction::PassPriority, 1).await;
                    completion(&mut p0, 1).await;
                    request_takeback(&mut p0).await;
                    assert_requested(&mut p0, P0).await;
                    assert_requested(&mut p1, P0).await;
                    send_test_message(&mut p1, &ClientMessage::ConcedeMatch, false).await;
                    for socket in [&mut p1, &mut p0] {
                        loop {
                            let frame = receive_command_frame(socket).await;
                            match frame["type"].as_str() {
                                Some("TakebackResolved") => {
                                    assert_eq!(
                                        frame["data"],
                                        serde_json::json!({ "resolution": "withdrawn", "resolved_by": 1 })
                                    );
                                    break;
                                }
                                Some("StateUpdate") | Some("RequestRejected") => {
                                    panic!("expected the withdrawal first, got {frame}")
                                }
                                _ => {}
                            }
                        }
                        let update = until_type(socket, "StateUpdate").await;
                        assert_eq!(
                            update["data"]["state"]["waiting_for"],
                            serde_json::json!({ "type": "GameOver", "data": { "winner": 0 } }),
                            "{update}"
                        );
                    }
                })
                .await;
                table.server.abort();
                outcome.expect("the withdrawal or the match concession never arrived");
            });
        }

        /// N4. A target-branch voter's `ClientMessage::Concede` approves the
        /// vote: the restored state, then the approval.
        #[test]
        fn a_voters_concede_message_publishes_the_restored_state_then_the_approval() {
            run_async_test(|| async {
                let table = NativeTable::seated(
                    GameExecutor::new(NonZeroUsize::MIN),
                    3,
                    FormatConfig::free_for_all(),
                )
                .await;
                install(&table, bolt_ai(), &[P1]).await;
                let outcome = tokio::time::timeout(Duration::from_secs(30), async {
                    let mut p0 = table.connect(P0).await;
                    let mut p2 = table.connect(P2).await;
                    send_command_frame(&mut p0, &GameAction::PassPriority, 1).await;
                    completion(&mut p0, 1).await;
                    send_command_frame(&mut p2, &GameAction::PassPriority, 2).await;
                    completion(&mut p2, 2).await;
                    assert_eq!(
                        session_read(&table, |session| session.state.eliminated_players.clone())
                            .await,
                        vec![P2]
                    );
                    request_takeback(&mut p0).await;
                    for socket in [&mut p0, &mut p2] {
                        let requested = assert_requested(socket, P0).await;
                        assert_eq!(requested["data"]["voters"], serde_json::json!([2]));
                    }
                    send_test_message(&mut p2, &ClientMessage::Concede, false).await;
                    for (seat, socket) in [(P2, &mut p2), (P0, &mut p0)] {
                        let restored = loop {
                            let frame = receive_command_frame(socket).await;
                            match frame["type"].as_str() {
                                Some("StateUpdate") => break frame,
                                Some("TakebackResolved") | Some("ActionRejected") => {
                                    panic!("expected the restored state first, got {frame}")
                                }
                                _ => {}
                            }
                        };
                        assert_eq!(
                            restored["data"]["state"]["stack"].as_array().map(Vec::len),
                            Some(1),
                            "the Bolt is back on the stack: {restored}"
                        );
                        assert_eq!(
                            restored["data"]["eliminated_players"],
                            serde_json::json!([])
                        );
                        if seat == P0 {
                            let actions = restored["data"]["legal_actions"]
                                .as_array()
                                .expect("legal actions");
                            assert!(!actions.is_empty(), "{restored}");
                            assert!(
                                actions.iter().all(|action| action["type"] != "PlayLand"),
                                "{restored}"
                            );
                        }
                        let resolved = until_type(socket, "TakebackResolved").await;
                        assert_eq!(
                            resolved["data"],
                            serde_json::json!({ "resolution": "approved", "resolved_by": 2 })
                        );
                    }
                })
                .await;
                table.server.abort();
                outcome.expect("the restored state or the approval never arrived");
            });
        }

        /// N5. A spectator receives the concession's state.
        #[test]
        fn a_spectator_receives_the_concessions_state() {
            run_async_test(|| async {
                let table = three_human_table().await;
                let outcome = tokio::time::timeout(Duration::from_secs(30), async {
                    let mut p0 = table.connect(P0).await;
                    let mut p2 = table.connect(P2).await;
                    let mut spectator = connect_and_hello(table.url.clone()).await;
                    send_test_message(
                        &mut spectator,
                        &ClientMessage::SpectatorJoin {
                            game_code: table.key.game_code.clone(),
                        },
                        false,
                    )
                    .await;
                    until_type(&mut spectator, "GameStarted").await;
                    send_test_message(&mut p2, &ClientMessage::Concede, false).await;
                    for socket in [&mut p0, &mut spectator] {
                        loop {
                            let update = until_type(socket, "StateUpdate").await;
                            if update["data"]["eliminated_players"] == serde_json::json!([2]) {
                                break;
                            }
                        }
                    }
                })
                .await;
                table.server.abort();
                outcome.expect("the concession's state never reached the spectator");
            });
        }

        /// N6. A `ClientMessage::Concede` that hands priority to an AI seat
        /// runs that seat's decision.
        #[test]
        fn a_concede_message_that_passes_priority_to_an_ai_seat_runs_the_ai() {
            run_async_test(|| async {
                let table = NativeTable::seated(
                    GameExecutor::new(NonZeroUsize::MIN),
                    3,
                    FormatConfig::free_for_all(),
                )
                .await;
                let mut scenario = GameScenario::new_n_player(3, 37);
                scenario.at_phase(Phase::PreCombatMain);
                install(&table, scenario.build().state().clone(), &[P1]).await;
                let outcome = tokio::time::timeout(Duration::from_secs(30), async {
                    let mut p0 = table.connect(P0).await;
                    let mut p2 = table.connect(P2).await;
                    send_test_message(&mut p0, &ClientMessage::Concede, false).await;
                    loop {
                        let update = until_type(&mut p2, "StateUpdate").await;
                        if update["data"]["state"]["waiting_for"]
                            == serde_json::json!({ "type": "Priority", "data": { "player": 2 } })
                        {
                            assert_eq!(
                                update["data"]["eliminated_players"],
                                serde_json::json!([0]),
                                "{update}"
                            );
                            break;
                        }
                    }
                })
                .await;
                table.server.abort();
                outcome.expect("the AI seat never acted after the concession");
            });
        }

        /// N7. A voter's `ClientMessage::Concede` that hands priority to an AI
        /// seat: every human gets the withdrawal, then the concession's state,
        /// then the AI's decision.
        #[test]
        fn a_voters_concede_message_that_passes_priority_to_an_ai_seat_follows_the_withdrawal() {
            run_async_test(|| async {
                let table = NativeTable::seated(
                    GameExecutor::new(NonZeroUsize::MIN),
                    3,
                    FormatConfig::free_for_all(),
                )
                .await;
                let mut scenario = GameScenario::new_n_player(3, 41);
                scenario.at_phase(Phase::PreCombatMain);
                install(&table, scenario.build().state().clone(), &[P2]).await;
                let outcome = tokio::time::timeout(Duration::from_secs(30), async {
                    let mut p0 = table.connect(P0).await;
                    let mut p1 = table.connect(P1).await;
                    send_command_frame(&mut p0, &GameAction::PassPriority, 1).await;
                    completion(&mut p0, 1).await;
                    request_takeback(&mut p0).await;
                    assert_requested(&mut p0, P0).await;
                    assert_requested(&mut p1, P0).await;
                    send_test_message(&mut p1, &ClientMessage::Concede, false).await;
                    let ai_priority =
                        serde_json::json!({ "type": "Priority", "data": { "player": 2 } });
                    for socket in [&mut p1, &mut p0] {
                        // CR 800.4a: P1 left while holding priority, so it passes to P2.
                        let conceded = withdrawal_then_state(socket, P1).await;
                        assert_eq!(
                            conceded["data"]["state"]["waiting_for"], ai_priority,
                            "{conceded}"
                        );
                        let acted = until_type(socket, "StateUpdate").await;
                        assert_ne!(
                            acted["data"]["state"]["waiting_for"], ai_priority,
                            "{acted}"
                        );
                        assert_eq!(acted["data"]["eliminated_players"], serde_json::json!([1]));
                    }
                })
                .await;
                table.server.abort();
                outcome.expect("the withdrawal, the concession, or the AI decision never arrived");
            });
        }

        fn toy_boat_state(deadline_ms: Option<u64>) -> (engine::types::game_state::GameState, u64) {
            toy_boat_state_for(P0, deadline_ms)
        }

        /// Toy Boat on `controller`'s battlefield, paused at that player's
        /// cumulative-upkeep spoken payment.
        fn toy_boat_state_for(
            controller: PlayerId,
            deadline_ms: Option<u64>,
        ) -> (engine::types::game_state::GameState, u64) {
            let mut scenario = engine::game::scenario::GameScenario::new();
            scenario.at_phase(engine::types::phase::Phase::Untap);
            let toy_boat = scenario
                .add_creature_from_oracle(
                    controller,
                    "Toy Boat",
                    3,
                    3,
                    "Cumulative upkeep\u{2014}Say \"Toy Boat\" quickly. (At the beginning of your upkeep, put an age counter on this creature, then sacrifice it unless you say \"Toy Boat\" once for each age counter on it\u{2014}without pausing between or fumbling it.)",
                )
                .id();
            scenario.with_counter(toy_boat, engine::types::counter::CounterType::Age, 1);
            let filler = ["Filler"; 4];
            scenario.with_library_top(P0, &filler);
            scenario.with_library_top(PlayerId(1), &filler);
            let mut runner = scenario.build();
            // `at_phase` seats P0 as the active player; hand the untap step to
            // the controller so its upkeep is the one that ticks.
            runner.state_mut().active_player = controller;
            runner.state_mut().priority_player = controller;
            runner.state_mut().waiting_for =
                engine::types::game_state::WaitingFor::Priority { player: controller };
            runner.state_mut().un_actions.set_enabled(controller, true);
            runner.advance_to_upkeep();
            runner.resolve_top();
            if let Some(deadline) = deadline_ms {
                if let Some(ref mut payment) = runner.state_mut().say_payment {
                    payment.deadline_ms = Some(deadline);
                }
            }
            let payment_id = runner.state().say_payment.as_ref().unwrap().id;
            (runner.state().clone(), payment_id)
        }

        #[test]
        fn say_phrase_expiry_runs_when_payer_is_offline() {
            run_async_test(|| async {
                let table = NativeTable::duel().await;
                let now = crate::epoch_ms_at_ingress(std::time::Instant::now());
                let (state, _) = toy_boat_state(Some(now + 40));
                install(&table, state, &[]).await;
                let mut p1 = table.connect(P1).await;
                let target = {
                    let mut session =
                        crate::lock_session(&table.app.sessions, &table.key.game_code)
                            .await
                            .unwrap();
                    crate::claim_say_phrase_expiry(&mut session)
                };
                crate::schedule_say_phrase_expiry(
                    target,
                    &table.app.context.game_executor,
                    &table.app.sessions,
                    &table.app.db,
                    &table.app.draft_sessions,
                    &table.app.lobby,
                    &table.app.tournament_hosting,
                    &table.app.connections,
                    &table.app.game_db,
                    &table.app.game_spectators,
                    &table.key.game_code,
                    &table.app.draft_spectators,
                    &table.app.lobby_subscribers,
                    &table.app.combos,
                );
                let outcome = tokio::time::timeout(Duration::from_secs(10), async {
                    let update = until_type(&mut p1, "StateUpdate").await;
                    assert!(
                        update["data"]["state"]["say_payment"].is_null(),
                        "say_payment must be cleared on offline expiry: {update}"
                    );
                })
                .await;
                table.server.abort();
                outcome.expect("expiry state update never reached connected opponent");
            });
        }

        /// A server restart restores a Toy Boat payment mid-window. The
        /// startup pass re-arms the lapse on the server's own clock, so the
        /// payment lapses (and Toy Boat is sacrificed, CR 118.12a) although
        /// its payer never reconnects and no client reports anything.
        #[test]
        fn a_restored_say_phrase_payment_lapses_with_its_payer_away() {
            run_async_test(|| async {
                let table = NativeTable::duel().await;
                let code = table.key.game_code.clone();
                let now = crate::epoch_ms_at_ingress(std::time::Instant::now());
                let (state, payment_id) = toy_boat_state(Some(now + 300));
                install(&table, state, &[]).await;
                let persisted = session_read(&table, |session| {
                    session
                        .full_persist_snapshot()
                        .expect("Full session is runtime-bound")
                })
                .await;
                assert!(matches!(
                    table.app.game_db.save_full_session(&persisted),
                    Ok(server_core::FullPersistDisposition::Applied)
                ));

                // Restart: retire the live session and restore it from disk
                // through the production startup restore pass.
                {
                    let mut mgr = table.app.sessions.lock().await;
                    assert!(mgr.remove_game(&code));
                    mgr.reconnect.remove_game(&code);
                    let mut broker = table.app.lobby.lock().await;
                    broker.lobby_mut().unregister_game(&code);
                }
                crate::restore_full_sessions(
                    &table.app.sessions,
                    &table.app.lobby,
                    &table.app.game_db,
                    &table.app.db,
                    &table.app.combos,
                    &table.app.context,
                    &table.app.draft_sessions,
                    &table.app.tournament_hosting,
                    &table.app.connections,
                    &table.app.game_spectators,
                    &table.app.draft_spectators,
                    &table.app.lobby_subscribers,
                )
                .await;

                let restored_payment_id = session_read(&table, |session| {
                    session.state.say_payment.as_deref().map(|p| p.id)
                })
                .await;
                // The restore boundary rekeys the payment, so a frame delayed
                // from before the restart can never be taken for this one.
                assert!(
                    restored_payment_id.is_some() && restored_payment_id != Some(payment_id),
                    "reach guard: the rekeyed payment is live for its payer: {restored_payment_id:?}"
                );

                // Only the opponent returns; the payer stays away. The lapse
                // is read from the session: on a loaded runner the deadline
                // can pass before this reconnect, whose bootstrap is
                // `GameStarted`, so no `StateUpdate` would ever report it.
                let _p1 = table.connect(P1).await;
                let outcome = tokio::time::timeout(Duration::from_secs(10), async {
                    while session_read(&table, |session| session.state.say_payment.is_some()).await
                    {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                })
                .await;
                let state = session_read(&table, |session| session.state.clone()).await;
                table.server.abort();
                outcome.expect("the restored payment never lapsed");
                assert!(state.say_payment.is_none());
                assert!(
                    !matches!(
                        state.waiting_for,
                        engine::types::game_state::WaitingFor::UnlessPayment { .. }
                    ),
                    "the lapse closed the payment: {:?}",
                    state.waiting_for
                );
                assert!(
                    !state
                        .battlefield
                        .iter()
                        .any(|id| state.objects[id].name == "Toy Boat"),
                    "an unpaid cumulative upkeep sacrifices Toy Boat"
                );
            });
        }

        /// The payer's window closes while a takeback vote is pending, so the
        /// server's expiry report is refused. Declining the vote leaves the
        /// payment live; the server re-arms its own lapse, so the payment
        /// lapses with no further report from any client.
        #[test]
        fn a_declined_takeback_vote_rearms_a_refused_say_phrase_expiry() {
            run_async_test(|| async {
                let table = NativeTable::duel().await;
                let (state, payment_id) = toy_boat_state(None);
                install(&table, state, &[]).await;
                let mut p0 = table.connect(P0).await;
                let mut p1 = table.connect(P1).await;
                // Hold the server's lapse until the vote is pending, however long
                // a loaded runner takes to open it.
                let (reached, release) = gate_say_expiry_drain(&table.key.game_code);
                let outcome = tokio::time::timeout(Duration::from_secs(15), async {
                    // The first of two sayings opens the window between them.
                    let first = GameAction::SayPhrase {
                        payment: payment_id,
                        seq: 1,
                        at_ms: 0,
                        report: engine::types::un_actions::SayPhraseReport::Saying,
                    };
                    send_command_frame(&mut p0, &first, 1).await;
                    completion(&mut p0, 1).await;

                    request_takeback(&mut p0).await;
                    assert_requested(&mut p1, P0).await;
                    reached.notified().await;
                    ungate_say_expiry_drain(&table.key.game_code);
                    release.notify_one();
                    // The refused lapse retires its owner and leaves the payment live.
                    while session_read(&table, |s| s.active_say_expiry_claim.is_some()).await {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    assert!(
                        session_read(&table, |s| s.state.say_payment.is_some()).await,
                        "the pending vote refused the lapse"
                    );
                    send_test_message(
                        &mut p1,
                        &ClientMessage::RespondTakeback { approve: false },
                        false,
                    )
                    .await;
                    loop {
                        let update = until_type(&mut p1, "StateUpdate").await;
                        if update["data"]["state"]["say_payment"].is_null() {
                            break;
                        }
                    }
                })
                .await;
                ungate_say_expiry_drain(&table.key.game_code);
                let state = session_read(&table, |session| session.state.clone()).await;
                table.server.abort();
                outcome.expect("the payment never lapsed after the vote was declined");
                assert!(state.say_payment.is_none());
                assert!(
                    !state
                        .battlefield
                        .iter()
                        .any(|id| state.objects[id].name == "Toy Boat"),
                    "an unpaid cumulative upkeep sacrifices Toy Boat"
                );
            });
        }

        #[test]
        fn say_phrase_rejects_genuinely_late_saying() {
            run_async_test(|| async {
                let table = NativeTable::duel().await;
                let now = crate::epoch_ms_at_ingress(std::time::Instant::now());
                let (state, payment_id) = toy_boat_state(Some(now + 30));
                install(&table, state, &[]).await;
                let mut p0 = table.connect(P0).await;
                let _p1 = table.connect(P1).await;
                let target = {
                    let mut session =
                        crate::lock_session(&table.app.sessions, &table.key.game_code)
                            .await
                            .unwrap();
                    crate::claim_say_phrase_expiry(&mut session)
                };
                crate::schedule_say_phrase_expiry(
                    target,
                    &table.app.context.game_executor,
                    &table.app.sessions,
                    &table.app.db,
                    &table.app.draft_sessions,
                    &table.app.lobby,
                    &table.app.tournament_hosting,
                    &table.app.connections,
                    &table.app.game_db,
                    &table.app.game_spectators,
                    &table.key.game_code,
                    &table.app.draft_spectators,
                    &table.app.lobby_subscribers,
                    &table.app.combos,
                );
                let outcome = tokio::time::timeout(Duration::from_secs(10), async {
                    let _ = until_type(&mut p0, "StateUpdate").await;
                    let late_action = GameAction::SayPhrase {
                        payment: payment_id,
                        seq: 1,
                        at_ms: 0,
                        report: engine::types::un_actions::SayPhraseReport::Saying,
                    };
                    send_command_frame(&mut p0, &late_action, 10).await;
                    let reply = receive_command_frame(&mut p0).await;
                    assert!(
                        reply["type"] == "ActionRejected" || reply["type"] == "ActionFailed",
                        "late saying must be rejected: {reply}"
                    );
                })
                .await;
                table.server.abort();
                outcome.expect("expected rejection for late saying");
            });
        }

        /// Ends the live payment's window now, and claims its expiry. Called once a
        /// saying's frame is held at decode, its arrival already stamped, so the
        /// saying is in time however long a loaded runner took to seat the table.
        async fn claim_expiry_due_now(table: &NativeTable) -> Option<crate::SayPhraseExpiryClaim> {
            let mut session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                .await
                .unwrap();
            // The stamp's clock and age are each rounded to a millisecond, so it can
            // read one later than the instant the frame arrived.
            let due = crate::epoch_ms_at_ingress(std::time::Instant::now()) + 1;
            session.state.say_payment.as_mut().unwrap().deadline_ms = Some(due);
            crate::claim_say_phrase_expiry(&mut session)
        }

        /// Reads the saying's own publication: the accepted saying opens a real
        /// one-second window, which can lapse before a loaded runner reads the session.
        fn assert_first_saying_accepted(completion: &serde_json::Value) {
            assert_eq!(
                completion["data"]["state"]["say_payment"]["said"], 1,
                "the first saying was accepted: {completion}"
            );
        }

        #[test]
        fn say_phrase_drains_queued_saying_before_expiry() {
            run_async_test(|| async {
                let table = NativeTable::duel().await;
                let (state, payment_id) = toy_boat_state(None);
                install(&table, state, &[]).await;
                let mut p0 = table.connect(P0).await;
                let saying_action = GameAction::SayPhrase {
                    payment: payment_id,
                    seq: 1,
                    at_ms: 0,
                    report: engine::types::un_actions::SayPhraseReport::Saying,
                };
                let decode_gate = table
                    .app
                    .context
                    .socket_hooks
                    .arm_resync(crate::socket_test_hooks::ResyncPoint::Decode);
                send_command_frame(&mut p0, &saying_action, 42).await;
                decode_gate.entered.notified().await;
                let target = claim_expiry_due_now(&table).await;
                crate::schedule_say_phrase_expiry(
                    target,
                    &table.app.context.game_executor,
                    &table.app.sessions,
                    &table.app.db,
                    &table.app.draft_sessions,
                    &table.app.lobby,
                    &table.app.tournament_hosting,
                    &table.app.connections,
                    &table.app.game_db,
                    &table.app.game_spectators,
                    &table.key.game_code,
                    &table.app.draft_spectators,
                    &table.app.lobby_subscribers,
                    &table.app.combos,
                );
                decode_gate.release.notify_one();
                let outcome = tokio::time::timeout(Duration::from_secs(10), async {
                    let comp = completion(&mut p0, 42).await;
                    assert_first_saying_accepted(&comp);
                })
                .await;
                table.server.abort();
                outcome.expect("timely saying was not completed");
            });
        }

        #[test]
        fn say_phrase_parks_timely_frame_before_decode_while_deadline_elapses() {
            run_async_test(|| async {
                let table = NativeTable::duel().await;
                let (state, payment_id) = toy_boat_state(None);
                install(&table, state, &[]).await;
                let mut p0 = table.connect(P0).await;
                let saying_action = GameAction::SayPhrase {
                    payment: payment_id,
                    seq: 1,
                    at_ms: 0,
                    report: engine::types::un_actions::SayPhraseReport::Saying,
                };
                let decode_gate = table
                    .app
                    .context
                    .socket_hooks
                    .arm_resync(crate::socket_test_hooks::ResyncPoint::Decode);
                send_command_frame(&mut p0, &saying_action, 42).await;
                decode_gate.entered.notified().await;
                let target = claim_expiry_due_now(&table).await;
                crate::schedule_say_phrase_expiry(
                    target,
                    &table.app.context.game_executor,
                    &table.app.sessions,
                    &table.app.db,
                    &table.app.draft_sessions,
                    &table.app.lobby,
                    &table.app.tournament_hosting,
                    &table.app.connections,
                    &table.app.game_db,
                    &table.app.game_spectators,
                    &table.key.game_code,
                    &table.app.draft_spectators,
                    &table.app.lobby_subscribers,
                    &table.app.combos,
                );

                tokio::time::sleep(Duration::from_millis(300)).await;
                decode_gate.release.notify_one();

                let outcome = tokio::time::timeout(Duration::from_secs(10), async {
                    let comp = completion(&mut p0, 42).await;
                    assert_first_saying_accepted(&comp);
                })
                .await;
                table.server.abort();
                outcome.expect("timely saying held before decode was processed before expiry");
            });
        }

        async fn request_say_phrase_expiry(
            socket: &mut ClientSocket,
            request_id: u64,
            lapse: Option<u64>,
        ) -> serde_json::Value {
            use futures_util::SinkExt;
            use tokio_tungstenite::tungstenite::Message;
            let request =
                server_core::protocol::ClientMessage::SayPhraseExpiry { request_id, lapse };
            socket
                .send(Message::Text(
                    serde_json::to_string(&request).unwrap().into(),
                ))
                .await
                .unwrap();
            loop {
                let frame = receive_command_frame(socket).await;
                if (frame["type"] == "SayPhraseExpiry" || frame["type"] == "SayPhraseExpiryFailed")
                    && frame["data"]["request_id"] == request_id
                {
                    return frame;
                }
            }
        }

        /// The single-user sidecar answers its native P2P host's bounded expiry
        /// read with the live payment, refuses an early lapse, and applies a
        /// lapse past the deadline under the payer's authority without any seat
        /// (the absent opponent included) being attached by it.
        #[test]
        fn native_host_reads_and_lapses_a_spoken_payment() {
            run_async_test(|| async {
                let table = NativeTable::duel().await;
                // The deadline stays far ahead until the test itself moves it
                // behind the clock, so a slow runner reaching the early lapse
                // late cannot make it a real one.
                let now = crate::epoch_ms_at_ingress(std::time::Instant::now());
                let (state, payment_id) = toy_boat_state(Some(now + 60_000));
                install(&table, state, &[]).await;
                single_user_sidecar(&table).await;
                let mut host = table.connect(P0).await;
                let outcome = tokio::time::timeout(Duration::from_secs(10), async {
                    let read = request_say_phrase_expiry(&mut host, 1, None).await;
                    assert_eq!(read["type"], "SayPhraseExpiry", "{read}");
                    assert_eq!(read["data"]["target"]["payment"], payment_id, "{read}");
                    assert_eq!(read["data"]["target"]["payer"], 0, "{read}");

                    let early = request_say_phrase_expiry(&mut host, 2, Some(payment_id)).await;
                    assert_eq!(
                        early["data"]["target"]["payment"], payment_id,
                        "a lapse before the deadline leaves the payment live: {early}"
                    );

                    let passed = crate::epoch_ms_at_ingress(std::time::Instant::now()) - 1;
                    session_read(&table, move |s| {
                        s.state
                            .say_payment
                            .as_mut()
                            .expect("payment still live")
                            .deadline_ms = Some(passed);
                    })
                    .await;
                    let lapsed = request_say_phrase_expiry(&mut host, 3, Some(payment_id)).await;
                    assert_eq!(lapsed["type"], "SayPhraseExpiry", "{lapsed}");
                    assert!(lapsed["data"]["target"].is_null(), "{lapsed}");
                })
                .await;
                let (state, opponent_routed) = (
                    session_read(&table, |s| s.state.clone()).await,
                    table
                        .app
                        .connections
                        .lock()
                        .await
                        .get(&table.key.game_code)
                        .is_some_and(|seats| seats.contains_key(&P1)),
                );
                table.server.abort();
                outcome.expect("the native expiry authority answered");
                assert!(state.say_payment.is_none(), "the payment lapsed");
                assert!(
                    !state
                        .battlefield
                        .iter()
                        .any(|id| state.objects[id].name == "Toy Boat"),
                    "the unpaid cumulative upkeep sacrificed Toy Boat"
                );
                assert!(!opponent_routed, "the lapse attached no absent seat");
            });
        }

        /// A superseded host socket cannot lapse a payment after replacement during
        /// guest drain, while the current replacement host socket can.
        #[test]
        fn superseded_native_host_cannot_lapse_after_replacement() {
            run_async_test(|| async {
                let table = NativeTable::duel().await;
                let now = crate::epoch_ms_at_ingress(std::time::Instant::now());
                let (state, payment_id) = toy_boat_state(Some(now + 100));
                install(&table, state, &[]).await;
                let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                    .await
                    .unwrap();
                let (lease, ()) = table
                    .app
                    .context
                    .game_executor
                    .with_session(session, |session| {
                        session.set_hosting(server_core::session::HostingMode::SingleUser);
                    })
                    .await;
                drop(lease);

                let mut old_host = table.connect(P0).await;
                tokio::time::sleep(Duration::from_millis(150)).await;

                // Reconnect / replace the host socket
                let mut new_host = table.connect(P0).await;

                let outcome = tokio::time::timeout(Duration::from_secs(10), async {
                    // Stale host attempting to lapse is rejected
                    let stale = request_say_phrase_expiry(&mut old_host, 1, Some(payment_id)).await;
                    assert_eq!(stale["type"], "SayPhraseExpiryFailed", "{stale}");

                    // Current replacement host can lapse
                    let lapsed =
                        request_say_phrase_expiry(&mut new_host, 2, Some(payment_id)).await;
                    assert_eq!(lapsed["type"], "SayPhraseExpiry", "{lapsed}");
                    assert!(lapsed["data"]["target"].is_null(), "{lapsed}");
                })
                .await;

                let state = session_read(&table, |s| s.state.clone()).await;
                table.server.abort();
                outcome.expect(
                    "expiry request on current host succeeded while superseded host failed",
                );
                assert!(state.say_payment.is_none(), "the payment lapsed");
            });
        }

        /// Pause the game's next payer-ingress drain until the returned
        /// `release` is notified; `reached` fires once the drain is waiting.
        fn gate_say_expiry_drain(
            game_code: &str,
        ) -> (
            std::sync::Arc<tokio::sync::Notify>,
            std::sync::Arc<tokio::sync::Notify>,
        ) {
            let reached = std::sync::Arc::new(tokio::sync::Notify::new());
            let release = std::sync::Arc::new(tokio::sync::Notify::new());
            crate::SAY_EXPIRY_DRAIN_GATES.lock().unwrap().push((
                game_code.to_string(),
                reached.clone(),
                release.clone(),
            ));
            (reached, release)
        }

        fn ungate_say_expiry_drain(game_code: &str) {
            crate::SAY_EXPIRY_DRAIN_GATES
                .lock()
                .unwrap()
                .retain(|(code, _, _)| code != game_code);
        }

        async fn single_user_sidecar(table: &NativeTable) {
            let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
                .await
                .unwrap();
            let (lease, ()) = table
                .app
                .context
                .game_executor
                .with_session(session, |session| {
                    session.set_hosting(server_core::session::HostingMode::SingleUser);
                })
                .await;
            drop(lease);
        }

        /// The host socket is replaced while its lapse request is draining the
        /// guest payer's ingress (the session lock released). The superseded
        /// request must not lapse the payment; the replacement host then can.
        #[test]
        fn a_host_replaced_during_the_guest_drain_cannot_lapse() {
            run_async_test(|| async {
                let table = NativeTable::duel().await;
                let now = crate::epoch_ms_at_ingress(std::time::Instant::now());
                let (state, payment_id) = toy_boat_state_for(P1, Some(now.saturating_sub(1)));
                install(&table, state, &[]).await;
                single_user_sidecar(&table).await;
                let mut old_host = table.connect(P0).await;
                let _payer = table.connect(P1).await;
                let (reached, release) = gate_say_expiry_drain(&table.key.game_code);

                let outcome = tokio::time::timeout(Duration::from_secs(10), async {
                    use futures_util::SinkExt;
                    use tokio_tungstenite::tungstenite::Message;
                    let request = server_core::protocol::ClientMessage::SayPhraseExpiry {
                        request_id: 1,
                        lapse: Some(payment_id),
                    };
                    old_host
                        .send(Message::Text(
                            serde_json::to_string(&request).unwrap().into(),
                        ))
                        .await
                        .unwrap();
                    // The old host's request is now draining the guest payer.
                    reached.notified().await;
                    ungate_say_expiry_drain(&table.key.game_code);
                    let mut new_host = table.connect(P0).await;
                    release.notify_one();

                    let stale = loop {
                        let frame = receive_command_frame(&mut old_host).await;
                        if (frame["type"] == "SayPhraseExpiry"
                            || frame["type"] == "SayPhraseExpiryFailed")
                            && frame["data"]["request_id"] == 1
                        {
                            break frame;
                        }
                    };
                    assert_eq!(stale["type"], "SayPhraseExpiryFailed", "{stale}");
                    let live = session_read(&table, |s| s.state.say_payment.clone()).await;
                    assert_eq!(
                        live.map(|payment| payment.id),
                        Some(payment_id),
                        "the superseded host's lapse left the payment live"
                    );

                    // The replacement host lapses the payment. The sidecar's own
                    // publication of that lapse reaches it marked as a saying, which
                    // is what a native host relays to its guests' saying lanes.
                    let request = server_core::protocol::ClientMessage::SayPhraseExpiry {
                        request_id: 2,
                        lapse: Some(payment_id),
                    };
                    new_host
                        .send(Message::Text(
                            serde_json::to_string(&request).unwrap().into(),
                        ))
                        .await
                        .unwrap();
                    let mut publication = None;
                    let lapsed = loop {
                        let frame = receive_command_frame(&mut new_host).await;
                        if frame["type"] == "StateUpdate" || frame["type"] == "StateWithheld" {
                            publication.get_or_insert(frame);
                            continue;
                        }
                        if (frame["type"] == "SayPhraseExpiry"
                            || frame["type"] == "SayPhraseExpiryFailed")
                            && frame["data"]["request_id"] == 2
                        {
                            break frame;
                        }
                    };
                    assert_eq!(lapsed["type"], "SayPhraseExpiry", "{lapsed}");
                    assert!(lapsed["data"]["target"].is_null(), "{lapsed}");
                    let publication = match publication {
                        Some(frame) => frame,
                        None => loop {
                            let frame = receive_command_frame(&mut new_host).await;
                            if frame["type"] == "StateUpdate" || frame["type"] == "StateWithheld" {
                                break frame;
                            }
                        },
                    };
                    assert_eq!(
                        publication["data"]["saying"], true,
                        "the lapse publication carries the sidecar's saying marker: {publication}"
                    );
                })
                .await;
                ungate_say_expiry_drain(&table.key.game_code);
                let state = session_read(&table, |s| s.state.clone()).await;
                table.server.abort();
                outcome.expect("the replacement host owns the lapse");
                assert!(state.say_payment.is_none(), "the payment lapsed");
                assert!(
                    !state
                        .battlefield
                        .iter()
                        .any(|id| state.objects[id].name == "Toy Boat"),
                    "the unpaid cumulative upkeep sacrificed Toy Boat"
                );
            });
        }

        /// An AI-driven payer replies while the host's lapse request drains its seat.
        /// The AI's answer settles the payment on its own — a saying is stamped
        /// when the AI submits it, past the retained deadline, so it is a pause;
        /// a decline is unpaid outright — and the host's lapse, judged after the
        /// drain, finds nothing live and applies nothing twice.
        #[test]
        fn an_ai_reply_during_the_guest_drain_settles_before_the_lapse() {
            run_async_test(|| async {
                let table = NativeTable::duel().await;
                let now = crate::epoch_ms_at_ingress(std::time::Instant::now());
                let (state, payment_id) = toy_boat_state_for(P1, Some(now.saturating_sub(1)));
                // The payer's seat is handed to the AI only inside the drain
                // window, so its reply cannot land before the request drains it.
                install(&table, state, &[]).await;
                single_user_sidecar(&table).await;
                let mut host = table.connect(P0).await;
                let (reached, release) = gate_say_expiry_drain(&table.key.game_code);

                let outcome = tokio::time::timeout(Duration::from_secs(20), async {
                    use futures_util::SinkExt;
                    use tokio_tungstenite::tungstenite::Message;
                    let request = server_core::protocol::ClientMessage::SayPhraseExpiry {
                        request_id: 1,
                        lapse: Some(payment_id),
                    };
                    host.send(Message::Text(
                        serde_json::to_string(&request).unwrap().into(),
                    ))
                    .await
                    .unwrap();
                    reached.notified().await;
                    ungate_say_expiry_drain(&table.key.game_code);

                    // The AI seat answers its prompt through the server's driver.
                    let ai_outcome = session_read(&table, |session| {
                        enable_ai(session, [P1]);
                        let outcome = session.run_ai();
                        (format!("{outcome:?}"), session.state.say_payment.clone())
                    })
                    .await;
                    assert!(
                        ai_outcome.1.is_none(),
                        "the AI's reply settled its payment: {}",
                        ai_outcome.0
                    );
                    release.notify_one();

                    let answer = loop {
                        let frame = receive_command_frame(&mut host).await;
                        if (frame["type"] == "SayPhraseExpiry"
                            || frame["type"] == "SayPhraseExpiryFailed")
                            && frame["data"]["request_id"] == 1
                        {
                            break frame;
                        }
                    };
                    assert_eq!(answer["type"], "SayPhraseExpiry", "{answer}");
                    assert!(answer["data"]["target"].is_null(), "{answer}");
                })
                .await;
                ungate_say_expiry_drain(&table.key.game_code);
                let state = session_read(&table, |s| s.state.clone()).await;
                table.server.abort();
                outcome.expect("the AI reply and the host's lapse both settled");
                assert!(state.say_payment.is_none());
                assert!(
                    !state
                        .battlefield
                        .iter()
                        .any(|id| state.objects[id].name == "Toy Boat"),
                    "a saying after the retained deadline, or a decline, leaves the cost unpaid"
                );
                assert!(
                    state
                        .players
                        .iter()
                        .find(|player| player.id == P1)
                        .is_some_and(|player| player
                            .graveyard
                            .iter()
                            .filter(|id| state.objects[id].name == "Toy Boat")
                            .count()
                            == 1),
                    "Toy Boat was sacrificed exactly once"
                );
            });
        }

        /// A shared server times spoken payments itself; and only the host seat
        /// of a single-user sidecar is its native expiry authority.
        #[test]
        fn native_expiry_authority_is_host_and_single_user_only() {
            run_async_test(|| async {
                let table = NativeTable::duel().await;
                let now = crate::epoch_ms_at_ingress(std::time::Instant::now());
                let (state, payment_id) = toy_boat_state(Some(now + 60_000));
                install(&table, state, &[]).await;
                let mut host = table.connect(P0).await;
                let mut guest = table.connect(P1).await;
                let outcome = tokio::time::timeout(Duration::from_secs(10), async {
                    let shared = request_say_phrase_expiry(&mut host, 1, Some(payment_id)).await;
                    assert_eq!(shared["type"], "SayPhraseExpiryFailed", "{shared}");
                    let not_host = request_say_phrase_expiry(&mut guest, 2, None).await;
                    assert_eq!(not_host["type"], "SayPhraseExpiryFailed", "{not_host}");
                })
                .await;
                let payment = session_read(&table, |s| s.state.say_payment.clone()).await;
                table.server.abort();
                outcome.expect("refusals arrived");
                assert!(payment.is_some(), "a refused request lapsed nothing");
            });
        }

        /// One live payment has one expiry owner: repeated scheduling claims
        /// nothing more, and a task whose payment was rekeyed retires without
        /// draining. Exactly one payer-ingress drain is observed per lapse.
        #[test]
        fn say_phrase_expiry_has_one_owner_across_rekey_and_rescheduling() {
            run_async_test(|| async {
                let table = NativeTable::duel().await;
                let now = crate::epoch_ms_at_ingress(std::time::Instant::now());
                let (state, payment_id) = toy_boat_state(Some(now + 150));
                install(&table, state, &[]).await;
                let _p0 = table.connect(P0).await;
                let schedule = |claim| {
                    crate::schedule_say_phrase_expiry(
                        claim,
                        &table.app.context.game_executor,
                        &table.app.sessions,
                        &table.app.db,
                        &table.app.draft_sessions,
                        &table.app.lobby,
                        &table.app.tournament_hosting,
                        &table.app.connections,
                        &table.app.game_db,
                        &table.app.game_spectators,
                        &table.key.game_code,
                        &table.app.draft_spectators,
                        &table.app.lobby_subscribers,
                        &table.app.combos,
                    )
                };
                // One lock hold spans the first claim and the rekey, so the first
                // owner cannot lapse its payment before it is rekeyed.
                let rekeyed = payment_id + 100;
                let rekey_claim = {
                    let mut session =
                        crate::lock_session(&table.app.sessions, &table.key.game_code)
                            .await
                            .unwrap();
                    let claims = (0..5)
                        .map(|_| crate::claim_say_phrase_expiry(&mut session))
                        .collect::<Vec<_>>();
                    assert!(claims[0].is_some(), "the live payment is claimed once");
                    assert!(
                        claims[1..].iter().all(Option::is_none),
                        "an owned payment admits no second task: {claims:?}"
                    );
                    for claim in claims {
                        schedule(claim);
                    }

                    session
                        .state
                        .say_payment
                        .as_mut()
                        .expect("the payment is live")
                        .id = rekeyed;
                    let first = crate::claim_say_phrase_expiry(&mut session);
                    let again = crate::claim_say_phrase_expiry(&mut session);
                    assert!(again.is_none(), "the rekeyed payment has one owner");
                    first
                };
                assert_eq!(
                    rekey_claim.as_ref().map(|claim| claim.payment_id),
                    Some(rekeyed)
                );
                schedule(rekey_claim);

                let outcome = tokio::time::timeout(Duration::from_secs(10), async {
                    loop {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        let (payment, owner) = session_read(&table, |s| {
                            (s.state.say_payment.clone(), s.active_say_expiry_claim)
                        })
                        .await;
                        if payment.is_none() && owner.is_none() {
                            break;
                        }
                    }
                })
                .await;
                // Let the retired owner of the old payment finish its check.
                tokio::time::sleep(Duration::from_millis(250)).await;
                table.server.abort();
                outcome.expect("the rekeyed payment lapsed and its owner retired");
                let drains: Vec<u64> = crate::SAY_EXPIRY_DRAINS
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(code, _)| *code == table.key.game_code)
                    .map(|(_, payment)| *payment)
                    .collect();
                assert_eq!(
                    drains,
                    vec![rekeyed],
                    "only the live payment's owner drained, once"
                );
            });
        }

        /// A SingleUser sidecar honors the trusted WebRTC ingress timestamp on an
        /// interaction submission, so a timely second saying waiting behind delivery
        /// is accepted even when the loopback socket receives it after the deadline.
        /// A genuinely late interaction submission is rejected.
        #[test]
        fn single_user_sidecar_honors_ingress_timestamp_on_interaction_submission() {
            run_async_test(|| async {
                use engine::game::interaction::bind_interaction_authority;
                use engine::types::interaction::{
                    InteractionResponse, InteractionSessionId, InteractionSubmission,
                };
                use futures_util::SinkExt;
                use tokio_tungstenite::tungstenite::Message;

                let table = NativeTable::duel().await;
                let now = crate::epoch_ms_at_ingress(std::time::Instant::now());
                let (mut state, _payment_id) = toy_boat_state(Some(now + 200));
                bind_interaction_authority(
                    &mut state,
                    InteractionSessionId("say-prompt".to_string()),
                )
                .unwrap();
                install(&table, state.clone(), &[]).await;
                single_user_sidecar(&table).await;
                let mut p0 = table.connect(P0).await;

                let filtered = engine::game::filter_state_for_viewer(&state, P0);
                let view =
                    engine::game::interaction::derive_viewer_interaction(&state, &filtered, P0);
                let opp = view
                    .opportunities
                    .first()
                    .expect("an interaction opportunity is live");
                let engine::types::interaction::InteractionOpportunityResponse::ExactChoices {
                    choices,
                } = &opp.response
                else {
                    panic!("expected exact choices");
                };
                let saying_choice = choices
                    .iter()
                    .find(|choice| {
                        let submission = InteractionSubmission {
                            interaction_id: opp.interaction_id.clone(),
                            response: InteractionResponse::Choose {
                                choice_id: choice.id.clone(),
                            },
                        };
                        matches!(
                            engine::game::interaction::resolve_interaction_response(
                                &state,
                                P0,
                                &submission
                            ),
                            Ok(GameAction::SayPhrase { .. })
                        )
                    })
                    .expect("a saying choice is projected");
                let submission = InteractionSubmission {
                    interaction_id: opp.interaction_id.clone(),
                    response: InteractionResponse::Choose {
                        choice_id: saying_choice.id.clone(),
                    },
                };

                let outcome = tokio::time::timeout(Duration::from_secs(10), async {
                    // Sleep past the deadline so loopback receipt is wall-clock late.
                    tokio::time::sleep(Duration::from_millis(250)).await;

                    // But the trusted ingress timestamp is timely (before deadline).
                    let timely_ingress = now + 50;
                    let timely_frame = serde_json::json!({
                        "type": "Interaction",
                        "command_id": 1,
                        "data": {
                            "submission": submission,
                            "at_ms": timely_ingress,
                        },
                    });
                    p0.send(Message::Text(timely_frame.to_string().into()))
                        .await
                        .unwrap();

                    let comp = completion(&mut p0, 1).await;
                    assert_eq!(comp["command_id"], 1);

                    let state_after = session_read(&table, |s| s.state.clone()).await;
                    let say_payment = state_after
                        .say_payment
                        .as_ref()
                        .expect("payment progressed");
                    assert_eq!(say_payment.said, 1);
                    assert_eq!(say_payment.last_said_ms, Some(timely_ingress));
                })
                .await;
                table.server.abort();
                outcome.expect("timely interaction submission with at_ms was accepted");

                // Now test genuinely late interaction in a fresh game
                let table_late = NativeTable::duel().await;
                let now_late = crate::epoch_ms_at_ingress(std::time::Instant::now());
                let (mut state_late, _payment_id_late) = toy_boat_state(Some(now_late + 200));
                bind_interaction_authority(
                    &mut state_late,
                    InteractionSessionId("say-prompt-late".to_string()),
                )
                .unwrap();
                install(&table_late, state_late.clone(), &[]).await;
                single_user_sidecar(&table_late).await;
                let mut p0_late = table_late.connect(P0).await;

                let filtered_late = engine::game::filter_state_for_viewer(&state_late, P0);
                let view_late = engine::game::interaction::derive_viewer_interaction(
                    &state_late,
                    &filtered_late,
                    P0,
                );
                let opp_late = view_late.opportunities.first().expect("opportunity");
                let engine::types::interaction::InteractionOpportunityResponse::ExactChoices {
                    choices: choices_late,
                } = &opp_late.response
                else {
                    panic!("choices");
                };
                let saying_choice_late = choices_late
                    .iter()
                    .find(|choice| {
                        let submission = InteractionSubmission {
                            interaction_id: opp_late.interaction_id.clone(),
                            response: InteractionResponse::Choose {
                                choice_id: choice.id.clone(),
                            },
                        };
                        matches!(
                            engine::game::interaction::resolve_interaction_response(
                                &state_late,
                                P0,
                                &submission
                            ),
                            Ok(GameAction::SayPhrase { .. })
                        )
                    })
                    .expect("saying choice");
                let submission_late = InteractionSubmission {
                    interaction_id: opp_late.interaction_id.clone(),
                    response: InteractionResponse::Choose {
                        choice_id: saying_choice_late.id.clone(),
                    },
                };

                let outcome_late = tokio::time::timeout(Duration::from_secs(10), async {
                    // Late ingress timestamp (past deadline).
                    let late_ingress = now_late + 250;
                    let late_frame = serde_json::json!({
                        "type": "Interaction",
                        "command_id": 2,
                        "data": {
                            "submission": submission_late,
                            "at_ms": late_ingress,
                        },
                    });
                    p0_late
                        .send(Message::Text(late_frame.to_string().into()))
                        .await
                        .unwrap();

                    let comp = completion(&mut p0_late, 2).await;
                    assert_eq!(comp["command_id"], 2);

                    let state_late_after = session_read(&table_late, |s| s.state.clone()).await;
                    assert!(state_late_after.say_payment.is_none(), "payment closed");
                    assert!(
                        !state_late_after
                            .battlefield
                            .iter()
                            .any(|id| state_late_after.objects[id].name == "Toy Boat"),
                        "late interaction judged at ingress caused Toy Boat to be sacrificed"
                    );
                })
                .await;
                table_late.server.abort();
                outcome_late.expect("late interaction was processed and lapsed");
            });
        }

        /// An early client `Expiry` report while the server timer is armed leaves
        /// the payment live and does NOT release the timer's internal claim.
        /// When the timer's deadline passes, the original timer task drains ingress
        /// and lapses the payment once.
        #[test]
        fn say_phrase_early_client_report_does_not_release_armed_timer() {
            run_async_test(|| async {
                let table = NativeTable::duel().await;
                let now = crate::epoch_ms_at_ingress(std::time::Instant::now());
                // The deadline stays far ahead until the test itself moves it behind
                // the clock, so the report is early on a loaded runner too.
                let (state, payment_id) = toy_boat_state(Some(now + 60_000));
                install(&table, state, &[]).await;
                let mut p0 = table.connect(P0).await;
                let schedule = |claim| {
                    crate::schedule_say_phrase_expiry(
                        claim,
                        &table.app.context.game_executor,
                        &table.app.sessions,
                        &table.app.db,
                        &table.app.draft_sessions,
                        &table.app.lobby,
                        &table.app.tournament_hosting,
                        &table.app.connections,
                        &table.app.game_db,
                        &table.app.game_spectators,
                        &table.key.game_code,
                        &table.app.draft_spectators,
                        &table.app.lobby_subscribers,
                        &table.app.combos,
                    )
                };
                // The timer wakes at once and is held in its drain, still the owner.
                let (reached, release) = gate_say_expiry_drain(&table.key.game_code);
                let claim = {
                    let mut session =
                        crate::lock_session(&table.app.sessions, &table.key.game_code)
                            .await
                            .unwrap();
                    crate::claim_say_phrase_expiry(&mut session)
                };
                let mut claim = claim.expect("the live payment is claimed");
                claim.deadline_ms = now;
                schedule(Some(claim));
                reached.notified().await;

                let original_claim = session_read(&table, |s| s.active_say_expiry_claim)
                    .await
                    .expect("active expiry claim is armed");

                // Send an early client Expiry report before the deadline has elapsed.
                let early_expiry = GameAction::SayPhrase {
                    payment: payment_id,
                    seq: 0,
                    at_ms: now,
                    report: engine::types::un_actions::SayPhraseReport::Expiry,
                };
                send_command_frame(&mut p0, &early_expiry, 101).await;
                let comp = completion(&mut p0, 101).await;
                assert_eq!(comp["command_id"], 101);

                // Verify the payment is STILL live and the original claim is STILL held by the server timer.
                let (still_armed, current_claim) = session_read(&table, |s| {
                    (s.state.say_payment.is_some(), s.active_say_expiry_claim)
                })
                .await;
                assert!(still_armed, "early expiry report left the payment live");
                assert_eq!(
                    current_claim,
                    Some(original_claim),
                    "the original expiry claim survived the early client report"
                );

                // An attempt to claim again must fail (None) while the original timer owns it.
                let duplicate_claim = {
                    let mut session =
                        crate::lock_session(&table.app.sessions, &table.key.game_code)
                            .await
                            .unwrap();
                    crate::claim_say_phrase_expiry(&mut session)
                };
                assert!(duplicate_claim.is_none(), "duplicate claim rejected");

                // The deadline passes: the original timer lapses the payment.
                let passed = crate::epoch_ms_at_ingress(std::time::Instant::now()) - 1;
                session_read(&table, move |s| {
                    s.state
                        .say_payment
                        .as_mut()
                        .expect("payment still live")
                        .deadline_ms = Some(passed);
                })
                .await;
                ungate_say_expiry_drain(&table.key.game_code);
                release.notify_one();
                let outcome = tokio::time::timeout(Duration::from_secs(10), async {
                    loop {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        let (payment, owner) = session_read(&table, |s| {
                            (s.state.say_payment.clone(), s.active_say_expiry_claim)
                        })
                        .await;
                        if payment.is_none() && owner.is_none() {
                            break;
                        }
                    }
                })
                .await;
                table.server.abort();
                outcome.expect("the original timer lapsed the payment and retired");

                let drains: Vec<u64> = crate::SAY_EXPIRY_DRAINS
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(code, _)| *code == table.key.game_code)
                    .map(|(_, payment)| *payment)
                    .collect();
                assert_eq!(
                    drains,
                    vec![payment_id],
                    "exactly one ingress drain occurred for the live payment"
                );
            });
        }

        /// Under turn control (CR 724.5 / Mindslaver), the controlling seat is the
        /// authorized submitter for the semantic payer. When the controller submits
        /// the first of two required sayings and then stops, authoritative expiry
        /// resolves the submitter under the session lease, drains the controlling seat's
        /// ingress, and submits the lapse under the controlling seat's token/authority
        /// while Toy Boat is sacrificed for the semantic payer.
        #[test]
        fn say_phrase_expiry_resolves_submitter_under_turn_control() {
            run_async_test(|| async {
                let table = NativeTable::duel().await;
                let (mut state, payment_id) = toy_boat_state(None);
                // P1 controls P0 during P0's turn
                state.active_full_turn_control =
                    Some(engine::types::game_state::ActivePlayerControl {
                        controller: P1,
                        timestamp: 1,
                    });
                state.turn_decision_controller = Some(P1);
                state.turn_decision_control_timestamp = Some(1);

                install(&table, state, &[]).await;
                let mut p1 = table.connect(P1).await;

                // P1 (the controller) submits the first saying, held at decode with
                // its arrival stamped until the expiry timer is armed.
                let saying_action = GameAction::SayPhrase {
                    payment: payment_id,
                    seq: 1,
                    at_ms: 0,
                    report: engine::types::un_actions::SayPhraseReport::Saying,
                };
                let decode_gate = table
                    .app
                    .context
                    .socket_hooks
                    .arm_resync(crate::socket_test_hooks::ResyncPoint::Decode);
                send_command_frame(&mut p1, &saying_action, 50).await;
                decode_gate.entered.notified().await;
                let claim = claim_expiry_due_now(&table).await;

                // Verify authorized submitter is P1 while semantic payer is P0
                assert_eq!(
                    claim.as_ref().map(|claim| claim.payer),
                    Some(P0),
                    "semantic payer is P0"
                );
                let submitter = session_read(&table, |s| {
                    crate::live_say_phrase_submitter(s, P0).map(|(submitter, _)| submitter)
                })
                .await;
                assert_eq!(submitter, Some(P1), "authorized submitter is P1");

                crate::schedule_say_phrase_expiry(
                    claim,
                    &table.app.context.game_executor,
                    &table.app.sessions,
                    &table.app.db,
                    &table.app.draft_sessions,
                    &table.app.lobby,
                    &table.app.tournament_hosting,
                    &table.app.connections,
                    &table.app.game_db,
                    &table.app.game_spectators,
                    &table.key.game_code,
                    &table.app.draft_spectators,
                    &table.app.lobby_subscribers,
                    &table.app.combos,
                );

                decode_gate.release.notify_one();
                let comp = completion(&mut p1, 50).await;
                assert_first_saying_accepted(&comp);

                // P1 stops. Wait for the authoritative expiry timer for the 2nd saying to lapse the payment.
                let outcome = tokio::time::timeout(Duration::from_secs(10), async {
                    loop {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        let (payment, owner) = session_read(&table, |s| {
                            (s.state.say_payment.clone(), s.active_say_expiry_claim)
                        })
                        .await;
                        if payment.is_none() && owner.is_none() {
                            break;
                        }
                    }
                })
                .await;
                table.server.abort();
                outcome.expect("expiry timer resolved and lapsed under turn control");

                // Verify Toy Boat was sacrificed to the graveyard of payer P0
                let toy_boat_sacrificed = session_read(&table, |s| {
                    s.state.objects.values().any(|o| {
                        o.name == "Toy Boat"
                            && o.controller == P0
                            && o.zone == engine::types::zones::Zone::Graveyard
                    })
                })
                .await;
                assert!(
                    toy_boat_sacrificed,
                    "Toy Boat was sacrificed on upkeep timeout under turn control"
                );
            });
        }
    }
}

#[test]
fn pt_publication_keeps_rules_through_native_frames() {
    run_async_test(|| async {
        // Giant Growth: "Target creature gets +3/+3 until end of turn."
        // Grizzly Bears is textless; these controlled frames stress publication, not casting.
        let table = NativeTable::new().await;
        let mut peers = Vec::new();
        for seat in 0..4 {
            peers.push(codec_seat(&table, PlayerId(seat), seat % 2 == 1).await);
        }
        peers.push(codec_spectator(&table, true).await);
        for peer in &mut peers {
            peer.fence(true).await;
        }
        let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
            .await
            .unwrap();
        let mut publisher = super::StateUpdatePublisher::capture(
            &table.app.connections,
            Some(&table.app.game_spectators),
            table.key.clone(),
            session.player_count,
            session.state.eliminated_players.clone(),
            session.rewind_options(),
        )
        .await;
        let (lease, publisher) = table.app.context.game_executor.with_session(session, move |session| {
            let cap = server_core::game_state_snapshot_wire_guard::MAX_SNAPSHOT_EVENTS;
            let mut events: Vec<_> = (1..cap).map(|n| engine::types::events::GameEvent::TurnStarted {
                player_id: PlayerId(0), turn_number: n as u32,
            }).collect();
            events.extend((1..=8).map(|id| serde_json::from_value::<engine::types::events::GameEvent>(serde_json::json!({
                "type":"PowerToughnessChanged","data":{"object_id":id,"incarnation":0,
                "kind":"BoundaryPresentation","power":5,"toughness":5,"power_delta":3,"toughness_delta":3}
            })).unwrap()));
            let source = super::StateUpdateSource {
                revision: session.state_revision, state: &session.state, events: events.as_slice().into(),
                log_entries: &[], decision: None, saying: false,
            }.guarded("PTNATIVE").unwrap();
            publisher.publish(&source);
            publisher
        }).await;
        publisher.finish(&table.app.context.game_executor).await;
        drop(lease);
        for (index, peer) in peers.iter_mut().enumerate() {
            let delivered = peer.state().await;
            assert_projection(
                &delivered.value,
                &table.key,
                if index < 4 {
                    PlayerId(index as u8)
                } else {
                    crate::SPECTATOR_PLAYER_ID
                },
            );
            let events = delivered.value["data"]["events"].as_array().unwrap();
            let cap = server_core::game_state_snapshot_wire_guard::MAX_SNAPSHOT_EVENTS;
            let turns: Vec<_> = events
                .iter()
                .filter(|e| e["type"] == "TurnStarted")
                .map(|e| e["data"]["turn_number"].as_u64().unwrap())
                .collect();
            assert_eq!(turns, (1..cap as u64).collect::<Vec<_>>());
            assert_eq!(events.len(), cap);
            assert_eq!(events.last().unwrap()["data"]["object_id"], 8);
            assert_eq!(
                events.last().unwrap()["data"]["kind"],
                "BoundaryPresentation"
            );
            assert_eq!(events.last().unwrap()["data"]["incarnation"], 0);
        }
        // The same captured native publication also carries a real public Growth resolution.
        let session = crate::lock_session(&table.app.sessions, &table.key.game_code)
            .await
            .unwrap();
        let mut publisher = super::StateUpdatePublisher::capture(
            &table.app.connections,
            Some(&table.app.game_spectators),
            table.key.clone(),
            session.player_count,
            session.state.eliminated_players.clone(),
            session.rewind_options(),
        )
        .await;
        let (lease, (publisher, bear, revision)) = table
            .app
            .context
            .game_executor
            .with_session(session, move |session| {
                use engine::game::scenario::{GameScenario, P0};
                use engine::game::scenario_db::GameScenarioDbExt;
                use engine::types::{mana::ManaColor, phase::Phase, zones::Zone};
                let db =
                    engine::database::card_db::CardDatabase::from_integration_fixture().unwrap();
                let mut scenario = GameScenario::new_n_player(4, 42);
                scenario.at_phase(Phase::PreCombatMain);
                let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, &db);
                let growth = scenario.add_real_card(P0, "Giant Growth", Zone::Hand, &db);
                scenario.add_basic_land(P0, ManaColor::Green);
                let mut runner = scenario.build();
                runner.cast(growth).target_object(bear).commit();
                let mut events = Vec::new();
                let mut logs = Vec::new();
                for seat in 0..4 {
                    let result = engine::game::engine::apply(
                        runner.state_mut(),
                        PlayerId(seat),
                        GameAction::PassPriority,
                    )
                    .unwrap();
                    events.extend(result.events);
                    logs.extend(result.log_entries);
                }
                assert_eq!(
                    runner.state().objects[&bear].power(Reader::Outside),
                    Some(5)
                );
                session.state = runner.state().clone();
                session.state_revision += 1;
                let source = super::StateUpdateSource {
                    revision: session.state_revision,
                    state: &session.state,
                    events: events.as_slice().into(),
                    log_entries: &logs,
                    decision: None,
                    saying: false,
                }
                .guarded("PTGROWTH")
                .unwrap();
                publisher.publish(&source);
                (publisher, bear, session.state_revision)
            })
            .await;
        publisher.finish(&table.app.context.game_executor).await;
        drop(lease);
        for peer in &mut peers {
            let reply = peer.state().await;
            assert_eq!(reply.value["data"]["state_revision"], revision);
            let events = reply.value["data"]["events"].as_array().unwrap();
            let glows: Vec<_> = events
                .iter()
                .filter(|e| e["data"]["kind"] == "BoundaryPresentation")
                .collect();
            assert_eq!(glows.len(), 1);
            assert_eq!(
                glows[0]["data"]["object_id"],
                serde_json::to_value(bear).unwrap()
            );
            assert_eq!(glows[0]["data"]["power_delta"], 3);
            assert_eq!(
                reply.value["data"]["state"]["objects"][bear.0.to_string()]["power"],
                5
            );
        }
        table.server.abort();
    });
}

/// Opens a new socket for `player` and returns the `GameStarted` frame that answers their
/// reconnect.
async fn reconnect_frame(table: &NativeTable, player: PlayerId) -> serde_json::Value {
    let mut socket = connect_and_hello(table.url.clone()).await;
    send_test_message(
        &mut socket,
        &ClientMessage::Reconnect {
            game_code: table.key.game_code.clone(),
            player_token: table.tokens[usize::from(player.0)].clone(),
            full_key: table.key.clone(),
        },
        false,
    )
    .await;
    loop {
        let frame = receive_command_frame(&mut socket).await;
        match frame["type"].as_str() {
            Some("GameStarted") => return frame,
            Some("Error") => panic!("{player:?} was refused: {frame}"),
            _ => {}
        }
    }
}

/// CR 800.4a: the cards of a player who left are out of the game. Whoever reconnects afterwards
/// is sent the whole state again, and it must not name the leaver's hand or library (CR 402.3,
/// CR 401.2). The leaver still reads their own cards.
#[test]
fn reconnecting_after_a_concession_does_not_reveal_the_leavers_hidden_cards() {
    run_async_test(|| async {
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::types::phase::Phase;
        use engine::types::zones::Zone;

        let db = engine::database::card_db::CardDatabase::from_integration_fixture().unwrap();
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        for (name, zone) in [
            ("Shivan Dragon", Zone::Hand),
            ("Serra Angel", Zone::Library),
            ("Craw Wurm", Zone::Graveyard),
        ] {
            scenario.add_real_card(P1, name, zone, &db);
        }
        let state = scenario.build().state().clone();
        let table = NativeTable::with_player_count(GameExecutor::new(NonZeroUsize::MIN), 3).await;
        let outcome = tokio::time::timeout(Duration::from_secs(60), async {
            let mut remaining = table.connect(P0).await;
            let mut leaver = table.connect(P1).await;
            oversized_publication::install(&table, state, &[]).await;
            send_test_message(&mut leaver, &ClientMessage::Concede, false).await;
            let live_update = loop {
                let frame = receive_command_frame(&mut remaining).await;
                match frame["type"].as_str() {
                    Some("StateUpdate")
                        if frame["data"]["eliminated_players"] == serde_json::json!([P1]) =>
                    {
                        break frame.to_string();
                    }
                    Some("ActionFailed" | "Error") => panic!("the concession failed: {frame}"),
                    _ => {}
                }
            };
            for name in ["Shivan Dragon", "Serra Angel"] {
                assert!(
                    !live_update.contains(name),
                    "P0 is sent {name} with the concession itself"
                );
            }
            leaver.close(None).await.unwrap();
            remaining.close(None).await.unwrap();

            let to_leaver = reconnect_frame(&table, P1).await.to_string();
            for name in ["Shivan Dragon", "Serra Angel", "Craw Wurm"] {
                assert!(to_leaver.contains(name), "the leaver reads their {name}");
            }
            let to_remaining = reconnect_frame(&table, P0).await.to_string();
            assert!(
                to_remaining.contains("Craw Wurm"),
                "CR 400.2: the graveyard was public"
            );
            let leaks: Vec<_> = ["Shivan Dragon", "Serra Angel"]
                .into_iter()
                .filter(|name| to_remaining.contains(name))
                .collect();
            assert!(leaks.is_empty(), "P0 is sent {leaks:?}");
        })
        .await;
        table.server.abort();
        outcome.expect("the concession and both reconnects finish");
    });
}
