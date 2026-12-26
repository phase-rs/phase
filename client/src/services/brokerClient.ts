import type {
  DraftLobbyMetadata,
  FormatConfig,
  JoinTargetInfo,
  LobbyGame,
  MatchConfig,
  PeerInfo,
} from "../adapter/types";
import {
  lobbyProtocolRequiredForFormatConfig,
  MIN_LOBBY_PROTOCOL_FOR_TOURNAMENT_LOOP_DETECTION,
  type ServerInfo,
} from "../adapter/ws-adapter";
import { isFormatConfigShape } from "../adapter/format-config-shape";
import {
  HandshakeError,
  openPhaseSocket,
  type PhaseSocket,
} from "./openPhaseSocket";
import { startSocketKeepalive } from "./socketKeepalive";

/**
 * Structurally validate the `format_config` on a broker-sent `PeerInfo` /
 * `JoinTargetInfo` before the rest of the client trusts it.
 *
 * These frames arrive via `JSON.parse` and are cast straight to their TS type,
 * which is erased at runtime — nothing else validates their shape, and this is
 * the one wire direction where no per-frame rejection exists (see
 * `MIN_SUPPORTED_LOBBY_PROTOCOL`'s doc in `crates/lobby-broker/src/protocol.rs`).
 * A stale or malformed config would otherwise reach code reading
 * `.min_players`, `.deck_size.type`, `.custom_rules`, and so on.
 *
 * A bad config is dropped to `null` rather than failing the whole frame:
 * `format_config` is already optional on both types, every consumer handles its
 * absence (they read it as `format_config?.format ?? fallback`), and the
 * peer id / game code the frame primarily carries are still good. Failing the
 * frame would deny a join over a field used only for a pre-flight hint.
 */
function withValidatedFormatConfig<T extends { format_config?: FormatConfig | null }>(
  info: T,
): T {
  if (info.format_config == null) return info;
  // The shape guard names required fields but never rejects unknown ones,
  // so frames minted when the removed experimental-dungeons flag still
  // existed keep validating with the stale key ignored.
  if (isFormatConfigShape(info.format_config)) {
    return info;
  }
  console.warn(
    "[broker] dropping a malformed format_config from a lobby frame; "
      + "the room's format will be treated as unknown",
  );
  return { ...info, format_config: null };
}

export interface RegisterHostRequest {
  /** PeerJS peer ID guests dial to reach the host's engine. */
  hostPeerId: string;
  displayName: string;
  public: boolean;
  password: string | null;
  timerSeconds: number | null;
  playerCount: number;
  matchConfig: MatchConfig;
  formatConfig: FormatConfig | null;
  startWhenFull?: boolean;
  ranked?: boolean;
  roomName: string | null;
  /** Draft-specific metadata. When set, the lobby entry is badged as a
   *  draft pod with set code and draft kind. */
  draftMetadata: DraftLobbyMetadata | null;
  /** Pre-minted `[A-Z0-9]{6}` game code from a Discord link. Absent → the
   *  broker mints one. */
  requestedCode?: string;
}

/**
 * A broker `Error` frame, rejected from a request promise. `code` is the wire
 * `ServerErrorCode` (e.g. `code_in_use`), or `null` when the broker sent none.
 */
export class BrokerRequestError extends Error {
  constructor(
    message: string,
    readonly code: string | null,
  ) {
    super(message);
    this.name = "BrokerRequestError";
  }
}

export interface RegisteredGame {
  gameCode: string;
  playerToken: string;
}

/**
 * Rejection from `registerHost` when the broker's advertised lobby protocol
 * is below what the registration's format needs; nothing is sent.
 */
export class LobbyCapabilityError extends Error {
  constructor(
    public readonly neededLobbyVersion: number,
    public readonly advertisedLobbyVersion: number | undefined,
  ) {
    super(
      `Broker lobby protocol ${advertisedLobbyVersion ?? "unknown"} is below the ${neededLobbyVersion} `
        + "this format's name requires",
    );
    this.name = "LobbyCapabilityError";
  }
}

/**
 * Discriminated result of a guest-side `resolveGuest` RPC. Returning a
 * discriminated union (rather than throwing on every error) lets the
 * caller retry without a fresh handshake on the common `password_required`
 * path — the existing socket is reused.
 */
export type ResolveResult =
  | { ok: true; peerInfo: PeerInfo }
  | {
      ok: false;
      reason:
        | "password_required"
        | "build_mismatch"
        | "not_found"
        | "room_full"
        | "connection_lost"
        | "error";
      message: string;
    };

export type LookupJoinTargetResult =
  | { ok: true; info: JoinTargetInfo }
  | {
      ok: false;
      reason:
        | "password_required"
        | "build_mismatch"
        | "not_found"
        | "room_full"
        | "connection_lost"
        | "error";
      message: string;
    };

export interface BrokerClient {
  readonly serverInfo: ServerInfo;
  registerHost(req: RegisterHostRequest): Promise<RegisteredGame>;
  updateMetadata(
    gameCode: string,
    currentPlayers: number,
    maxPlayers: number,
    consumedReservationTokens?: string[],
  ): void;
  unregister(gameCode: string): Promise<void>;
  claimQueueMatch(pairId: string, claimToken: string, gameCode: string): Promise<boolean>;
  close(): void;
}

export interface OpenBrokerOptions {
  signal?: AbortSignal;
  timeoutMs?: number;
}

/**
 * Opens a `LobbyOnly`-only broker session. Rejects with `HandshakeError`
 * if the reachable server isn't in `LobbyOnly` mode — callers that want
 * the generic handshake (Full or LobbyOnly) should use `openPhaseSocket`
 * directly and inspect `serverInfo.mode` themselves.
 */
export async function openBrokerClient(
  wsUrl: string,
  opts: OpenBrokerOptions = {},
): Promise<BrokerClient> {
  const socket = await openPhaseSocket(wsUrl, { ...opts, surface: "lobby" });
  // Load-bearing for surface safety, not just for API shape: `registerHost`
  // sends `CreateGameWithSettings`, which a `Full` server answers by creating a
  // server-run game and streaming its state. Refusing every non-`LobbyOnly`
  // server here is what keeps that frame off a lobby-surface socket.
  if (socket.serverInfo.mode !== "LobbyOnly") {
    socket.close();
    throw new HandshakeError(
      "protocol_mismatch",
      `Expected LobbyOnly server, got ${socket.serverInfo.mode}`,
    );
  }
  return makeBrokerClient(socket);
}

/**
 * Exported for the same reason as `lookupJoinTargetOver` and friends: the
 * socket-taking form is what a test can drive.
 */
export function makeBrokerClient(socket: PhaseSocket): BrokerClient {
  const { ws, serverInfo } = socket;
  let closed = false;
  // Losing this socket to an idle-timeout makes the broker delist the room
  // while the host still believes it is hosting.
  const stopKeepalive = startSocketKeepalive(ws);
  ws.addEventListener("close", stopKeepalive, { once: true });

  const registerHost = (req: RegisterHostRequest): Promise<RegisteredGame> => {
    return new Promise<RegisteredGame>((resolve, reject) => {
      if (closed || ws.readyState !== WebSocket.OPEN) {
        reject(new Error("Broker socket not open"));
        return;
      }

      const formatFloor = req.formatConfig ? lobbyProtocolRequiredForFormatConfig(req.formatConfig) : null;
      const loopDetectionFloor = req.matchConfig.loop_detection?.type === "Tournament"
        ? MIN_LOBBY_PROTOCOL_FOR_TOURNAMENT_LOOP_DETECTION
        : null;
      const needed = formatFloor === null && loopDetectionFloor === null
        ? null
        : Math.max(formatFloor ?? 0, loopDetectionFloor ?? 0);
      if (
        needed !== null
        && (serverInfo.lobbyProtocolVersion === undefined || serverInfo.lobbyProtocolVersion < needed)
      ) {
        reject(new LobbyCapabilityError(needed, serverInfo.lobbyProtocolVersion));
        return;
      }

      const listener = (event: MessageEvent) => {
        // Trust-boundary parse: ignore malformed frames rather than
        // letting the exception escape to the MessageEvent handler.
        let msg: { type: string; data?: unknown };
        try {
          msg = JSON.parse(event.data as string) as { type: string; data?: unknown };
        } catch {
          return;
        }
        if (msg.type === "GameCreated") {
          const data = msg.data as { game_code: string; player_token: string };
          cleanup();
          resolve({ gameCode: data.game_code, playerToken: data.player_token });
        } else if (msg.type === "Error") {
          const data = msg.data as { message: string; code?: string };
          cleanup();
          reject(new BrokerRequestError(data.message, data.code ?? null));
        }
      };

      const closeListener = () => {
        cleanup();
        reject(new Error("Broker socket closed before registration"));
      };

      const cleanup = () => {
        ws.removeEventListener("message", listener);
        ws.removeEventListener("close", closeListener);
      };

      ws.addEventListener("message", listener);
      ws.addEventListener("close", closeListener, { once: true });

      ws.send(
        JSON.stringify({
          type: "CreateGameWithSettings",
          data: {
            // LobbyOnly brokers never consume deck data. Keep the existing
            // wire shape for protocol compatibility without exposing the
            // host's private deck or AI seat metadata.
            deck: {
              main_deck: [],
              sideboard: [],
              commander: [],
              planar_deck: [],
              scheme_deck: [],
            },
            display_name: req.displayName,
            public: req.public,
            password: req.password,
            timer_seconds: req.timerSeconds,
            player_count: req.playerCount,
            match_config: req.matchConfig,
            format_config: req.formatConfig,
            ai_seats: [],
            room_name: req.roomName,
            host_peer_id: req.hostPeerId,
            draft_metadata: req.draftMetadata,
            start_when_full: req.startWhenFull ?? true,
            ranked: req.ranked ?? false,
            requested_code: req.requestedCode ?? null,
          },
        }),
      );
    });
  };

  const updateMetadata = (
    gameCode: string,
    currentPlayers: number,
    maxPlayers: number,
    consumedReservationTokens: string[] = [],
  ): void => {
    if (closed || ws.readyState !== WebSocket.OPEN) return;
    ws.send(
      JSON.stringify({
        type: "UpdateLobbyMetadata",
        data: {
          game_code: gameCode,
          current_players: currentPlayers,
          max_players: maxPlayers,
          consumed_reservation_tokens: consumedReservationTokens,
        },
      }),
    );
  };

  const unregister = async (gameCode: string): Promise<void> => {
    if (closed || ws.readyState !== WebSocket.OPEN) {
      // Best-effort: if the socket is already gone the server's
      // 5-minute expiry will reap the lobby entry. Callers already
      // treat unregister as fire-and-forget.
      return;
    }
    ws.send(
      JSON.stringify({
        type: "UnregisterLobby",
        data: { game_code: gameCode },
      }),
    );
  };

  const claimQueueMatch = (
    pairId: string,
    claimToken: string,
    gameCode: string,
  ): Promise<boolean> => {
    return new Promise<boolean>((resolve) => {
      if (closed || ws.readyState !== WebSocket.OPEN) {
        resolve(false);
        return;
      }
      let settled = false;
      let timer: ReturnType<typeof setTimeout> | null = null;
      const cleanup = () => {
        settled = true;
        if (timer !== null) clearTimeout(timer);
        ws.removeEventListener("message", listener);
        ws.removeEventListener("close", closeListener);
      };
      const listener = (event: MessageEvent) => {
        if (settled) return;
        let msg: { type: string; data?: unknown };
        try {
          msg = JSON.parse(event.data as string) as { type: string; data?: unknown };
        } catch {
          return;
        }
        if (msg.type === "QueueMatched") {
          // LobbyServerMessage::QueueMatched carries the view under `pair`,
          // matching parseAmbientFrame; the ack is nested like every other
          // QueueMatched frame, not flattened at the top of `data`.
          const pair = (msg.data as { pair?: { pair_id?: string; game_code?: string | null } })
            .pair;
          if (!pair || pair.pair_id !== pairId) return;
          cleanup();
          resolve(pair.game_code === gameCode);
        } else if (msg.type === "Error") {
          cleanup();
          resolve(false);
        }
      };
      const closeListener = () => {
        if (settled) return;
        cleanup();
        resolve(false);
      };
      timer = setTimeout(() => {
        if (settled) return;
        cleanup();
        resolve(false);
      }, 10_000);
      ws.addEventListener("message", listener);
      ws.addEventListener("close", closeListener, { once: true });
      ws.send(
        JSON.stringify({
          type: "ClaimQueueMatch",
          data: { pair_id: pairId, claim_token: claimToken, game_code: gameCode },
        }),
      );
    });
  };

  return {
    serverInfo,
    registerHost,
    updateMetadata,
    unregister,
    claimQueueMatch,
    close: () => {
      if (closed) return;
      closed = true;
      stopKeepalive();
      socket.close();
    },
  };
}

// ── Helpers that operate on externally-owned PhaseSockets ─────────────

export interface ResolveGuestOptions {
  /**
   * Abort a pending resolve. When the signal fires the promise resolves
   * (not rejects) with `{ ok: false, reason: "connection_lost" }` and
   * listeners are detached — keeping the API uniform with the other
   * `ResolveResult` paths so callers have one branch shape to handle.
   */
  signal?: AbortSignal;
  /**
   * Cap the wait before we give up and resolve with `connection_lost`.
   * Defaults to 10_000 — servers that hang without replying should not
   * leak listeners forever. A caller that wants unbounded waits can
   * pass `Infinity`.
   */
  timeoutMs?: number;
  reservationToken?: string | null;
  /**
   * Visible name for the joining guest. The broker rejects a blank
   * `display_name` on `JoinGameWithPassword` (it uses the required-label
   * validator, unlike the lenient `LookupJoinTarget` path), so this must be
   * non-blank or the frame is silently dropped and the resolve times out.
   */
  displayName?: string | null;
}

export interface LookupJoinTargetOptions extends ResolveGuestOptions {
  reserve?: boolean;
  releaseReservationToken?: string | null;
}

/**
 * Sends `JoinGameWithPassword` over an already-open `PhaseSocket` (typically
 * the multiplayer-home subscription socket) and awaits the `PeerInfo`
 * response, mapping server-side errors into a discriminated `ResolveResult`.
 *
 * Does NOT close the socket — ownership stays with the caller. A password
 * retry loop can call this repeatedly without paying a fresh handshake.
 */
export function resolveGuestOver(
  socket: PhaseSocket,
  code: string,
  password?: string,
  opts: ResolveGuestOptions = {},
): Promise<ResolveResult> {
  const { ws, serverInfo } = socket;
  const { signal, timeoutMs = 10_000 } = opts;

  return new Promise<ResolveResult>((resolve) => {
    // SINGLE AUTHORITY for putting `JoinGameWithPassword` on the wire, and the
    // only frame a lobby-surface socket sends that a `Full` server can answer
    // off its server-run game path.
    //
    // This resolver asks for `PeerInfo` — the peer id of a P2P host. A `Full`
    // server has none to give: both of its lobby registrations hardcode
    // `host_peer_id: String::new()` ("Full-mode server runs the engine itself —
    // no PeerJS peer is involved"), so every row it publishes carries
    // `is_p2p: false` and no caller should route a Full server's code here.
    //
    // Sending anyway would be worse than useless. The frame skips the broker
    // branch on a `Full` server (`if matches!(mode, ServerMode::LobbyOnly)` in
    // `crates/phase-server/src/main.rs`), attaches a session, and replies
    // `SessionAttached` + `StateUpdate` — neither of which the listener below
    // handles, so the promise would hang to its timeout and report
    // `connection_lost` AFTER the server had already seated the guest. Refusing
    // every `Full` server, not merely the version-mismatched ones, is what makes
    // "a relaxed lobby socket never carries a full-game join" unconditional.
    // Browsing such a server's lobby stays available; only joining through this
    // resolver is refused.
    if (serverInfo.mode === "Full") {
      resolve({
        ok: false,
        reason: "error",
        message:
          "This server runs its own games, so it has no peer-to-peer room to join.",
      });
      return;
    }
    if (ws.readyState !== WebSocket.OPEN) {
      resolve({
        ok: false,
        reason: "connection_lost",
        message: "Lobby connection dropped, please try again",
      });
      return;
    }
    if (signal?.aborted) {
      resolve({
        ok: false,
        reason: "connection_lost",
        message: "Resolve aborted before start",
      });
      return;
    }

    const listener = (event: MessageEvent) => {
      // See the `registerHost` listener above — same trust-boundary
      // parse-then-dispatch pattern.
      let msg: { type: string; data?: unknown };
      try {
        msg = JSON.parse(event.data as string) as { type: string; data?: unknown };
      } catch {
        return;
      }
      if (msg.type === "PeerInfo") {
        const data = msg.data as PeerInfo;
        if (data.game_code !== code) return;
        cleanup();
        resolve({ ok: true, peerInfo: withValidatedFormatConfig(data) });
      } else if (msg.type === "PasswordRequired") {
        const data = msg.data as { game_code: string };
        if (data.game_code !== code) return;
        cleanup();
        resolve({
          ok: false,
          reason: "password_required",
          message: "This room requires a password",
        });
      } else if (msg.type === "Error") {
        const data = msg.data as { message: string; code?: string };
        cleanup();
        resolve({
          ok: false,
          reason: classifyError(data.message, data.code),
          message: data.message,
        });
      }
    };

    const closeListener = () => {
      cleanup();
      resolve({
        ok: false,
        reason: "connection_lost",
        message: "Lobby connection dropped, please try again",
      });
    };

    const onAbort = () => {
      cleanup();
      resolve({
        ok: false,
        reason: "connection_lost",
        message: "Resolve aborted",
      });
    };

    // Cap the wait so an unresponsive server doesn't leak listeners.
    // `Infinity` is supported for callers that explicitly opt out.
    const timer =
      Number.isFinite(timeoutMs) && timeoutMs > 0
        ? setTimeout(() => {
            cleanup();
            resolve({
              ok: false,
              reason: "connection_lost",
              message: `No response from lobby within ${timeoutMs}ms`,
            });
          }, timeoutMs)
        : null;

    const cleanup = () => {
      if (timer !== null) clearTimeout(timer);
      signal?.removeEventListener("abort", onAbort);
      ws.removeEventListener("message", listener);
      ws.removeEventListener("close", closeListener);
    };

    signal?.addEventListener("abort", onAbort, { once: true });
    ws.addEventListener("message", listener);
    ws.addEventListener("close", closeListener, { once: true });

    ws.send(
      JSON.stringify({
        type: "JoinGameWithPassword",
        data: {
          game_code: code,
          // Guest-path resolve is deck-less: the broker does not need a
          // deck to hand back PeerInfo. Deck submission happens over the
          // P2P channel once the guest has dialed the host. The display
          // name, however, must be non-blank — the broker validates it with
          // the required-label rule and silently drops the frame otherwise.
          deck: { main_deck: [], sideboard: [], commander: [], planar_deck: [], scheme_deck: [] },
          display_name: opts.displayName ?? "",
          password: password ?? null,
          reservation_token: opts.reservationToken ?? null,
        },
      }),
    );
  });
}

export function lookupJoinTargetOver(
  socket: PhaseSocket,
  code: string,
  password?: string,
  opts: LookupJoinTargetOptions = {},
): Promise<LookupJoinTargetResult> {
  const { ws } = socket;
  const { signal, timeoutMs = 10_000 } = opts;

  return new Promise<LookupJoinTargetResult>((resolve) => {
    if (ws.readyState !== WebSocket.OPEN) {
      resolve({
        ok: false,
        reason: "connection_lost",
        message: "Lobby connection dropped, please try again",
      });
      return;
    }
    if (signal?.aborted) {
      resolve({
        ok: false,
        reason: "connection_lost",
        message: "Lookup aborted before start",
      });
      return;
    }

    const listener = (event: MessageEvent) => {
      let msg: { type: string; data?: unknown };
      try {
        msg = JSON.parse(event.data as string) as { type: string; data?: unknown };
      } catch {
        return;
      }
      if (msg.type === "JoinTargetInfo") {
        const data = msg.data as JoinTargetInfo;
        if (data.game_code !== code) return;
        cleanup();
        resolve({ ok: true, info: withValidatedFormatConfig(data) });
      } else if (msg.type === "PasswordRequired") {
        const data = msg.data as { game_code: string };
        if (data.game_code !== code) return;
        cleanup();
        resolve({
          ok: false,
          reason: "password_required",
          message: "This room requires a password",
        });
      } else if (msg.type === "Error") {
        const data = msg.data as { message: string; code?: string };
        cleanup();
        resolve({
          ok: false,
          reason: classifyError(data.message, data.code),
          message: data.message,
        });
      }
    };

    const closeListener = () => {
      cleanup();
      resolve({
        ok: false,
        reason: "connection_lost",
        message: "Lobby connection dropped, please try again",
      });
    };

    const onAbort = () => {
      cleanup();
      resolve({
        ok: false,
        reason: "connection_lost",
        message: "Lookup aborted",
      });
    };

    const timer =
      Number.isFinite(timeoutMs) && timeoutMs > 0
        ? setTimeout(() => {
            cleanup();
            resolve({
              ok: false,
              reason: "connection_lost",
              message: `No response from lobby within ${timeoutMs}ms`,
            });
          }, timeoutMs)
        : null;

    const cleanup = () => {
      if (timer !== null) clearTimeout(timer);
      signal?.removeEventListener("abort", onAbort);
      ws.removeEventListener("message", listener);
      ws.removeEventListener("close", closeListener);
    };

    signal?.addEventListener("abort", onAbort, { once: true });
    ws.addEventListener("message", listener);
    ws.addEventListener("close", closeListener, { once: true });

    ws.send(
      JSON.stringify({
        type: "LookupJoinTarget",
        data: {
          game_code: code,
          password: password ?? null,
          reserve: opts.reserve ?? false,
          display_name: opts.displayName ?? null,
          release_reservation_token: opts.releaseReservationToken ?? null,
        },
      }),
    );
  });
}

type FailureReason = Extract<ResolveResult | LookupJoinTargetResult, { ok: false }>["reason"];

function classifyError(message: string, code?: string): FailureReason {
  // Typed wire code first (lobby protocol 10+); the substring checks below
  // remain the fallback for older brokers that send only a message.
  if (code === "game_not_found") return "not_found";
  const lower = message.toLowerCase();
  if (lower.includes("build mismatch")) return "build_mismatch";
  if (lower.includes("not found")) return "not_found";
  if (lower.includes("full")) return "room_full";
  // Server sends `Error { message: "Wrong password" }` on a retry with the
  // incorrect password (not a second `PasswordRequired` — see
  // `phase-server/src/main.rs:1984-2003`). Map it back so the password
  // retry loop in `MultiplayerPage.joinP2PRoom` reprompts rather than
  // bailing out with a generic toast.
  if (lower.includes("wrong password") || lower.includes("password")) {
    return "password_required";
  }
  return "error";
}

/**
 * Subscribes to lobby-broadcast updates on an externally-owned
 * `PhaseSocket`. The initial `LobbyUpdate` snapshot is authoritative — if
 * it arrives after a reconnect, UIs should replace the cached list
 * rather than merge. `LobbyGameAdded/Updated/Removed` are delta frames.
 *
 * Returns a cleanup function that detaches listeners and sends
 * `UnsubscribeLobby`. Does NOT close the socket.
 */
export function subscribeLobbyOver(
  socket: PhaseSocket,
  onUpdate: (games: LobbyGame[]) => void,
): () => void {
  const { ws } = socket;
  let current: LobbyGame[] = [];

  const listener = (event: MessageEvent) => {
    let msg: { type: string; data?: unknown };
    try {
      msg = JSON.parse(event.data as string) as { type: string; data?: unknown };
    } catch {
      return;
    }
    switch (msg.type) {
      case "LobbyUpdate": {
        const data = msg.data as { games: LobbyGame[] };
        current = data.games;
        onUpdate(current);
        break;
      }
      // Added and Updated are both handled as an upsert keyed by
      // `game_code`. Applying a delta twice must equal applying it once
      // (idempotence), otherwise any overlap between the initial
      // `LobbyUpdate` snapshot and a subsequent delta — or a reconnect
      // replay — duplicates rows in the UI. Treating Update as an
      // insert-if-missing also guards against missed Adds on a dropped
      // frame; the server is authoritative either way.
      case "LobbyGameAdded":
      case "LobbyGameUpdated": {
        const data = msg.data as { game: LobbyGame };
        const idx = current.findIndex(
          (g) => g.game_code === data.game.game_code,
        );
        current =
          idx >= 0
            ? current.map((g, i) => (i === idx ? data.game : g))
            : [...current, data.game];
        onUpdate(current);
        break;
      }
      case "LobbyGameRemoved": {
        const data = msg.data as { game_code: string };
        current = current.filter((g) => g.game_code !== data.game_code);
        onUpdate(current);
        break;
      }
    }
  };

  ws.addEventListener("message", listener);

  if (ws.readyState === WebSocket.OPEN) {
    ws.send(JSON.stringify({ type: "SubscribeLobby" }));
  }

  return () => {
    ws.removeEventListener("message", listener);
    if (ws.readyState === WebSocket.OPEN) {
      ws.send(JSON.stringify({ type: "UnsubscribeLobby" }));
    }
  };
}
