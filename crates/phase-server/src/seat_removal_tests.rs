//! Removing a seat renumbers the players behind it. These tests drive real
//! sockets to prove that each connection stays with its own player: its board,
//! its commands, its departure and its return.

use std::future::Future;
use std::time::Duration;

use crate::draft_socket_authority_tests::{draft_request_id, start_draft_match};
use crate::game_submission_tests::connect_and_hello;
use crate::issue_4548_full_create_tests::{
    send_test_message, spawn_full_mode_server_with_db, test_client_hello,
};
use crate::socket_test_hooks::run_async_test;
use engine::database::CardDatabase;
use engine::game::visibility::HIDDEN_CARD_NAME;
use engine::types::actions::{GameAction, MulliganChoice};
use engine::types::format::FormatConfig;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::player::PlayerId;
use futures_util::{SinkExt, StreamExt};
use phase_ai::config::AiDifficulty;
use serde_json::{json, Value};
use server_core::protocol::{
    AiSeatRequest, ClientMessage, DeckChoice, DeckData, SeatKind, SeatMutation, ServerMessage,
    StateCodec,
};
use server_core::reconnect::SeatAbsence;
use server_core::session::{GameSession, HostingMode};
use server_core::{FullSessionKey, PlayerSlotInfo};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

/// How long one awaited frame may take on a loaded machine.
const WAIT: Duration = Duration::from_secs(20);
/// Bounds everything a single frame's wait does not, such as a stuck lock.
const TEST_LIMIT: Duration = Duration::from_secs(120);
/// How long AI players left to themselves may take to reach their action limit.
const AI_RUN: Duration = Duration::from_secs(90);

fn room_test<F: Future<Output = ()>>(test: impl FnOnce() -> F + Send + 'static) {
    run_async_test(move || async move {
        tokio::time::timeout(TEST_LIMIT, test())
            .await
            .expect("the whole test finishes within its limit");
    });
}

/// The printed basics: each player's deck is one of them, so a card name in a
/// frame says whose card it is.
fn basic_lands() -> CardDatabase {
    let lands: serde_json::Map<String, Value> = [("Plains", "W"), ("Island", "U"), ("Swamp", "B")]
        .into_iter()
        .map(|(name, mana)| {
            let card = json!({
                "name": name,
                "mana_cost": { "type": "NoCost" },
                "card_type": {
                    "supertypes": ["Basic"], "core_types": ["Land"], "subtypes": [name]
                },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": format!("({{T}}: Add {{{mana}}}.)"),
                "abilities": [], "triggers": [], "static_abilities": [],
                "replacements": [], "keywords": []
            });
            (name.to_lowercase(), card)
        })
        .collect();
    CardDatabase::from_json_str(&Value::Object(lands).to_string()).expect("basic land fixture")
}

fn deck_of(land: &str) -> DeckData {
    DeckData {
        main_deck: vec![land.to_string(); 60],
        ..Default::default()
    }
}

/// One received frame, kept raw because `ServerMessage` drops `command_id`.
#[derive(Clone)]
struct Frame {
    text: String,
    json: Value,
}

impl Frame {
    fn kind(&self) -> &str {
        self.json["type"].as_str().unwrap_or_default()
    }

    fn data(&self) -> &Value {
        &self.json["data"]
    }

    /// The seats this frame says the table waits for, when it is such a list.
    fn awaited(&self) -> Option<Vec<u64>> {
        if self.kind() != "AwaitedSeats" {
            return None;
        }
        let seats = self.data()["seats"].as_array().expect("a seat list");
        Some(
            seats
                .iter()
                .map(|seat| seat["player"].as_u64().expect("a seat number"))
                .collect(),
        )
    }

    fn slots(&self) -> Vec<PlayerSlotInfo> {
        serde_json::from_value(self.data()["slots"].clone()).expect("a slot list")
    }

    fn state(&self) -> GameState {
        match serde_json::from_str::<ServerMessage>(&self.text).expect("a server message") {
            ServerMessage::GameStarted { state, .. } | ServerMessage::StateUpdate { state, .. } => {
                state.into_projected_state()
            }
            other => panic!("expected a game state, got {other:?}"),
        }
    }

    /// The type and any refusal text, short enough for a failure message.
    fn summary(&self) -> String {
        match self.data()["message"].as_str() {
            Some(message) => format!("{}: {message}", self.kind()),
            None => self.kind().to_string(),
        }
    }
}

/// How a client's connection carries game states.
enum Wire {
    Plain,
    StateCodec,
}

struct Client {
    name: &'static str,
    /// The only card in this player's deck.
    land: &'static str,
    socket: WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>,
    token: String,
    frames: Vec<Frame>,
    /// The last state a codec connection decoded; its deltas build on it.
    baseline: Option<state_codec::WireState>,
}

impl Client {
    async fn connect(url: &str, name: &'static str, land: &'static str) -> Self {
        Self {
            name,
            land,
            socket: connect_and_hello(url.to_string()).await,
            token: String::new(),
            frames: Vec::new(),
            baseline: None,
        }
    }

    /// [`Self::connect`] with the state codec, which a resync needs.
    async fn connect_with_codec(url: &str, name: &'static str, land: &'static str) -> Self {
        let (socket, _) = tokio_tungstenite::connect_async(url)
            .await
            .expect("connect");
        let mut client = Self {
            name,
            land,
            socket,
            token: String::new(),
            frames: Vec::new(),
            baseline: None,
        };
        client.wait_for(&["ServerHello"]).await;
        let mut hello = test_client_hello(Vec::new());
        let ClientMessage::ClientHello { state_codecs, .. } = &mut hello else {
            unreachable!("the test hello is a ClientHello");
        };
        *state_codecs = vec![StateCodec::StateCodecV1];
        client.send(&hello).await;
        let accepted = client.wait_for(&["ServerHello", "Error"]).await;
        assert_eq!(
            accepted.data()["selected_state_codec"],
            "StateCodecV1",
            "{}",
            accepted.text
        );
        client
    }

    /// Takes `seat`, the lowest open one.
    async fn join(self, game_code: &str, seat: u8) -> Self {
        let mut guest = self;
        let (name, land) = (guest.name, guest.land);
        guest
            .send(&ClientMessage::JoinGameWithPassword {
                game_code: game_code.to_string(),
                deck: deck_of(land),
                display_name: name.to_string(),
                password: None,
                reservation_token: None,
            })
            .await;
        let attached = guest.wait_for(&["SessionAttached", "Error"]).await;
        assert_eq!(
            attached.data()["player_id"],
            seat,
            "{name} takes the lowest open seat: {}",
            attached.text
        );
        guest.token = attached.data()["player_token"]
            .as_str()
            .expect("a joined guest's token")
            .to_string();
        // The pregame view is the last frame of a join.
        guest.wait_for(&["StateUpdate"]).await;
        guest
    }

    async fn send(&mut self, message: &ClientMessage) {
        send_test_message(&mut self.socket, message, false).await;
    }

    async fn wait_until(&mut self, awaited: &str, matches: impl Fn(&Frame) -> bool) -> Frame {
        self.wait_within(WAIT, awaited, matches).await
    }

    async fn wait_within(
        &mut self,
        limit: Duration,
        awaited: &str,
        matches: impl Fn(&Frame) -> bool,
    ) -> Frame {
        let deadline = Instant::now() + limit;
        let from = self.frames.len();
        loop {
            let Ok(received) = tokio::time::timeout_at(deadline, self.socket.next()).await else {
                let seen: Vec<String> = self.frames[from..].iter().map(Frame::summary).collect();
                panic!("{} never received {awaited}, only {seen:?}", self.name);
            };
            let text = match received {
                Some(Ok(WsMessage::Text(text))) => text.to_string(),
                Some(Ok(WsMessage::Ping(_) | WsMessage::Pong(_))) => continue,
                other => panic!(
                    "{} lost its socket while waiting for {awaited}: {other:?}",
                    self.name
                ),
            };
            let frame = self.decode(text);
            self.frames.push(frame.clone());
            if matches(&frame) {
                return frame;
            }
        }
    }

    /// A codec connection receives its states as `Full` and `Delta` frames; the
    /// frame returned holds the message inside.
    fn decode(&mut self, text: String) -> Frame {
        let json: Value = serde_json::from_str(&text).expect("a JSON frame");
        if !matches!(json["type"].as_str(), Some("Full" | "Delta")) {
            return Frame { text, json };
        }
        let frame = state_codec::Frame::from_bytes(text.as_bytes()).expect("a codec frame");
        let state =
            state_codec::decode(self.baseline.as_ref(), &frame).expect("the next codec state");
        let text = String::from_utf8(state.as_bytes().to_vec()).expect("UTF-8 JSON");
        self.baseline = Some(state);
        Frame {
            json: serde_json::from_str(&text).expect("a JSON message"),
            text,
        }
    }

    async fn wait_for(&mut self, kinds: &[&str]) -> Frame {
        self.wait_until(&kinds.join(" or "), |frame| kinds.contains(&frame.kind()))
            .await
    }

    /// Reads until this client is told the table waits for exactly `seats`.
    async fn wait_for_awaited(&mut self, seats: &[u64]) {
        self.wait_until(&format!("the awaited seats {seats:?}"), |frame| {
            frame.awaited().is_some_and(|named| named == seats)
        })
        .await;
    }

    async fn wait_for_slots(
        &mut self,
        awaited: &str,
        matches: impl Fn(&[PlayerSlotInfo]) -> bool,
    ) -> Frame {
        self.wait_until(awaited, |frame| {
            frame.kind() == "PlayerSlotsUpdate" && matches(&frame.slots())
        })
        .await
    }

    /// The seats this client was told it holds, from `mark` up to the slot list
    /// that shows a room of `seats`.
    async fn attachments_before_slots(&mut self, mark: usize, seats: usize) -> Vec<Frame> {
        self.wait_for_slots("the smaller slot list", |slots| slots.len() == seats)
            .await;
        self.frames[mark..]
            .iter()
            .filter(|frame| frame.kind() == "SessionAttached")
            .cloned()
            .collect()
    }

    /// Whether any frame received since `mark` names `land` anywhere.
    fn received_name(&self, mark: usize, land: &str) -> bool {
        self.frames[mark..]
            .iter()
            .any(|frame| frame.text.contains(land))
    }
}

/// A room of the host and the guests A and B, each on its own socket.
struct Room {
    url: String,
    app: crate::AppState,
    code: String,
    key: FullSessionKey,
    host: Client,
    a: Client,
    b: Client,
    commands: u64,
    _server: tokio::task::JoinHandle<()>,
    _directory: tempfile::TempDir,
}

impl Room {
    /// Joining guests take the lowest open seat, so AI players hold the seats
    /// that A and B must end up behind.
    async fn open(seats: u8, ai_seats: &[u8]) -> Self {
        Self::open_with(seats, ai_seats, Wire::Plain).await
    }

    /// [`Self::open`], with A's connection on `a_wire`.
    async fn open_with(seats: u8, ai_seats: &[u8], a_wire: Wire) -> Self {
        let (url, server, directory, app) = spawn_full_mode_server_with_db(basic_lands()).await;
        let mut host = Client::connect(&url, "host", "Plains").await;
        host.send(&ClientMessage::CreateGameWithSettings {
            deck: deck_of(host.land),
            display_name: host.name.to_string(),
            public: false,
            password: None,
            timer_seconds: None,
            player_count: seats,
            match_config: Default::default(),
            ai_seats: ai_seats
                .iter()
                .map(|&seat_index| AiSeatRequest {
                    seat_index,
                    difficulty: AiDifficulty::Easy,
                    deck_name: None,
                    deck: Some(DeckChoice::DeckList(Box::new(deck_of(host.land)))),
                })
                .collect(),
            format_config: Some(FormatConfig::free_for_all()),
            room_name: None,
            host_peer_id: None,
            draft_metadata: None,
            start_when_full: false,
            ranked: false,
            requested_code: None,
            booster_pack_pool: None,
        })
        .await;
        let created = host.wait_for(&["GameCreated", "Error"]).await;
        assert_eq!(created.kind(), "GameCreated", "{}", created.text);
        host.token = created.data()["player_token"]
            .as_str()
            .expect("the host's token")
            .to_string();
        let key: FullSessionKey =
            serde_json::from_value(created.data()["full_key"].clone()).expect("the room's key");
        let code = key.game_code.clone();

        let mut open_seats = (1..seats).filter(|seat| !ai_seats.contains(seat));
        let a_seat = open_seats.next().expect("a seat for A");
        let b_seat = open_seats.next().expect("a seat for B");
        let a = match a_wire {
            Wire::Plain => Client::connect(&url, "A", "Island").await,
            Wire::StateCodec => Client::connect_with_codec(&url, "A", "Island").await,
        };
        let mut a = a.join(&code, a_seat).await;
        let b = Client::connect(&url, "B", "Swamp").await;
        let b = b.join(&code, b_seat).await;
        for seated in [&mut host, &mut a] {
            seated
                .wait_for_slots("B's seat taken", |slots| {
                    slots[usize::from(b_seat)].kind == SeatKind::JoinedHuman
                })
                .await;
        }
        Self {
            url,
            app,
            code,
            key,
            host,
            a,
            b,
            commands: 0,
            _server: server,
            _directory: directory,
        }
    }

    /// Host at 0, nobody at 1, A at 2 and B at 3.
    async fn with_an_empty_seat_below_the_guests() -> Self {
        let mut room = Self::open(4, &[1]).await;
        room.empty_seat(1).await;
        room
    }

    /// [`Self::with_an_empty_seat_below_the_guests`] once the host removed that
    /// seat, which leaves A at 1 and B at 2.
    async fn with_the_lower_seat_removed() -> Self {
        let mut room = Self::with_an_empty_seat_below_the_guests().await;
        room.remove_seat(1).await;
        room
    }

    fn players(&mut self) -> [&mut Client; 3] {
        [&mut self.host, &mut self.a, &mut self.b]
    }

    async fn session(&self) -> tokio::sync::OwnedMutexGuard<GameSession> {
        crate::lock_session(&self.app.sessions, &self.code)
            .await
            .expect("the room is live")
    }

    async fn routed_seats(&self) -> Vec<u8> {
        let routes = self.app.connections.lock().await;
        let mut seats: Vec<u8> = routes[&self.code].keys().map(|seat| seat.0).collect();
        seats.sort_unstable();
        seats
    }

    /// Turns an AI seat back into an open one, or kicks the guest who holds it.
    async fn empty_seat(&mut self, seat_index: u8) {
        self.host
            .send(&ClientMessage::SeatMutate {
                mutation: SeatMutation::SetKind {
                    seat_index,
                    kind: SeatKind::WaitingHuman,
                    expected_kind: None,
                },
            })
            .await;
        self.host
            .wait_for_slots("the emptied seat", |slots| {
                slots[usize::from(seat_index)].kind == SeatKind::WaitingHuman
            })
            .await;
    }

    async fn remove_seat(&mut self, seat_index: u8) {
        let seats = self.session().await.player_tokens.len();
        self.host
            .send(&ClientMessage::SeatMutate {
                mutation: SeatMutation::Remove { seat_index },
            })
            .await;
        self.host
            .wait_for_slots("the room without the removed seat", |slots| {
                slots.len() == seats - 1
            })
            .await;
    }

    /// A's socket closes while A holds `seat`, and the others are told so.
    async fn a_drops_from(&mut self, seat: u8) {
        self.a.socket.close(None).await.expect("close A's socket");
        for peer in [&mut self.host, &mut self.b] {
            let left = peer.wait_for(&["OpponentDisconnected"]).await;
            assert_eq!(
                left.data()["player"],
                seat,
                "{} must be told which seat A left",
                peer.name
            );
        }
    }

    /// What the server recorded when the player now at `seat` dropped.
    async fn absence(&self, seat: u8) -> Option<SeatAbsence> {
        let registry = self.app.sessions.lock().await;
        registry.reconnect.absence(&self.code, PlayerId(seat))
    }

    /// The grace a player who drops from now on gets.
    async fn set_grace(&self, grace: Duration) {
        self.app.sessions.lock().await.reconnect.grace_period = grace;
    }

    /// B reconnects on the connection it joined on, which never closed.
    async fn b_reconnects_on_its_own_connection(&mut self) -> Frame {
        self.b
            .send(&ClientMessage::Reconnect {
                game_code: self.code.clone(),
                player_token: self.b.token.clone(),
                full_key: self.key.clone(),
            })
            .await;
        self.b.wait_for(&["GameCreated", "Error"]).await
    }

    /// A asks for its seat back on a fresh socket, by its token.
    async fn a_reconnects(&mut self) {
        let mut returning = Client::connect(&self.url, self.a.name, self.a.land).await;
        returning.token = self.a.token.clone();
        returning
            .send(&ClientMessage::Reconnect {
                game_code: self.code.clone(),
                player_token: returning.token.clone(),
                full_key: self.key.clone(),
            })
            .await;
        self.a = returning;
    }

    async fn start(&mut self) {
        self.host
            .send(&ClientMessage::SeatMutate {
                mutation: SeatMutation::Start,
            })
            .await;
    }

    /// Submits `action` on the socket of the player at `seat`.
    async fn submit(&mut self, seat: u8, action: &GameAction) -> u64 {
        self.commands += 1;
        let command = self.commands;
        let submission = json!({
            "type": "Action",
            "command_id": command,
            "data": { "action": action },
        });
        self.players()[usize::from(seat)]
            .socket
            .send(WsMessage::Text(submission.to_string().into()))
            .await
            .expect("submit an action");
        command
    }

    /// [`Self::submit`], and returns the one state it produces as each seat sees it.
    async fn act(&mut self, seat: u8, action: GameAction) -> Vec<GameState> {
        let command = self.submit(seat, &action).await;
        let mut views = Vec::new();
        for (viewer, player) in (0u8..).zip(self.players()) {
            let update = player
                .wait_for(&["StateUpdate", "ActionRejected", "ActionFailed", "Error"])
                .await;
            assert_eq!(
                update.kind(),
                "StateUpdate",
                "{} after seat {seat} sent {action:?}: {}",
                player.name,
                update.text
            );
            assert_eq!(
                update.json.get("command_id").and_then(Value::as_u64),
                (viewer == seat).then_some(command),
                "only the sender's own update completes its command; read by {}",
                player.name
            );
            views.push(update.state());
        }
        views
    }

    /// Starts the room and plays it until every player has acted: each socket
    /// must be given its own player's board, act for that player alone, and
    /// never read another guest's cards.
    async fn everyone_plays_their_own_seat(&mut self) {
        let tokens = self.players().map(|player| player.token.clone()).to_vec();
        assert_eq!(
            self.session().await.player_tokens,
            tokens,
            "reach guard: the session seats the host, A and B in that order"
        );
        let a_mark = self.a.frames.len();
        let b_mark = self.b.frames.len();

        self.start().await;
        let mut started = Vec::new();
        for (seat, player) in (0u8..).zip(self.players()) {
            let start = player.wait_for(&["GameStarted"]).await;
            assert_eq!(
                start.data()["your_player"],
                seat,
                "{} must be given its own board",
                player.name
            );
            started.push(start.state());
        }
        let WaitingFor::ChooseStartingPlayer {
            player: chooser, ..
        } = started[0].waiting_for
        else {
            // CR 103.1: One player is determined to choose who takes the first turn.
            panic!("a start rests at the choice of who takes the first turn");
        };

        let mut views = self
            .act(
                chooser.0,
                GameAction::ChooseStartingPlayer { player: chooser },
            )
            .await;
        let lands = self.players().map(|player| player.land);
        for (viewer, view) in views.iter().enumerate() {
            for (owner, land) in lands.into_iter().enumerate() {
                let hand: Vec<&str> = view.players[owner]
                    .hand
                    .iter()
                    .map(|card| view.objects[card].name.as_str())
                    .collect();
                let expected = if owner == viewer {
                    land
                } else {
                    HIDDEN_CARD_NAME
                };
                assert_eq!(
                    hand,
                    vec![expected; 7],
                    "seat {viewer}'s view of seat {owner}'s hand"
                );
            }
        }

        for seat in 0..3u8 {
            views = self
                .act(
                    seat,
                    GameAction::MulliganDecision {
                        choice: MulliganChoice::Keep,
                    },
                )
                .await;
            let mut deciding: Vec<u8> = match &views[0].waiting_for {
                WaitingFor::MulliganDecision { pending, .. } => {
                    pending.iter().map(|entry| entry.player.0).collect()
                }
                _ => Vec::new(),
            };
            deciding.sort_unstable();
            assert_eq!(
                deciding,
                (seat + 1..3).collect::<Vec<u8>>(),
                "seat {seat}'s keep must count for that seat alone"
            );
        }

        let mut to_pass = vec![0u8, 1, 2];
        // Priority goes round the table, so one round reaches everyone; the
        // bound only keeps a wrong holder from looping.
        for _ in 0..9 {
            if to_pass.is_empty() {
                break;
            }
            let WaitingFor::Priority { player } = views[0].waiting_for else {
                panic!("expected priority, got {:?}", views[0].waiting_for);
            };
            to_pass.retain(|seat| *seat != player.0);
            views = self.act(player.0, GameAction::PassPriority).await;
        }
        assert!(to_pass.is_empty(), "seats {to_pass:?} never got priority");

        assert!(
            self.a.received_name(a_mark, self.a.land) && self.b.received_name(b_mark, self.b.land),
            "reach guard: the searched frames are the ones that carry the hands"
        );
        assert!(
            !self.a.received_name(a_mark, self.b.land),
            "A must never read B's cards"
        );
        assert!(
            !self.b.received_name(b_mark, self.a.land),
            "B must never read A's cards"
        );
    }

    async fn a_requests_a_takeback(&mut self) {
        self.a.send(&ClientMessage::RequestTakeback(None)).await;
        for player in self.players() {
            let asked = player
                .wait_for(&["TakebackRequested", "RequestRejected", "Error"])
                .await;
            assert_eq!(
                asked.data()["requester"],
                1,
                "{} must see A's own request: {}",
                player.name,
                asked.text
            );
        }
    }

    async fn takeback_ends(&mut self, resolution: &str, resolved_by: u8) {
        for player in self.players() {
            let ended = player
                .wait_for(&["TakebackResolved", "RequestRejected", "Error"])
                .await;
            assert_eq!(ended.data()["resolution"], resolution, "{}", ended.text);
            assert_eq!(ended.data()["resolved_by"], resolved_by, "{}", ended.text);
        }
    }
}

fn emote() -> ClientMessage {
    ClientMessage::Emote {
        emote: "Hello!".to_string(),
    }
}

#[test]
fn everyone_plays_their_own_seat_after_an_empty_seat_is_removed() {
    room_test(|| async {
        let mut room = Room::with_the_lower_seat_removed().await;
        room.everyone_plays_their_own_seat().await;
    });
}

#[test]
fn everyone_plays_their_own_seat_after_an_ai_seat_is_removed() {
    room_test(|| async {
        let mut room = Room::open(4, &[1]).await;
        room.remove_seat(1).await;
        room.everyone_plays_their_own_seat().await;
    });
}

/// B is renumbered twice, and the second time onto the number A leaves.
#[test]
fn everyone_plays_their_own_seat_after_two_seats_are_removed() {
    room_test(|| async {
        let mut room = Room::open(5, &[1, 3]).await;
        room.empty_seat(1).await;
        room.empty_seat(3).await;
        room.remove_seat(3).await;
        room.remove_seat(1).await;
        room.everyone_plays_their_own_seat().await;
    });
}

#[test]
fn a_renumbered_guest_who_drops_and_returns_keeps_their_seat() {
    room_test(|| async {
        let mut room = Room::with_the_lower_seat_removed().await;
        room.a_drops_from(1).await;
        assert!(!room.session().await.connected[1], "A's seat is away");
        room.a_reconnects().await;
        let attached = room.a.wait_for(&["SessionAttached", "Error"]).await;
        assert_eq!(attached.data()["player_id"], 1, "{}", attached.text);
        for peer in [&mut room.host, &mut room.b] {
            let returned = peer.wait_for(&["OpponentReconnected"]).await;
            assert_eq!(
                returned.data()["player"],
                1,
                "{} must be told which seat A took back",
                peer.name
            );
        }
        room.everyone_plays_their_own_seat().await;
    });
}

/// B now holds the number A had, so a departure looked up by A's old number
/// would put B out instead.
#[test]
fn a_renumbered_guest_who_drops_is_away_at_the_seat_they_now_hold() {
    room_test(|| async {
        let mut room = Room::with_the_lower_seat_removed().await;
        room.a_drops_from(1).await;
        {
            let registry = room.app.sessions.lock().await;
            assert!(registry.reconnect.is_disconnected(&room.code, PlayerId(1)));
            assert!(!registry.reconnect.is_disconnected(&room.code, PlayerId(2)));
        }
        assert_eq!(room.session().await.connected, [true, false, true]);
        room.b.send(&emote()).await;
        let seen = room.host.wait_for(&["Emote"]).await;
        assert_eq!(seen.data()["from_player"], 2, "B is still in the room");
    });
}

/// The returning socket records its identity after it lets go of the session,
/// so the host can renumber the seat in between.
#[test]
fn a_seat_removed_while_a_guest_returns_leaves_the_guest_their_seat() {
    room_test(|| async {
        let mut room = Room::with_an_empty_seat_below_the_guests().await;
        room.a_drops_from(2).await;
        let gate = room.app.context.socket_hooks.arm_cutover();
        room.a_reconnects().await;
        tokio::time::timeout(WAIT, gate.entered.notified())
            .await
            .expect("A's return reaches the gate after its route is installed");
        room.remove_seat(1).await;
        gate.release.notify_one();
        room.everyone_plays_their_own_seat().await;
    });
}

/// B now holds the number A dropped from, so B's return must not end A's wait.
#[test]
fn a_renumbered_guests_reconnect_leaves_another_guests_grace_alone() {
    room_test(|| async {
        let mut room = Room::with_an_empty_seat_below_the_guests().await;
        room.a_drops_from(2).await;
        let dropped = room.absence(2).await.expect("A's grace is running");
        room.remove_seat(1).await;
        assert_eq!(
            room.absence(1).await,
            Some(dropped),
            "A's grace moved with A"
        );
        assert_eq!(room.absence(2).await, None, "B never left");

        let answer = room.b_reconnects_on_its_own_connection().await;
        assert_eq!(answer.kind(), "GameCreated", "{}", answer.text);
        assert_eq!(
            room.absence(1).await,
            Some(dropped),
            "A keeps the original deadline"
        );

        room.a_reconnects().await;
        let attached = room.a.wait_for(&["SessionAttached", "Error"]).await;
        assert_eq!(attached.data()["player_id"], 1, "{}", attached.text);
        assert_eq!(room.absence(1).await, None, "A's own return ends the wait");
        room.everyone_plays_their_own_seat().await;
    });
}

#[test]
fn a_renumbered_guests_lapsed_grace_still_counts_against_them_alone() {
    room_test(|| async {
        let mut room = Room::with_an_empty_seat_below_the_guests().await;
        room.set_grace(Duration::ZERO).await;
        room.a_drops_from(2).await;
        room.remove_seat(1).await;

        let answer = room.b_reconnects_on_its_own_connection().await;
        assert_eq!(answer.kind(), "GameCreated", "{}", answer.text);

        room.a_reconnects().await;
        let refused = room.a.wait_for(&["SessionAttached", "Error"]).await;
        assert_eq!(refused.data()["message"], "Reconnect grace period expired");
        let lapsed = room.app.sessions.lock().await.reconnect.check_expired();
        assert_eq!(
            lapsed,
            [room.code.clone()],
            "the sweep still finds A's lapse"
        );
    });
}

#[test]
fn a_seat_edit_sends_the_awaited_seats_at_their_new_numbers() {
    room_test(|| async {
        let mut room = Room::with_an_empty_seat_below_the_guests().await;
        room.a_drops_from(2).await;
        room.remove_seat(1).await;
        for player in [&mut room.host, &mut room.b] {
            player.wait_for_awaited(&[1]).await;
        }
        // A is still away when the host empties A's seat.
        room.empty_seat(1).await;
        for player in [&mut room.host, &mut room.b] {
            player.wait_for_awaited(&[]).await;
        }
    });
}

#[test]
fn a_return_to_the_waiting_room_ends_the_wait_for_everyone() {
    room_test(|| async {
        let mut room = Room::open(3, &[]).await;
        room.a_drops_from(1).await;
        for player in [&mut room.host, &mut room.b] {
            player.wait_for_awaited(&[1]).await;
        }
        room.a_reconnects().await;
        for player in room.players() {
            player.wait_for_awaited(&[]).await;
        }
    });
}

/// C joins a room that goes on waiting, D fills it and so starts the game.
#[test]
fn a_guest_already_away_is_named_to_those_who_join_and_at_the_start() {
    room_test(|| async {
        let mut room = Room::open(5, &[]).await;
        room.a_drops_from(1).await;
        let c = Client::connect(&room.url, "C", "Island").await;
        let mut c = c.join(&room.code, 3).await;
        c.wait_for_awaited(&[1]).await;

        room.session().await.start_when_full = true;
        let mut d = Client::connect(&room.url, "D", "Swamp").await;
        d.send(&ClientMessage::JoinGameWithPassword {
            game_code: room.code.clone(),
            deck: deck_of(d.land),
            display_name: d.name.to_string(),
            password: None,
            reservation_token: None,
        })
        .await;
        for player in [&mut room.host, &mut room.b, &mut c, &mut d] {
            player.wait_for(&["GameStarted"]).await;
            player.wait_for_awaited(&[1]).await;
        }
    });
}

/// Earthquake's Oracle text, verbatim.
const EARTHQUAKE: &str =
    "Earthquake deals X damage to each creature without flying and each player.";

/// Two absent players and the host lose at once to an AI player's Earthquake,
/// and the AI players play on. With no human left in, the absent players'
/// grace is what ends the game, so they are awaited although they are out.
#[test]
fn a_return_once_only_ai_players_are_in_names_who_is_still_away() {
    use engine::game::scenario::{GameRunner, GameScenario};
    use engine::types::identifiers::ObjectId;
    use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
    use engine::types::phase::Phase;

    room_test(|| async {
        // The host at 0, A at 2 and B at 4.
        let mut room = Room::open(5, &[1, 3]).await;
        room.set_grace(Duration::from_secs(600)).await;
        room.start().await;
        for player in room.players() {
            player.wait_for(&["GameStarted"]).await;
        }
        room.a_drops_from(2).await;
        room.b.socket.close(None).await.expect("close B's socket");
        room.host.wait_for_awaited(&[2, 4]).await;
        {
            let mut session = room.session().await;
            let caster = PlayerId(1);
            let mut scratch = GameScenario::new();
            let card = scratch
                .add_spell_to_hand_from_oracle(caster, "Earthquake", false, EARTHQUAKE)
                .with_mana_cost(ManaCost::Cost {
                    shards: vec![ManaCostShard::X, ManaCostShard::Red],
                    generic: 0,
                })
                .id();
            let scratch = scratch.build();
            let mut earthquake = scratch.state().objects[&card].clone();
            let id = ObjectId(session.state.next_object_id);
            session.state.next_object_id += 1;
            earthquake.id = id;
            session.state.objects.insert(id, earthquake);
            session.state.players[1].hand.push_back(id);
            for seat in [0, 2, 4] {
                session.state.players[seat].life = 3;
            }
            session.state.phase = Phase::PreCombatMain;
            session.state.active_player = caster;
            session.state.priority_player = caster;
            session.state.waiting_for = WaitingFor::Priority { player: caster };
            for _ in 0..4 {
                let _ = session
                    .state
                    .add_mana_to_pool(caster, ManaUnit::new(ManaType::Red, id, false, Vec::new()));
            }
            let mut runner = GameRunner::from_state(session.state.clone());
            {
                let mut cast = runner.cast(id).x(3).commit();
                for seat in 1..5 {
                    cast.act(GameAction::PassPriority)
                        .unwrap_or_else(|error| panic!("seat {seat} passes: {error:?}"));
                }
            }
            session.state = runner.state().clone();
            assert_eq!(session.state.stack.len(), 1, "reach guard");
            assert!(
                matches!(
                    session.state.waiting_for,
                    WaitingFor::Priority {
                        player: PlayerId(0)
                    }
                ),
                "reach guard: the host holds the last pass, not {:?}",
                session.state.waiting_for
            );
        }

        room.submit(0, &GameAction::PassPriority).await;
        // The AI players play on until their run's action limit, which ends in
        // this notice after its last state.
        room.host
            .wait_within(AI_RUN, "the end of the AI players' run", |frame| {
                frame.kind() == "AiDriverFault"
            })
            .await;
        {
            // CR 704.5a: a player with 0 or less life loses the game.
            let session = room.session().await;
            for seat in [0, 2, 4] {
                let out = &session.state.eliminated_players;
                assert!(out.contains(&PlayerId(seat)), "reach guard: {out:?}");
            }
            assert!(
                !matches!(session.state.waiting_for, WaitingFor::GameOver { .. }),
                "reach guard: the AI players are still in"
            );
        }

        room.a_reconnects().await;
        let back = room.a.wait_for(&["GameStarted", "Error"]).await;
        assert_eq!(back.kind(), "GameStarted", "{}", back.summary());
        for player in [&mut room.a, &mut room.host] {
            player.wait_for_awaited(&[4]).await;
        }
    });
}

#[test]
fn a_seats_next_guest_does_not_inherit_the_removed_guests_grace() {
    room_test(|| async {
        let mut room = Room::open(3, &[]).await;
        room.set_grace(Duration::ZERO).await;
        room.a_drops_from(1).await;
        room.empty_seat(1).await;
        assert_eq!(room.absence(1).await, None, "nobody is waited for");

        let next = Client::connect(&room.url, "C", "Island").await;
        let mut next = next.join(&room.code, 1).await;
        next.send(&ClientMessage::Reconnect {
            game_code: room.code.clone(),
            player_token: next.token.clone(),
            full_key: room.key.clone(),
        })
        .await;
        let answer = next.wait_for(&["GameCreated", "Error"]).await;
        assert_eq!(answer.kind(), "GameCreated", "{}", answer.text);
        let registry = room.app.sessions.lock().await;
        assert!(registry.reconnect.check_expired().is_empty());
    });
}

#[test]
fn renumbered_guests_are_told_their_new_seats() {
    room_test(|| async {
        let mut room = Room::with_an_empty_seat_below_the_guests().await;
        let a_mark = room.a.frames.len();
        let b_mark = room.b.frames.len();
        room.remove_seat(1).await;
        let key = serde_json::to_value(&room.key).expect("the room's key");
        let a_token = room.a.token.clone();
        let b_token = room.b.token.clone();
        for (guest, mark, seat, other_token) in [
            (&mut room.a, a_mark, 1, &b_token),
            (&mut room.b, b_mark, 2, &a_token),
        ] {
            let told = guest.attachments_before_slots(mark, 3).await;
            assert_eq!(told.len(), 1, "{} is told once", guest.name);
            assert_eq!(told[0].data()["player_id"], seat, "{}", guest.name);
            assert_eq!(told[0].data()["player_token"], guest.token.as_str());
            assert_eq!(told[0].data()["full_key"], key);
            assert!(
                !guest.received_name(mark, other_token),
                "{} must not receive the other guest's token",
                guest.name
            );
        }
        room.a.send(&emote()).await;
        for peer in [&mut room.host, &mut room.b] {
            let seen = peer.wait_for(&["Emote"]).await;
            assert_eq!(seen.data()["from_player"], 1, "{}", peer.name);
        }
    });
}

/// A's first connection stays open throughout, so the server still knows it from
/// before the seat was removed.
#[test]
fn a_renumbered_guest_reconnects_on_the_connection_they_kept() {
    room_test(|| async {
        let mut room = Room::with_an_empty_seat_below_the_guests().await;
        let mark = room.a.frames.len();
        room.remove_seat(1).await;
        assert_eq!(room.a.attachments_before_slots(mark, 3).await.len(), 1);

        let mark = room.a.frames.len();
        room.a
            .send(&ClientMessage::Reconnect {
                game_code: room.code.clone(),
                player_token: room.a.token.clone(),
                full_key: room.key.clone(),
            })
            .await;
        let answer = room.a.wait_for(&["GameCreated", "Error"]).await;
        assert_eq!(answer.kind(), "GameCreated", "{}", answer.text);
        let told = room.a.attachments_before_slots(mark, 3).await;
        assert_eq!(told.len(), 1, "A is told once");
        assert_eq!(told[0].data()["player_id"], 1);
        assert_eq!(told[0].data()["player_token"], room.a.token.as_str());
        room.everyone_plays_their_own_seat().await;
    });
}

#[test]
fn a_renumbered_guest_who_asks_for_the_state_again_gets_their_own_view() {
    room_test(|| async {
        let mut room = Room::open_with(4, &[1], Wire::StateCodec).await;
        room.empty_seat(1).await;
        room.remove_seat(1).await;
        room.start().await;
        let started = room.a.wait_for(&["GameStarted"]).await;
        assert_eq!(started.data()["your_player"], 1);
        let waiting = started.data()["state"]["waiting_for"].clone();
        let Ok(WaitingFor::ChooseStartingPlayer { player, .. }) = serde_json::from_value(waiting)
        else {
            panic!("hands are dealt once somebody chose who starts");
        };
        room.submit(player.0, &GameAction::ChooseStartingPlayer { player })
            .await;
        let dealt = room.a.wait_for(&["StateUpdate", "Error"]).await;
        assert_eq!(dealt.kind(), "StateUpdate", "{}", dealt.text);

        room.a.send(&ClientMessage::ResyncState).await;
        let answer = room.a.wait_for(&["StateUpdate", "Error"]).await;
        assert_eq!(answer.kind(), "StateUpdate", "{}", answer.text);
        let state = &answer.data()["state"];
        assert_eq!(state["viewer_projection"], 1);
        for (seat, name) in [(1, room.a.land), (2, HIDDEN_CARD_NAME)] {
            let hand: Vec<&Value> = state["players"][seat]["hand"]
                .as_array()
                .expect("a hand")
                .iter()
                .map(|card| &state["objects"][card.to_string()]["name"])
                .collect();
            assert_eq!(hand, vec![name; 7], "A's view of seat {seat}'s hand");
        }
    });
}

#[test]
fn a_renumbered_guest_takes_back_and_concedes_for_their_own_seat() {
    room_test(|| async {
        let mut room = Room::with_the_lower_seat_removed().await;
        // Its last round leaves A a priority pass to take back.
        room.everyone_plays_their_own_seat().await;

        room.a_requests_a_takeback().await;
        room.a.send(&ClientMessage::CancelTakeback).await;
        room.takeback_ends("cancelled", 1).await;

        room.a_requests_a_takeback().await;
        room.b
            .send(&ClientMessage::RespondTakeback { approve: false })
            .await;
        room.takeback_ends("declined", 2).await;

        room.a.send(&ClientMessage::Concede).await;
        for player in room.players() {
            let conceded = player.wait_for(&["Conceded", "ActionFailed"]).await;
            assert_eq!(conceded.data()["player"], 1, "{}", conceded.text);
        }
        assert_eq!(
            room.session().await.state.eliminated_players,
            [PlayerId(1)],
            "A's concession must not cost B the game"
        );
    });
}

#[test]
fn a_renumbered_guest_who_moves_to_a_draft_match_leaves_their_own_seat() {
    room_test(|| async {
        let mut room = Room::with_the_lower_seat_removed().await;
        let (draft_code, player_token, _, _) = start_draft_match(&room.app).await;
        room.a
            .send(&ClientMessage::ReconnectDraft {
                draft_code,
                player_token,
                request_id: draft_request_id(1),
                pending_command: None,
            })
            .await;
        room.a.wait_for(&["DraftMatchStart"]).await;
        let left = room.host.wait_for(&["OpponentDisconnected"]).await;
        assert_eq!(left.data()["player"], 1, "A left, not B");
        assert_eq!(room.session().await.connected, [true, false, true]);
        assert_eq!(room.routed_seats().await, [0, 2]);
    });
}

#[test]
fn kicking_a_renumbered_guest_puts_out_that_guest_alone() {
    room_test(|| async {
        let mut room = Room::with_the_lower_seat_removed().await;
        room.a
            .wait_for_slots("the smaller slot list", |slots| slots.len() == 3)
            .await;
        room.empty_seat(1).await;
        let told = room.a.wait_for(&["Error", "PlayerSlotsUpdate"]).await;
        assert_eq!(
            told.data()["message"],
            "You were removed from the room by the host.",
            "A must be told instead of being kept in the room: {}",
            told.text
        );
        room.b
            .wait_for_slots("A's seat emptied", |slots| {
                slots.len() == 3 && slots[1].kind == SeatKind::WaitingHuman
            })
            .await;
        for player in [&room.host, &room.b] {
            assert!(
                player.frames.iter().all(|frame| frame.kind() != "Error"),
                "{} was not kicked",
                player.name
            );
        }
        assert_eq!(room.routed_seats().await, [0, 2]);
        room.b.send(&emote()).await;
        let seen = room.host.wait_for(&["Emote"]).await;
        assert_eq!(seen.data()["from_player"], 2, "B is still in the room");
    });
}

#[test]
fn guests_below_a_removed_seat_are_not_told_a_seat() {
    room_test(|| async {
        let mut room = Room::open(4, &[]).await;
        let a_mark = room.a.frames.len();
        let b_mark = room.b.frames.len();
        room.remove_seat(3).await;
        for (guest, mark) in [(&mut room.a, a_mark), (&mut room.b, b_mark)] {
            let told = guest.attachments_before_slots(mark, 3).await;
            assert!(told.is_empty(), "{} kept its seat", guest.name);
        }
    });
}

/// The desktop host's bridge adds a client at every seat it hears named and
/// keeps the old one, so a single-user server must not name the new seat.
#[test]
fn a_single_user_host_moves_its_guests_without_naming_their_seats() {
    room_test(|| async {
        let mut room = Room::with_an_empty_seat_below_the_guests().await;
        room.session().await.set_hosting(HostingMode::SingleUser);
        let a_mark = room.a.frames.len();
        let b_mark = room.b.frames.len();
        room.remove_seat(1).await;
        for (guest, mark) in [(&mut room.a, a_mark), (&mut room.b, b_mark)] {
            let told = guest.attachments_before_slots(mark, 3).await;
            assert!(told.is_empty(), "{} must not be told a seat", guest.name);
        }

        room.a
            .send(&ClientMessage::SeatMutate {
                mutation: SeatMutation::Remove { seat_index: 2 },
            })
            .await;
        let refused = room.a.wait_for(&["Error", "PlayerSlotsUpdate"]).await;
        assert_eq!(
            refused.data()["message"],
            "Only the host can modify seats.",
            "{}",
            refused.text
        );

        room.everyone_plays_their_own_seat().await;

        let time_payment = ClientMessage::SayPhraseExpiry {
            request_id: 7,
            lapse: None,
        };
        room.a.send(&time_payment).await;
        let refused = room
            .a
            .wait_for(&["SayPhraseExpiryFailed", "SayPhraseExpiry"])
            .await;
        assert_eq!(
            refused.data()["message"],
            "Only the game host times spoken payments"
        );
        room.host.send(&time_payment).await;
        let answered = room
            .host
            .wait_for(&["SayPhraseExpiryFailed", "SayPhraseExpiry"])
            .await;
        assert_eq!(answered.kind(), "SayPhraseExpiry", "{}", answered.text);

        let exported = ["AuthoritativeStateExportFailed", "AuthoritativeStateExport"];
        room.a.send(&ClientMessage::ExportAuthoritativeState).await;
        let refused = room.a.wait_for(&exported).await;
        assert_eq!(
            refused.data()["message"],
            "Only the game host can export authoritative state"
        );
        room.host
            .send(&ClientMessage::ExportAuthoritativeState)
            .await;
        let answered = room.host.wait_for(&exported).await;
        assert_eq!(answered.kind(), "AuthoritativeStateExport");
    });
}
