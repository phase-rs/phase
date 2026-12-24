//! Wire-compatibility contract between the broker's lobby-subset enums
//! (`lobby_broker::protocol`) and the canonical transport enums
//! (`server_core::protocol`).
//!
//! The broker (de)serializes `LobbyClientMessage`/`LobbyServerMessage`; the
//! shell (de)serializes `ClientMessage`/`ServerMessage`. For zero behavior
//! change, a given frame must produce byte-identical JSON regardless of which
//! enum wrote it, and each side must be able to read what the other wrote. This
//! guards against silent drift if either enum's serde shape changes.

use lobby_broker::protocol as lb;
use server_core::protocol as sc;

/// A lobby client frame serialized by the broker's enum must deserialize into
/// the canonical `ClientMessage` (same tag + fields).
#[test]
fn lobby_client_messages_roundtrip_into_canonical() {
    let ping = lb::LobbyClientMessage::Ping { timestamp: 99 };
    let json = serde_json::to_string(&ping).unwrap();
    let canonical: sc::ClientMessage = serde_json::from_str(&json).unwrap();
    assert!(matches!(
        canonical,
        sc::ClientMessage::Ping { timestamp: 99 }
    ));

    let sub = lb::LobbyClientMessage::SubscribeLobby;
    let json = serde_json::to_string(&sub).unwrap();
    let canonical: sc::ClientMessage = serde_json::from_str(&json).unwrap();
    assert!(matches!(canonical, sc::ClientMessage::SubscribeLobby));

    let unreg = lb::LobbyClientMessage::UnregisterLobby {
        game_code: "GAME01".into(),
    };
    let json = serde_json::to_string(&unreg).unwrap();
    let canonical: sc::ClientMessage = serde_json::from_str(&json).unwrap();
    assert!(
        matches!(canonical, sc::ClientMessage::UnregisterLobby { game_code } if game_code == "GAME01")
    );
}

/// The reverse: a canonical client frame must parse via the broker's two-stage
/// parser into the matching lobby variant.
#[test]
fn canonical_client_frames_parse_via_broker() {
    let canonical = sc::ClientMessage::ClientHello {
        client_version: "0.1.0".into(),
        build_commit: "abc".into(),
        protocol_version: sc::PROTOCOL_VERSION,
        lobby_protocol_version: Some(sc::LOBBY_PROTOCOL_VERSION),
        wire_formats: Vec::new(),
        state_codecs: Vec::new(),
    };
    let json = serde_json::to_string(&canonical).unwrap();
    match lb::parse_lobby_client_message(&json) {
        lb::ParsedFrame::Message(msg) => match *msg {
            lb::LobbyClientMessage::ClientHello {
                client_version,
                build_commit,
                lobby_protocol_version,
                ..
            } => {
                assert_eq!(client_version, "0.1.0");
                assert_eq!(build_commit, "abc");
                // The additive field must survive the canonical -> broker
                // parse; the broker gates on it.
                assert_eq!(lobby_protocol_version, Some(lb::LOBBY_PROTOCOL_VERSION));
            }
            other => panic!("expected ClientHello, got {other:?}"),
        },
        other => panic!("expected ClientHello, got {other:?}"),
    }
}

/// A canonical create frame's `requested_code` survives the broker's parse.
#[test]
fn canonical_create_frame_keeps_requested_code_through_the_broker_parse() {
    let canonical = sc::ClientMessage::CreateGameWithSettings {
        deck: sc::DeckData::default(),
        display_name: "Host".into(),
        public: true,
        password: None,
        timer_seconds: None,
        player_count: 2,
        match_config: Default::default(),
        ai_seats: Vec::new(),
        format_config: None,
        room_name: None,
        host_peer_id: Some("peer-1".into()),
        draft_metadata: None,
        start_when_full: true,
        ranked: false,
        requested_code: Some("AB12CD".into()),
        booster_pack_pool: None,
    };
    let json = serde_json::to_string(&canonical).unwrap();
    match lb::parse_lobby_client_message(&json) {
        lb::ParsedFrame::Message(msg) => match *msg {
            lb::LobbyClientMessage::CreateGameWithSettings { requested_code, .. } => {
                assert_eq!(requested_code.as_deref(), Some("AB12CD"));
            }
            other => panic!("expected CreateGameWithSettings, got {other:?}"),
        },
        other => panic!("expected CreateGameWithSettings, got {other:?}"),
    }
}

/// A canonical NON-lobby frame (e.g. game `Action`) must route to the broker's
/// reject path, not silently parse into a lobby variant.
#[test]
fn non_lobby_frame_routes_to_reject() {
    let action = sc::ClientMessage::Action {
        action: engine::types::actions::GameAction::PassPriority,
    };
    let json = serde_json::to_string(&action).unwrap();
    match lb::parse_lobby_client_message(&json) {
        lb::ParsedFrame::UnknownTag(tag) => assert_eq!(tag, "Action"),
        other => panic!("expected UnknownTag for Action, got {other:?}"),
    }
}

/// Server frames serialized by the broker must be byte-identical to the same
/// frame serialized by the canonical enum.
#[test]
fn lobby_server_messages_byte_identical_to_canonical() {
    // Error without a code remains byte-identical to existing peers.
    let lb_error = lb::LobbyServerMessage::error("legacy error");
    let sc_error = sc::ServerMessage::error("legacy error");
    assert_eq!(
        serde_json::to_string(&lb_error).unwrap(),
        r#"{"type":"Error","data":{"message":"legacy error"}}"#
    );
    assert_eq!(
        serde_json::to_string(&lb_error).unwrap(),
        serde_json::to_string(&sc_error).unwrap()
    );

    // Typed errors use the identical canonical and broker wire shape.
    let lb_typed = lb::LobbyServerMessage::Error {
        message: "deck invalid".into(),
        code: Some(lb::ServerErrorCode::DeckRejected),
    };
    let sc_typed =
        sc::ServerMessage::error_with_code(sc::ServerErrorCode::DeckRejected, "deck invalid");
    assert_eq!(
        serde_json::to_string(&lb_typed).unwrap(),
        r#"{"type":"Error","data":{"message":"deck invalid","code":"deck_rejected"}}"#
    );
    assert_eq!(
        serde_json::to_string(&lb_typed).unwrap(),
        serde_json::to_string(&sc_typed).unwrap()
    );

    // The requested-room-code reasons (lobby protocol 10), through the same
    // parameterized constructor on both enums.
    for (code, wire) in [
        (lb::ServerErrorCode::GameNotFound, "game_not_found"),
        (lb::ServerErrorCode::CodeInUse, "code_in_use"),
    ] {
        let lb_coded = lb::LobbyServerMessage::error_with_code(code, "m");
        let sc_coded = sc::ServerMessage::error_with_code(code, "m");
        assert_eq!(
            serde_json::to_string(&lb_coded).unwrap(),
            format!(r#"{{"type":"Error","data":{{"message":"m","code":"{wire}"}}}}"#)
        );
        assert_eq!(
            serde_json::to_string(&lb_coded).unwrap(),
            serde_json::to_string(&sc_coded).unwrap()
        );
    }

    // Pong.
    let lb_pong = lb::LobbyServerMessage::Pong { timestamp: 7 };
    let sc_pong = sc::ServerMessage::Pong { timestamp: 7 };
    assert_eq!(
        serde_json::to_string(&lb_pong).unwrap(),
        serde_json::to_string(&sc_pong).unwrap()
    );

    // PasswordRequired.
    let lb_pw = lb::LobbyServerMessage::PasswordRequired {
        game_code: "GAME01".into(),
    };
    let sc_pw = sc::ServerMessage::PasswordRequired {
        game_code: "GAME01".into(),
    };
    assert_eq!(
        serde_json::to_string(&lb_pw).unwrap(),
        serde_json::to_string(&sc_pw).unwrap()
    );

    // GameCreated.
    let lb_gc = lb::LobbyServerMessage::GameCreated {
        game_code: "GAME01".into(),
        player_token: "tok".into(),
    };
    let sc_gc = sc::ServerMessage::GameCreated {
        game_code: "GAME01".into(),
        player_token: "tok".into(),
        full_key: None,
    };
    assert_eq!(
        serde_json::to_string(&lb_gc).unwrap(),
        serde_json::to_string(&sc_gc).unwrap()
    );

    // PlayerCount.
    let lb_pc = lb::LobbyServerMessage::PlayerCount { count: 42 };
    let sc_pc = sc::ServerMessage::PlayerCount { count: 42 };
    assert_eq!(
        serde_json::to_string(&lb_pc).unwrap(),
        serde_json::to_string(&sc_pc).unwrap()
    );

    // LobbyGameRemoved.
    let lb_rm = lb::LobbyServerMessage::LobbyGameRemoved {
        game_code: "GAME01".into(),
    };
    let sc_rm = sc::ServerMessage::LobbyGameRemoved {
        game_code: "GAME01".into(),
    };
    assert_eq!(
        serde_json::to_string(&lb_rm).unwrap(),
        serde_json::to_string(&sc_rm).unwrap()
    );
}

/// `ServerHello` carries the `ServerMode` enum — verify the broker's copy
/// serializes identically to the canonical one (the shell maps between them).
#[test]
fn server_hello_mode_byte_identical() {
    let lb_hello = lb::LobbyServerMessage::ServerHello {
        server_version: "0.1.0".into(),
        build_commit: "abc".into(),
        protocol_version: lb::PROTOCOL_VERSION,
        mode: lb::ServerMode::LobbyOnly,
        lobby_protocol_version: Some(lb::LOBBY_PROTOCOL_VERSION),
        queue_enabled: false,
    };
    let sc_hello = sc::ServerMessage::ServerHello {
        server_version: "0.1.0".into(),
        build_commit: "abc".into(),
        protocol_version: sc::PROTOCOL_VERSION,
        mode: sc::ServerMode::LobbyOnly,
        lobby_protocol_version: Some(sc::LOBBY_PROTOCOL_VERSION),
        // None + skip_serializing_if keeps the wire identical to the lobby
        // broker's ServerHello, which has no public_url field.
        public_url: None,
        wire_formats: Vec::new(),
        heartbeat: None,
        command_correlation: None,
        state_codecs: Vec::new(),
        selected_state_codec: None,
    };
    assert_eq!(
        serde_json::to_string(&lb_hello).unwrap(),
        serde_json::to_string(&sc_hello).unwrap()
    );
}

#[test]
fn native_codec_capability_is_lost_at_the_broker_boundary() {
    let canonical = sc::ClientMessage::ClientHello {
        client_version: "codec-peer".into(),
        build_commit: "codec-build".into(),
        protocol_version: sc::PROTOCOL_VERSION,
        lobby_protocol_version: Some(sc::LOBBY_PROTOCOL_VERSION),
        wire_formats: Vec::new(),
        state_codecs: vec![sc::StateCodec::StateCodecV1],
    };
    let lb::ParsedFrame::Message(broker) =
        lb::parse_lobby_client_message(&serde_json::to_string(&canonical).unwrap())
    else {
        panic!("broker must accept additive hello metadata")
    };
    let projected: sc::ClientMessage =
        serde_json::from_str(&serde_json::to_string(&broker).unwrap()).unwrap();
    assert!(matches!(projected,
        sc::ClientMessage::ClientHello { state_codecs, .. } if state_codecs.is_empty()));
    // Existing broker unknown-tag behavior, not a new capability authority.
    assert!(!matches!(
        lb::parse_lobby_client_message(
            &serde_json::to_string(&sc::ClientMessage::ResyncState).unwrap()
        ),
        lb::ParsedFrame::Message(_)
    ));
}

#[test]
fn omitted_codec_client_hello_is_byte_identical_to_broker() {
    let canonical = sc::ClientMessage::ClientHello {
        client_version: "legacy-peer".into(),
        build_commit: "legacy-build".into(),
        protocol_version: sc::PROTOCOL_VERSION,
        lobby_protocol_version: Some(sc::LOBBY_PROTOCOL_VERSION),
        wire_formats: Vec::new(),
        state_codecs: Vec::new(),
    };
    let broker = lb::LobbyClientMessage::ClientHello {
        client_version: "legacy-peer".into(),
        build_commit: "legacy-build".into(),
        protocol_version: lb::PROTOCOL_VERSION,
        lobby_protocol_version: Some(lb::LOBBY_PROTOCOL_VERSION),
    };
    assert_eq!(
        serde_json::to_string(&canonical).unwrap(),
        serde_json::to_string(&broker).unwrap()
    );
}
