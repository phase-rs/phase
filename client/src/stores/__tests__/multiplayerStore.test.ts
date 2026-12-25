import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const localStorageItems = vi.hoisted(() => {
  const items = new Map<string, string>();
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: {
      getItem: (key: string) => items.get(key) ?? null,
      setItem: (key: string, value: string) => {
        items.set(key, value);
      },
      removeItem: (key: string) => {
        items.delete(key);
      },
      clear: () => {
        items.clear();
      },
      key: (index: number) => [...items.keys()][index] ?? null,
      get length() {
        return items.size;
      },
    },
  });
  return items;
});

import type { DeckChoice, PlayerSlot, SeatMutation } from "../../multiplayer/seatTypes";
import { P2PHostAdapter } from "../../adapter/p2p-adapter";
import { DECK_LIST_FIELDS, type DeckListField } from "../../multiplayer/deckListData";
import { createElement } from "react";
import { MemoryRouter } from "react-router";
import { HostControlTile } from "../../components/chrome/HostControlTile";
import { DECK_METADATA_KEY } from "../../constants/storage";
import type { AiDeckCandidate } from "../../services/aiDeckCatalog";
import { DEFAULT_SLEEVE, sleeveRef } from "../../services/sleeves";
import { detectAndParseDeck, expandParsedDeck } from "../../services/deckParser";
import { formatMetadata } from "../../data/formatRegistry";
import {
  FORMAT_DEFAULTS,
  MAX_USER_LOBBY_SOURCES,
  adHocLobbySource,
  compareLobbyGameEntries,
  findLobbyGameByCode,
  hostingLobbySource,
  isServerCompatible,
  lobbySources,
  migrateLegacyLoopDetectionOn,
  migrateOfficialServerAddress,
  migratePersistedMultiplayerState,
  migrateServerAddressToSources,
  normalizeDisabledDirectorySources,
  normalizeRememberedHostConfig,
  normalizeUserLobbySources,
  hydrateSessionTournamentCredentials,
  maybeRenewNearExpiry,
  rememberTournamentCredential,
  shouldRenewCredential,
  userLobbySource,
  type AmbientLobbyFrame,
  type HostingSettings,
  type LobbyGameEntry,
  type LobbySource,
  useMultiplayerStore,
} from "../multiplayerStore";
import { renewTournamentCredentialOver } from "../../services/tournamentClient";
import type { PhaseSocket } from "../../services/openPhaseSocket";
import { SERVER_PRESETS } from "../../services/serverDetection";
import {
  DIRECTORY_VERSION,
  projectDirectoryBody,
  type DirectoryRow,
  type DirectorySource,
} from "../../services/serverDirectory";
import type { LobbyGame } from "../../adapter/types";
import {
  LOBBY_PROTOCOL_VERSION,
  MIN_SUPPORTED_SERVER_LOBBY_PROTOCOL,
  PROTOCOL_VERSION,
  type ServerInfo,
} from "../../adapter/ws-adapter";
import { AdapterError, AdapterErrorCode } from "../../adapter/types";
import { DEFAULT_MULTIPLAYER_SERVER_URL } from "../../config/multiplayerServer";
import {
  clearWsSession,
  loadWsSession,
  saveWsSession,
  WS_SESSION_STORAGE_KEY,
  WS_SESSION_TTL_MS,
} from "../../services/multiplayerSession";
import { HandshakeError, openPhaseSocket, withReconnect } from "../../services/openPhaseSocket";
import { NativeEngineSocket } from "../../services/nativeEngineSocket";
import {
  BrokerRequestError,
  LobbyCapabilityError,
  type RegisterHostRequest,
} from "../../services/brokerClient";
import i18n from "i18next";
import multiplayerEn from "../../i18n/locales/en/multiplayer.json";
import multiplayerDe from "../../i18n/locales/de/multiplayer.json";
import { resources, SUPPORTED_LNGS } from "../../i18n/resources";
import { usePreferencesStore } from "../preferencesStore";

const aiCatalog = vi.hoisted(() => ({ candidates: [] as AiDeckCandidate[] }));
vi.mock("../../services/aiDeckCatalog", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/aiDeckCatalog")>(),
  useAiDeckCatalog: () => aiCatalog,
}));

const p2pMocks = vi.hoisted(() => ({
  hostDestroy: vi.fn(),
  initialize: vi.fn(async () => undefined),
  applySeatMutation: vi.fn(async (_mutation: SeatMutation) => undefined),
  startNow: vi.fn(),
  startPregameGame: vi.fn(async () => undefined),
  getPlayerSlots: vi.fn((): PlayerSlot[] => []),
  dispose: vi.fn(),
}));

const brokerMocks = vi.hoisted(() => ({
  /** Lobby-update callbacks the store registered, keyed by the URL of the
   * socket they were attached to. A URL missing from this map has no lobby
   * listener at all — which is how an ad-hoc join-origin channel is
   * distinguished from a browsed source. */
  lobbyUpdaters: new Map<string, (games: unknown[]) => void>(),
  subscribeLobbyOver: vi.fn(),
  lookupJoinTargetOver: vi.fn(),
  resolveGuestOver: vi.fn(),
  openBrokerClient: vi.fn(),
  registerHost: vi.fn(async () => ({
    gameCode: "ABCDE",
    playerToken: "host-token",
  })),
  claimQueueMatch: vi.fn(async () => true),
  updateMetadata: vi.fn(),
  unregister: vi.fn(async () => undefined),
  close: vi.fn(),
}));

const socketMocks = vi.hoisted(() => ({
  send: vi.fn(),
  close: vi.fn(),
  currentWs: null as {
    send: ReturnType<typeof vi.fn>;
    close: ReturnType<typeof vi.fn>;
    onmessage: ((event: MessageEvent) => void) | null;
    onerror: (() => void) | null;
    onclose: (() => void) | null;
  } | null,
}));

const tauriMocks = vi.hoisted(() => ({
  bridgeListener: null as ((event: unknown) => void) | null,
  invoke: vi.fn(),
  isDesktopTauri: vi.fn(() => false),
}));
vi.mock("@tauri-apps/api/core", async (importActual) => ({
  ...(await importActual<typeof import("@tauri-apps/api/core")>()),
  Channel: class {
    constructor(callback: (event: unknown) => void) {
      tauriMocks.bridgeListener = callback;
    }
  },
  invoke: tauriMocks.invoke,
}));
vi.mock("../../services/platform", async (importActual) => ({
  ...(await importActual<typeof import("../../services/platform")>()),
  isDesktopTauri: tauriMocks.isDesktopTauri,
}));

vi.mock("../../network/connection", () => ({
  hostRoom: vi.fn(async () => ({
    peer: { id: "peer-id", destroy: p2pMocks.hostDestroy },
    destroy: p2pMocks.hostDestroy,
    roomCode: "ABCDE",
    onGuestConnected: vi.fn(),
  })),
}));

vi.mock("../../adapter/p2p-adapter", () => ({
  P2PHostAdapter: vi.fn().mockImplementation(function () {
    return {
      onEvent: vi.fn(),
      initialize: p2pMocks.initialize,
      applySeatMutation: p2pMocks.applySeatMutation,
      startNow: p2pMocks.startNow,
      startPregameGame: p2pMocks.startPregameGame,
      getPlayerSlots: p2pMocks.getPlayerSlots,
      dispose: p2pMocks.dispose,
    };
  }),
}));

// `BrokerRequestError` and `LobbyCapabilityError` are the real classes so the
// store's `instanceof` checks and this file's constructed errors share the
// production identity.
vi.mock("../../services/brokerClient", async (importActual) => {
  const actual = await importActual<typeof import("../../services/brokerClient")>();
  return {
    BrokerRequestError: actual.BrokerRequestError,
    LobbyCapabilityError: actual.LobbyCapabilityError,
    openBrokerClient: brokerMocks.openBrokerClient,
    subscribeLobbyOver: brokerMocks.subscribeLobbyOver,
    lookupJoinTargetOver: brokerMocks.lookupJoinTargetOver,
    resolveGuestOver: brokerMocks.resolveGuestOver,
  };
});

// Only `renewTournamentCredentialOver` is stubbed — every other tournament
// sender stays real (importActual) so unrelated store tests are untouched.
// Stubbing this one lets `maybeRenewNearExpiry`'s gate and lost-reply-recovery
// paths be driven directly, without a live socket exchange.
vi.mock("../../services/tournamentClient", async (importActual) => {
  const actual =
    await importActual<typeof import("../../services/tournamentClient")>();
  return { ...actual, renewTournamentCredentialOver: vi.fn() };
});

/**
 * The metrics module is MOCKED here, module-level, and that is the mitigation —
 * not the stubbed socket factories.
 *
 * The store's own wrapper around the factory enqueues on the RESOLVE leg, so an
 * unmocked module would build a real queue against `metricsUrl()` on the REAL
 * official host (`vitest.config.ts` defines
 * `__OFFICIAL_MULTIPLAYER_SERVER_URL__` as the production URL, unlike
 * `__TELEMETRY_URL__`, which is `""`), with `telemetryEnabled` defaulting true —
 * and this suite dials directory sources in a dozen cases. The recording stub
 * lets every row below assert on calls instead, and V-U12d additionally asserts
 * that neither transport was reached.
 */
const metricsMocks = vi.hoisted(() => ({
  reportConnectOutcome: vi.fn(),
  flushMetricsNow: vi.fn(),
  installServerMetricsLifecycle: vi.fn(),
  metricsUrl: vi.fn(() => "https://metrics.test/servers/metrics"),
}));
vi.mock("../../services/serverMetrics", () => metricsMocks);

vi.mock("../../services/openPhaseSocket", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/openPhaseSocket")>(),
  openPhaseSocket: vi.fn(async () => ({
    serverInfo: { mode: "Full", protocolVersion: 14 },
    ws: (() => {
      const ws = {
      // The hosting keepalive is guarded on `readyState === WebSocket.OPEN`;
      // without this it would send nothing at all here.
      readyState: 1,
      send: socketMocks.send,
      close: vi.fn(),
      onmessage: null,
      onerror: null,
      onclose: null,
      };
      socketMocks.currentWs = ws;
      return ws;
    })(),
  })),
  withReconnect: vi.fn(),
}));

function hostingSettings(
  overrides: Partial<HostingSettings> = {},
): HostingSettings {
  return {
    displayName: "Host",
    public: true,
    password: "",
    timerSeconds: null,
    formatConfig: FORMAT_DEFAULTS.Commander,
    matchType: "Bo1",
    loopDetection: { type: "Off" },
    aiSeats: [],
    startWhenFull: false,
    ranked: false,
    roomName: "Test room",
    ...overrides,
  };
}

function emitServerMessage(type: string, data?: unknown, ws = socketMocks.currentWs): void {
  ws?.onmessage?.({
    data: JSON.stringify({ type, data }),
  } as MessageEvent);
}

/** A fake `PhaseSocket` that remembers the URL it was opened on, so the
 * `subscribeLobbyOver` mock can key its listeners per source. `serverInfo`
 * overrides let one test give each source a distinguishable identity. */
function fakeSocket(url: string, serverInfo: Partial<ServerInfo> = {}) {
  return {
    url,
    serverInfo: {
      version: "test",
      buildCommit: "test",
      mode: "Full",
      protocolVersion: PROTOCOL_VERSION,
      lobbyProtocolVersion: LOBBY_PROTOCOL_VERSION,
      ...serverInfo,
    } satisfies ServerInfo,
    ws: {
      readyState: 1,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      send: vi.fn(),
    },
    close: vi.fn(),
  };
}

/**
 * Drive `withReconnect` the way the real one does: notify from an async
 * continuation (so the store has stored the handle before `current()` is
 * read), `"open"` when the factory resolves and `"offline"` when it has
 * exhausted its attempts.
 */
function driveReconnect(): void {
  vi.mocked(withReconnect).mockImplementation((factory, opts) => {
    let current: Awaited<ReturnType<typeof factory>> | null = null;
    void (async () => {
      try {
        current = await factory(0);
        opts?.onStateChange?.("open");
      } catch {
        opts?.onStateChange?.("offline");
      }
    })();
    return { current: () => current, close: vi.fn() };
  });
}

/**
 * `driveReconnect` plus a per-URL handle that drives a flap: `drop()` puts
 * the channel in `"reconnecting"`, `reopen(socket)` brings it back `"open"`
 * on a DIFFERENT socket — which is what a real reconnect does
 * (`withReconnect` assigns the brand-new `PhaseSocket` before it notifies).
 * Keyed off the URL each fake socket remembers.
 */
function driveReconnectWithFlaps(): Map<
  string,
  {
    drop: () => void;
    reopen: (socket: ReturnType<typeof fakeSocket>) => void;
    reopenViaFactory: () => Promise<void>;
  }
> {
  const controls = new Map<
    string,
    {
      drop: () => void;
      reopen: (socket: ReturnType<typeof fakeSocket>) => void;
      reopenViaFactory: () => Promise<void>;
    }
  >();
  vi.mocked(withReconnect).mockImplementation((factory, opts) => {
    let current: Awaited<ReturnType<typeof factory>> | null = null;
    void (async () => {
      try {
        current = await factory(0);
        const { url } = current as unknown as { url: string };
        controls.set(url, {
          drop: () => opts?.onStateChange?.("reconnecting"),
          reopen: (socket) => {
            current = socket as unknown as Awaited<ReturnType<typeof factory>>;
            opts?.onStateChange?.("open");
          },
          // The factory-faithful control, beside `reopen` rather than
          // replacing it: the real `withReconnect` RE-INVOKES the factory on a
          // re-dial, while `reopen` assigns a caller-supplied socket the two
          // flap tests below then push frames at. Anything that asserts on
          // what the factory does across a flap must drive this one.
          //
          // Production passes 1: `attempt` is reset to 0 on each successful
          // open (`client/src/services/openPhaseSocket.ts:400`) and bumped once
          // by `scheduleRetry` (`:422`) before `connect` awaits
          // `factory(attempt)` (`:393`).
          reopenViaFactory: async () => {
            current = await factory(1);
            opts?.onStateChange?.("open");
          },
        });
        opts?.onStateChange?.("open");
      } catch {
        opts?.onStateChange?.("offline");
      }
    })();
    return { current: () => current, close: vi.fn() };
  });
  return controls;
}

/** Push a raw server frame at a fake socket. The store's ambient listener is
 * a real `message` listener registered through `addEventListener`, so this
 * delivers it exactly the way a broker frame would — and only to listeners
 * bound to THIS socket, which is what makes a rebinding claim measurable. */
function emitAmbient(
  socket: ReturnType<typeof fakeSocket>,
  type: string,
  data: unknown,
): void {
  const event = { data: JSON.stringify({ type, data }) } as MessageEvent;
  for (const [, listener] of socket.ws.addEventListener.mock.calls) {
    (listener as (e: MessageEvent) => void)(event);
  }
}

function lobbyGame(overrides: Partial<LobbyGame> & { game_code: string }): LobbyGame {
  return {
    host_name: "Alice",
    created_at: 1_700_000_000,
    has_password: false,
    ...overrides,
  };
}

const PRESET_URL = SERVER_PRESETS[0].url;
/** The URL `beforeEach` puts in `hostingServer`. Passed explicitly to
 * `startHosting` by the cases that predate the host-target parameter, so their
 * assertions keep measuring what they always measured. */
const HOST_URL = "ws://localhost:8787";

describe("multiplayerStore", () => {
  beforeEach(() => {
    useMultiplayerStore.getState().cancelHosting();
    useMultiplayerStore.getState().closeSubscriptionSocket();
    vi.clearAllMocks();
    brokerMocks.lobbyUpdaters.clear();
    brokerMocks.subscribeLobbyOver.mockImplementation(
      (socket: unknown, onUpdate: (games: unknown[]) => void) => {
        const { url } = socket as { url: string };
        brokerMocks.lobbyUpdaters.set(url, onUpdate);
        return () => {
          brokerMocks.lobbyUpdaters.delete(url);
        };
      },
    );
    brokerMocks.openBrokerClient.mockResolvedValue({
      serverInfo: { mode: "LobbyOnly", protocolVersion: 14 },
      registerHost: brokerMocks.registerHost,
      claimQueueMatch: brokerMocks.claimQueueMatch,
      updateMetadata: brokerMocks.updateMetadata,
      unregister: brokerMocks.unregister,
      close: brokerMocks.close,
    });
    // Egress guards — DEFENCE-IN-DEPTH; the real mitigation is the module
    // mock above, which means no queue, timer or body is ever constructed
    // here. These stubs only make that observable, and would catch a future
    // transport reached by some path the mock does not cover.
    vi.stubGlobal("navigator", { sendBeacon: vi.fn(() => true) });
    vi.stubGlobal("fetch", vi.fn(async () => ({ ok: false, status: 599 })));
    socketMocks.currentWs = null;
    localStorageItems.clear();
    clearWsSession();
    useMultiplayerStore.setState({
      displayName: "",
      connectionStatus: "disconnected",
      activePlayerId: null,
      opponentDisplayName: null,
      hostingServer: "ws://localhost:8787",
      userLobbySources: [],
      sourceStatus: new Map(),
      // Without these three a directory fixture leaks into every following
      // test in this file.
      directorySources: [],
      directoryFetchedAtMs: null,
      disabledDirectorySources: [],
    });
  });

  it("initializes with a stable UUID playerId", () => {
    const id1 = useMultiplayerStore.getState().playerId;
    expect(id1).toMatch(/^[0-9a-f]{8}-/);
    const id2 = useMultiplayerStore.getState().playerId;
    expect(id2).toBe(id1);
  });

  const server = (
    mode: ServerInfo["mode"],
    protocolVersion: number,
    lobbyProtocolVersion?: number,
  ): ServerInfo => ({
    version: "test",
    buildCommit: "test",
    mode,
    protocolVersion,
    lobbyProtocolVersion,
  });

  // LEGACY PATH: brokers that advertise no lobby version keep the derived
  // one-version window, so already-deployed brokers stay reachable.
  it("keeps LobbyOnly compatibility to the derived one-version rollout window", () => {
    expect(isServerCompatible(server("LobbyOnly", PROTOCOL_VERSION))).toBe(true);
    expect(isServerCompatible(server("LobbyOnly", PROTOCOL_VERSION - 1))).toBe(true);
    expect(isServerCompatible(server("LobbyOnly", PROTOCOL_VERSION - 2))).toBe(false);
    expect(isServerCompatible(server("Full", PROTOCOL_VERSION - 1))).toBe(false);
  });

  it("judges a lobby broker by its lobby version, not its full-game version", () => {
    // The badge must agree with the handshake: a broker whose full-game number
    // is many bumps stale is still fully usable when the lobby surface matches.
    expect(
      isServerCompatible(
        server("LobbyOnly", PROTOCOL_VERSION - 9, LOBBY_PROTOCOL_VERSION),
      ),
    ).toBe(true);
    // No ceiling — a newer broker must not strand this client.
    expect(
      isServerCompatible(
        server("LobbyOnly", PROTOCOL_VERSION, LOBBY_PROTOCOL_VERSION + 5),
      ),
    ).toBe(true);
    // The floor still bites — and "below the floor" is measured from the floor
    // itself, not from this client's own version: an additive lobby bump moves
    // LOBBY_PROTOCOL_VERSION while MIN_SUPPORTED_SERVER_LOBBY_PROTOCOL stays
    // put, so `LOBBY_PROTOCOL_VERSION - 1` can be a perfectly acceptable
    // broker.
    expect(
      isServerCompatible(
        server("LobbyOnly", PROTOCOL_VERSION, MIN_SUPPORTED_SERVER_LOBBY_PROTOCOL - 1),
      ),
    ).toBe(false);
    // Full servers ignore the lobby field entirely.
    expect(
      isServerCompatible(server("Full", PROTOCOL_VERSION - 1, LOBBY_PROTOCOL_VERSION)),
    ).toBe(false);
  });

  // Guards the wiring, not the window: `serverProtocolRejection` can be
  // surface-aware and the lobby still unreachable if the one socket that
  // browses it forgets to say which surface it is on.
  it("opens the shared subscription socket on the lobby surface", async () => {
    const socket = {
      serverInfo: {
        version: "test",
        buildCommit: "test",
        mode: "Full" as const,
        protocolVersion: PROTOCOL_VERSION - 2,
        lobbyProtocolVersion: LOBBY_PROTOCOL_VERSION,
      },
      ws: { readyState: 1, addEventListener: vi.fn(), removeEventListener: vi.fn(), send: vi.fn() },
      close: vi.fn(),
    };
    vi.mocked(withReconnect).mockImplementationOnce((factory, opts) => {
      let current: Awaited<ReturnType<typeof factory>> | null = null;
      // The real implementation notifies from an async continuation, after it
      // has returned the handle the store stores. Reproduce that ordering —
      // notifying synchronously would find no handle to read `current()` from.
      void (async () => {
        current = await factory(0);
        opts?.onStateChange?.("open");
      })();
      return { current: () => current, close: vi.fn() };
    });
    vi.mocked(openPhaseSocket).mockResolvedValueOnce(
      socket as unknown as Awaited<ReturnType<typeof openPhaseSocket>>,
    );

    const opened = await useMultiplayerStore
      .getState()
      .ensureSubscriptionSocket("ws://localhost:8787");

    expect(opened).toBe(socket);
    expect(openPhaseSocket).toHaveBeenCalledWith(
      "ws://localhost:8787",
      expect.objectContaining({ surface: "lobby" }),
    );
    useMultiplayerStore.getState().closeSubscriptionSocket();
  });

  it("persists displayName across store resets", () => {
    useMultiplayerStore.getState().setDisplayName("TestPlayer");
    expect(useMultiplayerStore.getState().displayName).toBe("TestPlayer");
  });

  it("does not persist connectionStatus or activePlayerId", () => {
    useMultiplayerStore.getState().setConnectionStatus("connected");
    expect(useMultiplayerStore.getState().connectionStatus).toBe("connected");
    useMultiplayerStore.getState().setActivePlayerId(1);
    expect(useMultiplayerStore.getState().activePlayerId).toBe(1);
  });

  it("setActivePlayerId updates activePlayerId", () => {
    useMultiplayerStore.getState().setActivePlayerId(1);
    expect(useMultiplayerStore.getState().activePlayerId).toBe(1);
    useMultiplayerStore.getState().setActivePlayerId(null);
    expect(useMultiplayerStore.getState().activePlayerId).toBeNull();
  });

  it("derives Two-Headed Giant defaults from the registry metadata", () => {
    expect(FORMAT_DEFAULTS.TwoHeadedGiant).toBe(
      formatMetadata("TwoHeadedGiant")?.default_config,
    );
    for (const metadata of Object.values(FORMAT_DEFAULTS)) {
      expect(FORMAT_DEFAULTS[metadata.format]).toBe(
        formatMetadata(metadata.format)?.default_config,
      );
    }
  });

  it("migrates official persisted server addresses to the configured deployment default", () => {
    expect(
      migrateOfficialServerAddress(
        "wss://lobby.phase-rs.dev/ws",
        "wss://selfhost.example/ws",
      ),
    ).toBe("wss://selfhost.example/ws");
    expect(
      migrateOfficialServerAddress(
        "wss://us.phase-rs.dev/ws",
        "wss://selfhost.example/ws",
      ),
    ).toBe("wss://selfhost.example/ws");
  });

  it("does not migrate custom self-hosted server addresses", () => {
    expect(
      migrateOfficialServerAddress(
        "wss://play.example.com/ws",
        "wss://selfhost.example/ws",
      ),
    ).toBe("wss://play.example.com/ws");
  });

  // Every channel's broker is an official host. A returning preview browser
  // holds a persisted PRODUCTION address, and detectServerUrl honours any
  // stored address whose /health answers — production's does — so without this
  // it stays pinned to a lobby its build cannot handshake with.
  it("migrates the other channel's official lobby to this build's default", () => {
    expect(
      migrateOfficialServerAddress(
        "wss://lobby.phase-rs.dev/ws",
        "wss://lobby-preview.phase-rs.dev/ws",
      ),
    ).toBe("wss://lobby-preview.phase-rs.dev/ws");
    expect(
      migrateOfficialServerAddress(
        "wss://lobby-preview.phase-rs.dev/ws",
        "wss://lobby.phase-rs.dev/ws",
      ),
    ).toBe("wss://lobby.phase-rs.dev/ws");
  });

  // Both the v3 remap and the v6 source split run on an old blob, in that
  // order: the address is repointed at this channel's broker first, and the
  // result is an official address, so it yields no user source.
  it("re-runs the official-address migration for v2 stores (v2 -> v3)", () => {
    expect(
      migratePersistedMultiplayerState(
        { serverAddress: "wss://lobby.phase-rs.dev/ws" },
        2,
      ),
    ).toEqual({
      hostingServer: DEFAULT_MULTIPLAYER_SERVER_URL,
      userLobbySources: [],
    });
  });

  it("leaves a user-typed address alone across the v3 migration", () => {
    expect(
      migratePersistedMultiplayerState(
        { serverAddress: "wss://play.example.com/ws" },
        2,
      ),
    ).toEqual({
      hostingServer: "wss://play.example.com/ws",
      userLobbySources: [
        { url: "wss://play.example.com/ws", name: "play.example.com", origin: "user" },
      ],
    });
  });

  it("does not re-run the official-address remap for a v3 store", () => {
    expect(
      migratePersistedMultiplayerState(
        { serverAddress: "wss://lobby.phase-rs.dev/ws" },
        3,
      ),
    ).toEqual({
      hostingServer: "wss://lobby.phase-rs.dev/ws",
      userLobbySources: [],
    });
  });

  // v5 -> v6: the single address splits into "where I host" plus "what I
  // browse". A hand-typed address is both; a built-in one is only the first,
  // because it is already derived as a preset source every session.
  it("migrates a custom v5 serverAddress into hostingServer plus one user source", () => {
    expect(
      migratePersistedMultiplayerState(
        { serverAddress: "wss://play.example.com/ws", displayName: "Tester" },
        5,
      ),
    ).toEqual({
      displayName: "Tester",
      hostingServer: "wss://play.example.com/ws",
      userLobbySources: [
        { url: "wss://play.example.com/ws", name: "play.example.com", origin: "user" },
      ],
    });
  });

  it("migrates an official v5 serverAddress without adding a user source", () => {
    expect(migrateServerAddressToSources("wss://lobby.phase-rs.dev/ws")).toEqual({
      hostingServer: "wss://lobby.phase-rs.dev/ws",
      userLobbySources: [],
    });
    expect(migrateServerAddressToSources(DEFAULT_MULTIPLAYER_SERVER_URL)).toEqual({
      hostingServer: DEFAULT_MULTIPLAYER_SERVER_URL,
      userLobbySources: [],
    });
  });

  it("migrates the None sentinel to a null hosting server", () => {
    expect(migrateServerAddressToSources("")).toEqual({
      hostingServer: null,
      userLobbySources: [],
    });
  });

  it("migrates a malformed stored address to this build's default", () => {
    expect(migrateServerAddressToSources("wss:")).toEqual({
      hostingServer: DEFAULT_MULTIPLAYER_SERVER_URL,
      userLobbySources: [],
    });
    expect(migrateServerAddressToSources(undefined)).toEqual({
      hostingServer: DEFAULT_MULTIPLAYER_SERVER_URL,
      userLobbySources: [],
    });
  });

  it("does not re-migrate a store already at v6", () => {
    const blob = {
      hostingServer: "wss://play.example.com/ws",
      userLobbySources: [
        { url: "wss://play.example.com/ws", name: "play.example.com", origin: "user" },
      ],
    };
    expect(migratePersistedMultiplayerState(blob, 6)).toEqual(blob);
  });

  // v6 -> v7: tournament bearer credentials leave localStorage. A pre-v7 blob
  // that persisted them has them stripped; every other field is preserved.
  it("strips tournament credentials from a pre-v7 store (v6 -> v7)", () => {
    const migrated = migratePersistedMultiplayerState(
      {
        hostingServer: "wss://play.example.com/ws",
        userLobbySources: [],
        tournamentCredentials: {
          TOUR01: { organizerToken: "secret", updatedAt: 1 },
        },
      },
      6,
    ) as Record<string, unknown>;

    expect(migrated.tournamentCredentials).toBeUndefined();
    expect(migrated.hostingServer).toBe("wss://play.example.com/ws");
  });

  // The strip must survive the early return the `version < 6` serverAddress arm
  // takes — a pre-v6 blob carrying BOTH a legacy address and credentials.
  it("strips credentials even when the legacy serverAddress arm runs (v5 -> v7)", () => {
    const migrated = migratePersistedMultiplayerState(
      {
        serverAddress: "wss://play.example.com/ws",
        tournamentCredentials: { TOUR01: { playerToken: "secret", updatedAt: 1 } },
      },
      5,
    ) as Record<string, unknown>;

    expect(migrated.tournamentCredentials).toBeUndefined();
    expect(migrated.hostingServer).toBe("wss://play.example.com/ws");
  });

  it("drops malformed persisted user sources on hydration", () => {
    const normalized = normalizeUserLobbySources([
      { url: "wss://keep.example/ws", name: "keep.example", origin: "user" },
      // Not a user entry: presets are rebuilt per session, never hydrated.
      { url: "wss://lobby.phase-rs.dev/ws", name: "lobby.phase-rs.dev", origin: "official" },
      { url: "not a url", name: "junk", origin: "user" },
      { url: "wss://keep.example/ws", name: "dupe", origin: "user" },
      "nonsense",
    ]);

    expect(normalized).toEqual([
      { url: "wss://keep.example/ws", name: "keep.example", origin: "user" },
    ]);
  });

  it("trims a hydrated blob to the same cap the add path enforces", () => {
    const persisted = Array.from({ length: MAX_USER_LOBBY_SOURCES + 1 }, (_, i) => ({
      url: `wss://s${i}.example/ws`,
      name: `s${i}.example`,
      origin: "user",
    }));

    expect(normalizeUserLobbySources(persisted)).toHaveLength(MAX_USER_LOBBY_SOURCES);
    expect(normalizeUserLobbySources("not an array")).toEqual([]);
  });

  it("forwards a legacy 'On' loop-detection choice to Interactive", () => {
    expect(
      migrateLegacyLoopDetectionOn({
        format: "Commander",
        loopDetection: { type: "On" },
      }),
    ).toEqual({ format: "Commander", loopDetection: { type: "Interactive" } });
  });

  it("leaves Off/Interactive loop-detection choices unchanged", () => {
    expect(
      migrateLegacyLoopDetectionOn({ format: "Commander", loopDetection: { type: "Off" } }),
    ).toEqual({ format: "Commander", loopDetection: { type: "Off" } });
    expect(
      migrateLegacyLoopDetectionOn({
        format: "Commander",
        loopDetection: { type: "Interactive" },
      }),
    ).toEqual({ format: "Commander", loopDetection: { type: "Interactive" } });
  });

  it("passes through a null lastHostConfig unchanged", () => {
    expect(migrateLegacyLoopDetectionOn(null)).toBeNull();
  });

  it("rebuilds legacy host configurations from current engine defaults", () => {
    const normalized = normalizeRememberedHostConfig({
      format: "Commander",
      formatConfig: {
        format: "Commander",
        starting_life: 25,
        deck_size: 100,
        commander_damage_threshold: 19,
        allow_debug_actions: true,
        uses_commander: false,
      },
      playerCount: 2,
      matchType: "Bo3",
      loopDetection: { type: "On" },
      isPublic: false,
      startWhenFull: false,
      ranked: true,
      aiSeats: [{ seatIndex: 1, difficulty: "Hard", deckName: "Deck" }],
    });

    expect(normalized).toEqual({
      format: "Commander",
      formatConfig: {
        ...FORMAT_DEFAULTS.Commander,
        starting_life: 25,
        commander_damage_threshold: 19,
        allow_debug_actions: true,
      },
      savedCustomFormatId: null,
      playerCount: 2,
      matchType: "Bo3",
      loopDetection: { type: "Interactive" },
      isPublic: false,
      startWhenFull: false,
      ranked: false,
      aiSeats: [{ seatIndex: 1, difficulty: "Hard", deckName: "Deck" }],
    });
  });

  it("keeps a remembered Tournament loop-detection choice", () => {
    const normalized = normalizeRememberedHostConfig({
      format: "Commander",
      loopDetection: { type: "Tournament" },
    });

    expect(normalized?.loopDetection).toEqual({ type: "Tournament" });
    expect(
      normalizeRememberedHostConfig({ format: "Commander", loopDetection: { type: "Unknown" } })
        ?.loopDetection,
    ).toEqual({ type: "Off" });
  });

  it("restores a remembered poison-counter threshold for a format with an individual threshold", () => {
    const normalized = normalizeRememberedHostConfig({
      format: "Commander",
      formatConfig: { format: "Commander", poison_counter_threshold: 15 },
    });

    expect(normalized?.formatConfig.poison_counter_threshold).toBe(15);
    // Reach guard: the rest of the config still comes from the defaults.
    expect(normalized?.formatConfig.starting_life).toBe(FORMAT_DEFAULTS.Commander.starting_life);
  });

  it("ignores a remembered poison-counter threshold for Two-Headed Giant's team poison", () => {
    const normalized = normalizeRememberedHostConfig({
      format: "TwoHeadedGiant",
      formatConfig: { format: "TwoHeadedGiant", poison_counter_threshold: 15 },
    });

    expect(normalized?.format).toBe("TwoHeadedGiant");
    expect(normalized?.formatConfig.poison_counter_threshold).toBeNull();
  });

  it("keeps a remembered archenemy seat for the Archenemy family", () => {
    const normalized = normalizeRememberedHostConfig({
      format: "Archenemy",
      formatConfig: { format: "Archenemy", archenemy_player: 2 },
      playerCount: 4,
    });

    expect(normalized?.formatConfig.archenemy_player).toBe(2);
    // Reach guard: the rest of the config still comes from the defaults.
    expect(normalized?.formatConfig.starting_life).toBe(FORMAT_DEFAULTS.Archenemy.starting_life);
  });

  it("clamps a stranded remembered archenemy seat to the resolved table", () => {
    const normalized = normalizeRememberedHostConfig({
      format: "Archenemy",
      formatConfig: { format: "Archenemy", archenemy_player: 5 },
      playerCount: 3,
    });

    expect(normalized?.playerCount).toBe(3);
    expect(normalized?.formatConfig.archenemy_player).toBe(2);
  });

  it("ignores a remembered archenemy seat outside the Archenemy family", () => {
    const normalized = normalizeRememberedHostConfig({
      format: "Commander",
      formatConfig: { format: "Commander", archenemy_player: 1 },
      playerCount: 2,
    });

    expect(normalized?.format).toBe("Commander");
    expect(normalized?.formatConfig.archenemy_player).toBe(
      FORMAT_DEFAULTS.Commander.archenemy_player,
    );
  });

  it("drops unknown persisted format names instead of indexing inherited object keys", () => {
    expect(normalizeRememberedHostConfig({ format: "toString" })).toBeNull();
  });

  // ── Custom-format rehydration ────────────────────────────────────────
  //
  // Before the Custom branch existed, `isKnownFormat` was false for every
  // "Custom:<id>" string and this function returned null for the ENTIRE
  // remembered config — player count, AI seats, privacy, all of it — whenever
  // the player's last hosted game used a custom format. That is silent data
  // loss, and these tests are what fail if the branch is reverted.

  /** The `FormatConfig` the engine's resolver derives from `savedRules()`. */
  function customFormatConfigFixture() {
    return {
      format: "Custom:0",
      starting_life: 20,
      min_players: 2,
      max_players: 4,
      deck_size: { type: "Minimum", data: 60 },
      singleton: false,
      command_zone: false,
      commander_damage_threshold: null,
      poison_counter_threshold: 10,
      range_of_influence: null,
      team_based: false,
      uses_commander: false,
      supplies_fixed_deck: false,
      sideboard_policy: { type: "Limited", data: 15 },
      default_deck_copy_limit: { type: "UpTo", data: 4 },
      allow_debug_actions: false,
      custom_rules: {
        id: 0,
        structural: {
          starting_life: 20,
          min_players: 2,
          max_players: 4,
          deck_size: { type: "Minimum", data: 60 },
          singleton: false,
          command_zone_mode: "Disabled",
          range_of_influence: null,
          team_based: false,
          sideboard_policy: { type: "Limited", data: 15 },
          default_deck_copy_limit: { type: "UpTo", data: 4 },
        },
        legality: {
          legal_sets: null,
          banned: [],
          restricted: [],
          legacy: {
            mana_burn: "Modern",
            damage_timing: "Modern",
            wish_scope: "PostM10SideboardOnly",
            legend_rule_scope: "Modern",
          },
        },
      },
    };
  }

  function seedSavedCustomFormat(id: string): void {
    localStorage.setItem(
      "phase-custom-formats",
      JSON.stringify([
        {
          id,
          name: "House Rules",
          savedAt: 1,
          def: {
            rules: customFormatConfigFixture().custom_rules,
            label: "House Rules",
            short_label: "HOU",
            description: "60-card minimum, 2–4 players, 20 life",
            reprint_policy: null,
            printing_fidelity: "NotApplicable",
          },
        },
      ]),
    );
  }

  function persistedCustomHostConfig(overrides: Record<string, unknown> = {}) {
    return {
      format: "Custom:0",
      formatConfig: customFormatConfigFixture(),
      savedCustomFormatId: "saved-1",
      playerCount: 3,
      matchType: "Bo1",
      loopDetection: { type: "Off" },
      isPublic: false,
      startWhenFull: false,
      ranked: false,
      aiSeats: [{ seatIndex: 1, difficulty: "Hard", deckName: null }],
      ...overrides,
    };
  }

  it("rehydrates a remembered custom-format config instead of discarding it", () => {
    seedSavedCustomFormat("saved-1");

    const normalized = normalizeRememberedHostConfig(persistedCustomHostConfig());

    // The assertion that flips if the Custom branch is removed: this was `null`.
    expect(normalized).not.toBeNull();
    expect(normalized?.format).toBe("Custom:0");
    expect(normalized?.savedCustomFormatId).toBe("saved-1");
    expect(normalized?.formatConfig).toEqual(customFormatConfigFixture());
    // ...and the format-independent tail ran, so nothing else was lost either.
    expect(normalized?.playerCount).toBe(3);
    expect(normalized?.isPublic).toBe(false);
    expect(normalized?.aiSeats).toEqual([
      { seatIndex: 1, difficulty: "Hard", deckName: null },
    ]);
  });

  it("round-trips a remembered AI seat's deckId and rejects a non-string one", () => {
    seedSavedCustomFormat("saved-1");

    const normalized = normalizeRememberedHostConfig(
      persistedCustomHostConfig({
        aiSeats: [
          { seatIndex: 1, difficulty: "Hard", deckName: null, deckId: "Precon Deck" },
          { seatIndex: 2, difficulty: "Easy", deckName: null, deckId: "Random" },
          { seatIndex: 3, difficulty: "Easy", deckName: null, deckId: 7 },
        ],
      }),
    );

    expect(normalized?.aiSeats).toEqual([
      { seatIndex: 1, difficulty: "Hard", deckName: null, deckId: "Precon Deck" },
      { seatIndex: 2, difficulty: "Easy", deckName: null, deckId: "Random" },
    ]);
  });

  it("keeps a remembered custom config carrying the removed experimental-dungeons key", () => {
    seedSavedCustomFormat("saved-1");
    // Persisted before the flag was removed: every field plus the stale key.
    const legacyConfig = {
      ...customFormatConfigFixture(),
      allow_experimental_dungeons: true,
    };

    const normalized = normalizeRememberedHostConfig(
      persistedCustomHostConfig({ formatConfig: legacyConfig }),
    );

    // The setup survives with the stale key ignored — not discarded.
    expect(normalized).not.toBeNull();
    expect(normalized?.format).toBe("Custom:0");
    expect(normalized?.formatConfig).toEqual(
      expect.objectContaining(customFormatConfigFixture()),
    );
    // ...and the format-independent tail ran, so nothing else was lost either.
    expect(normalized?.playerCount).toBe(3);
    expect(normalized?.isPublic).toBe(false);
    expect(normalized?.aiSeats).toEqual([
      { seatIndex: 1, difficulty: "Hard", deckName: null },
    ]);
  });

  it("clamps a remembered custom-format player count to the format's own seats", () => {
    seedSavedCustomFormat("saved-1");
    // The shared tail must clamp against the CUSTOM config's max_players (4),
    // not a registry default that does not exist for this format.
    expect(
      normalizeRememberedHostConfig(persistedCustomHostConfig({ playerCount: 9 }))?.playerCount,
    ).toBe(4);
  });

  it("drops a remembered custom format whose saved definition was deleted", () => {
    // Nothing seeded: the definition is gone (deleted, or another device).
    expect(normalizeRememberedHostConfig(persistedCustomHostConfig())).toBeNull();
  });

  it("drops a remembered custom format with no saved-definition id to resolve", () => {
    seedSavedCustomFormat("saved-1");
    expect(
      normalizeRememberedHostConfig(persistedCustomHostConfig({ savedCustomFormatId: null })),
    ).toBeNull();
  });

  it("drops a remembered custom format whose stored config fails the shape check", () => {
    seedSavedCustomFormat("saved-1");
    const { deck_size: _dropped, ...missingDeckSize } = customFormatConfigFixture();
    expect(
      normalizeRememberedHostConfig(
        persistedCustomHostConfig({ formatConfig: missingDeckSize }),
      ),
    ).toBeNull();
  });

  it("drops a remembered custom format whose config contradicts its own rules id", () => {
    seedSavedCustomFormat("saved-1");
    // `format: "Custom:7"` with `custom_rules.id: 0` is exactly what the
    // engine's `validate_custom_rules_consistency` rejects; the client mirror
    // must not accept it either.
    expect(
      normalizeRememberedHostConfig(
        persistedCustomHostConfig({
          format: "Custom:7",
          formatConfig: { ...customFormatConfigFixture(), format: "Custom:7" },
        }),
      ),
    ).toBeNull();
  });

  it("migrates v4 persisted settings before a stale format shape reaches hosting", () => {
    expect(
      migratePersistedMultiplayerState(
        {
          lastHostConfig: {
            format: "Commander",
            formatConfig: { deck_size: 100 },
            playerCount: 2,
            matchType: "Bo1",
            loopDetection: { type: "Off" },
            isPublic: true,
            startWhenFull: true,
            ranked: false,
            aiSeats: [],
          },
        },
        4,
      ),
    ).toEqual({
      lastHostConfig: {
        format: "Commander",
        formatConfig: FORMAT_DEFAULTS.Commander,
        savedCustomFormatId: null,
        playerCount: 2,
        matchType: "Bo1",
        loopDetection: { type: "Off" },
        isPublic: true,
        startWhenFull: true,
        ranked: false,
        aiSeats: [],
      },
    });
  });

  it("does not re-migrate a store already at v5", () => {
    const state = { lastHostConfig: { format: "Commander", loopDetection: { type: "On" } } };
    expect(migratePersistedMultiplayerState(state, 5)).toBe(state);
  });

  it("normalizes current-version persisted host settings during hydration", async () => {
    localStorage.setItem(
      "phase-multiplayer",
      JSON.stringify({
        state: {
          lastHostConfig: {
            format: "Commander",
            formatConfig: { deck_size: 100 },
            playerCount: 2,
            matchType: "Bo1",
            loopDetection: { type: "Off" },
            isPublic: true,
            startWhenFull: true,
            ranked: false,
            aiSeats: [],
          },
        },
        version: 5,
      }),
    );

    await useMultiplayerStore.persist.rehydrate();

    expect(useMultiplayerStore.getState().lastHostConfig?.formatConfig).toEqual(
      FORMAT_DEFAULTS.Commander,
    );
  });

  // `connectionMode` is the one persisted key whose ABSENCE is meaningful: it is
  // the sentinel that means "never chosen", which is what lets the page fall back
  // to deriving the mode from `hostingServer`. A junk value must therefore land on
  // `null` and not merely survive the spread — if it did, a corrupted blob would
  // read as a deliberate choice and permanently override the fallback.
  it.each([
    ["a junk string", "peer-to-peer"],
    ["a non-string", 7],
    ["null", null],
  ])("hydrates %s connection mode as never-chosen", async (_label, stored) => {
    localStorage.setItem(
      "phase-multiplayer",
      JSON.stringify({ state: { connectionMode: stored }, version: 6 }),
    );

    await useMultiplayerStore.persist.rehydrate();

    expect(useMultiplayerStore.getState().connectionMode).toBeNull();
  });

  it.each(["server", "p2p"] as const)(
    "hydrates a stored %s connection mode as a real choice",
    async (stored) => {
      localStorage.setItem(
        "phase-multiplayer",
        JSON.stringify({ state: { connectionMode: stored }, version: 6 }),
      );

      await useMultiplayerStore.persist.rehydrate();

      expect(useMultiplayerStore.getState().connectionMode).toBe(stored);
    },
  );

  it.each([
    ["a string", "yes"],
    ["a number", 1],
    ["null", null],
  ])("hydrates %s remembered pod listing choice as never chosen", async (_label, stored) => {
    localStorage.setItem(
      "phase-multiplayer",
      JSON.stringify({ state: { lastPodListingPublic: stored }, version: 6 }),
    );

    await useMultiplayerStore.persist.rehydrate();

    expect(useMultiplayerStore.getState().lastPodListingPublic).toBeNull();
  });

  it.each([true, false])(
    "hydrates a stored %s pod listing choice",
    async (stored) => {
      localStorage.setItem(
        "phase-multiplayer",
        JSON.stringify({ state: { lastPodListingPublic: stored }, version: 6 }),
      );

      await useMultiplayerStore.persist.rehydrate();

      expect(useMultiplayerStore.getState().lastPodListingPublic).toBe(stored);
    },
  );

  // displayName is a user-facing string; a non-string persisted value (number,
  // object, null, etc.) must keep the current name rather than reaching
  // host/join/tournament flows where a truthy non-string would pass falsy-only
  // guards and cause downstream .trim() crashes.
  it.each([
    ["a number", 42],
    ["an object", { not: "a string" }],
    ["null", null],
    ["a missing key", undefined],
    ["an array", ["not", "a", "string"]],
  ])("preserves the current displayName when persisted value is %s", async (_label, stored) => {
    act(() => useMultiplayerStore.getState().setDisplayName("ExistingPlayer"));
    localStorage.setItem(
      "phase-multiplayer",
      JSON.stringify({ state: { displayName: stored }, version: 7 }),
    );

    await useMultiplayerStore.persist.rehydrate();

    expect(useMultiplayerStore.getState().displayName).toBe("ExistingPlayer");
    expect(typeof useMultiplayerStore.getState().displayName).toBe("string");
  });

  it.each([
    ["a valid name", "TestPlayer"],
    ["an empty string", ""],
    ["a name with spaces", "Test Player"],
    ["a unicode name", "Tëst Pläyer"],
  ])("hydrates %s displayName correctly", async (_label, stored) => {
    act(() => useMultiplayerStore.getState().setDisplayName("ExistingPlayer"));
    localStorage.setItem(
      "phase-multiplayer",
      JSON.stringify({ state: { displayName: stored }, version: 7 }),
    );

    await useMultiplayerStore.persist.rehydrate();

    expect(useMultiplayerStore.getState().displayName).toBe(stored);
    expect(typeof useMultiplayerStore.getState().displayName).toBe("string");
  });

  it("persists displayName", () => {
    act(() => useMultiplayerStore.getState().setDisplayName("PersistedName"));

    const persisted = JSON.parse(localStorageItems.get("phase-multiplayer") ?? "null");
    expect(persisted?.state?.displayName).toBe("PersistedName");
  });

  it("persists the remembered pod listing choice", () => {
    act(() => useMultiplayerStore.getState().rememberPodListingPublic(false));

    const persisted = JSON.parse(localStorageItems.get("phase-multiplayer") ?? "null");
    expect(persisted?.state?.lastPodListingPublic).toBe(false);
  });

  it("strips AI seats from team-based server host settings", async () => {
    useMultiplayerStore.getState().startHosting(
      hostingSettings({
        formatConfig: FORMAT_DEFAULTS.TwoHeadedGiant,
        aiSeats: [{ seatIndex: 1, difficulty: "Hard", deckName: null }],
      }),
      {
        main_deck: ["Forest"],
        sideboard: [],
        commander: [],
      },
      HOST_URL,
    );

    await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
    const frame = JSON.parse(socketMocks.send.mock.calls[0][0] as string) as {
      data: { ai_seats: unknown[] };
    };
    expect(frame.data.ai_seats).toEqual([]);
  });

  it("passes AI seats through for non-team server host settings", async () => {
    const aiSeats = [{ seatIndex: 1, difficulty: "Hard", deckName: null }];
    useMultiplayerStore.getState().startHosting(
      hostingSettings({ aiSeats }),
      {
        main_deck: ["Forest"],
        sideboard: [],
        commander: ["Goreclaw, Terror of Qal Sisma"],
      },
      HOST_URL,
    );

    await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
    const frame = JSON.parse(socketMocks.send.mock.calls[0][0] as string) as {
      data: { ai_seats: unknown[] };
    };
    expect(frame.data.ai_seats).toEqual(aiSeats);
  });

  it("sends each AI seat's resolved deck but never its client-only deckId", async () => {
    const deck = { type: "DeckList" as const, data: { main_deck: ["Forest"], sideboard: [], commander: [] } };
    useMultiplayerStore.getState().startHosting(
      hostingSettings({
        aiSeats: [
          { seatIndex: 1, difficulty: "Hard", deckName: null, deckId: "Precon Deck", deck },
          { seatIndex: 2, difficulty: "Easy", deckName: null, deckId: "Random" },
        ],
      }),
      {
        main_deck: ["Forest"],
        sideboard: [],
        commander: ["Goreclaw, Terror of Qal Sisma"],
      },
      HOST_URL,
    );

    await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
    const frame = JSON.parse(socketMocks.send.mock.calls[0][0] as string) as {
      data: { ai_seats: unknown[] };
    };
    expect(frame.data.ai_seats).toEqual([
      { seatIndex: 1, difficulty: "Hard", deckName: null, deck },
      { seatIndex: 2, difficulty: "Easy", deckName: null },
    ]);
  });

  it("sends the declared bracket tier on the host deck and each AI seat's deck", async () => {
    const seatDeck = {
      type: "DeckList" as const,
      data: { main_deck: ["Forest"], sideboard: [], commander: [], bracket_tier: "cedh" as const },
    };
    useMultiplayerStore.getState().startHosting(
      hostingSettings({
        aiSeats: [{ seatIndex: 1, difficulty: "CEDH", deckName: null, deck: seatDeck }],
      }),
      { main_deck: ["Forest"], sideboard: [], commander: [], bracket_tier: "cedh" },
      HOST_URL,
    );

    await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
    const frame = JSON.parse(socketMocks.send.mock.calls[0][0] as string) as {
      type: string;
      data: {
        deck: { bracket_tier?: string };
        ai_seats: { deck: { data: { bracket_tier?: string } } }[];
      };
    };
    expect(frame.type).toBe("CreateGameWithSettings");
    expect(frame.data.deck.bracket_tier).toBe("cedh");
    expect(frame.data.ai_seats[0].deck.data.bracket_tier).toBe("cedh");
  });

  it.each(["server", "p2p"] as const)("carries owner printings through %s hosting without changing nonprinting sections", async (transport) => {
    const printings = [
      { section: "main_deck" as const, name: "Forest", count: 1, printing: { set_code: "lea", collector_number: "001" } },
      { section: "companion" as const, name: "Companion", count: 1, printing: { set_code: "iko", collector_number: "002" } },
    ];
    const deck = {
      main_deck: ["Forest"], sideboard: ["Island"], commander: ["Commander"],
      planar_deck: ["Plane"], scheme_deck: ["Scheme"], bracket_tier: "cedh" as const,
      companion: ["Companion"], signature_spell: ["Spell"], sticker_sheets: ["Stickers"],
      attraction_deck: ["Attraction"], contraption_deck: ["Contraption"], printings,
    };
    const aiDeck = { type: "DeckList" as const, data: deck };
    const settings = hostingSettings({
      aiSeats: [{ seatIndex: 1, difficulty: "Hard", deckName: null, deck: aiDeck }],
    });
    // Hosting hands off every deck list (upstream #10446); the printings ride beside them unchanged.
    const expected = { ...deck };
    if (transport === "server") {
      useMultiplayerStore.getState().startHosting(settings, deck, HOST_URL);
      await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
      const frame = JSON.parse(socketMocks.send.mock.calls[0][0] as string);
      expect(frame.data.deck).toEqual(expected);
      expect(frame.data.ai_seats[0].deck).toEqual(aiDeck);
    } else {
      expect(await useMultiplayerStore.getState().startP2PHostingSession(settings, deck, { brokerUrl: null })).toBe(true);
      const calls = vi.mocked(P2PHostAdapter).mock.calls;
      expect(calls[calls.length - 1][0]).toMatchObject({ player: expected });
      expect(p2pMocks.applySeatMutation).toHaveBeenCalledWith({
        type: "SetKind",
        data: { seatIndex: 1, expectedKind: { type: "WaitingHuman" }, kind: { type: "Ai", data: { difficulty: "Hard", deck: aiDeck } } },
      });
    }
  });

  it("leaves the host deck's bracket tier off the frame when none is declared", async () => {
    useMultiplayerStore.getState().startHosting(
      hostingSettings(),
      { main_deck: ["Forest"], sideboard: [], commander: [] },
      HOST_URL,
    );

    await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
    const frame = JSON.parse(socketMocks.send.mock.calls[0][0] as string) as {
      data: { deck: Record<string, unknown> };
    };
    expect(frame.data.deck).not.toHaveProperty("bracket_tier");
    expect(frame.data.deck).not.toHaveProperty("combo_declaration");
  });

  it("sends the owner's combo answer on the host deck and each AI seat's deck", async () => {
    const hostAnswer = { kind: "none_intended" } as const;
    const seatAnswer = { kind: "intended", window: "early_game" } as const;
    useMultiplayerStore.getState().startHosting(
      hostingSettings({
        aiSeats: [{
          seatIndex: 1,
          difficulty: "Medium",
          deckName: null,
          deck: {
            type: "DeckList",
            data: { main_deck: ["Forest"], sideboard: [], commander: [], combo_declaration: seatAnswer },
          },
        }],
      }),
      { main_deck: ["Forest"], sideboard: [], commander: [], combo_declaration: hostAnswer },
      HOST_URL,
    );

    await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
    const frame = JSON.parse(socketMocks.send.mock.calls[0][0] as string) as {
      data: {
        deck: { combo_declaration?: unknown };
        ai_seats: { deck: { data: { combo_declaration?: unknown } } }[];
      };
    };
    expect(frame.data.deck.combo_declaration).toEqual(hostAnswer);
    expect(frame.data.ai_seats[0].deck.data.combo_declaration).toEqual(seatAnswer);
  });

  describe("host deck hand-off carries every DeckData list", () => {
    const BASE_DECK = { main_deck: ["Forest"], sideboard: [], commander: [] };
    const SAMPLES: Record<DeckListField, string[]> = {
      main_deck: ["Forest", "Island"],
      sideboard: ["Negate"],
      commander: ["Goreclaw, Terror of Qal Sisma"],
      companion: ["Lurrus of the Dream-Den"],
      attraction_deck: ["Balloon Stand"],
      planar_deck: ["Academy at Tolaria West"],
      scheme_deck: ["A Display of My Dark Power"],
      contraption_deck: ["Accessories to Murder"],
      sticker_sheets: ["Vampire Champion Fury", "Wild Ogre Bupkis"],
      signature_spell: ["Chain Lightning"],
    };

    /** The `{ player, opponent, ai_decks }` the store handed the P2P host adapter. */
    function p2pHandOff(): { player: Record<string, unknown>; opponent: unknown } {
      const { calls } = vi.mocked(P2PHostAdapter).mock;
      const handOff: unknown = calls[calls.length - 1][0];
      if (typeof handOff !== "object" || handOff === null || !("player" in handOff) || !("opponent" in handOff)) {
        throw new Error("the P2P host adapter was not handed a deck list");
      }
      const { player, opponent } = handOff;
      if (typeof player !== "object" || player === null) {
        throw new Error("the P2P host adapter was not handed a host deck");
      }
      return { player: { ...player }, opponent };
    }

    it.each(DECK_LIST_FIELDS)("server host carries %s", async (field) => {
      useMultiplayerStore
        .getState()
        .startHosting(hostingSettings(), { ...BASE_DECK, [field]: SAMPLES[field] }, HOST_URL);

      await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
      const frame = JSON.parse(socketMocks.send.mock.calls[0][0] as string) as {
        type: string;
        data: { deck: Record<string, unknown> };
      };
      expect(frame.type).toBe("CreateGameWithSettings");
      expect(frame.data.deck[field]).toEqual(SAMPLES[field]);
    });

    it.each(DECK_LIST_FIELDS)("P2P host carries %s", async (field) => {
      const ok = await useMultiplayerStore
        .getState()
        .startP2PHostingSession(
          hostingSettings(),
          { ...BASE_DECK, [field]: SAMPLES[field] },
          { brokerUrl: null },
        );

      expect(ok).toBe(true);
      const payload = p2pHandOff();
      expect(payload.player[field]).toEqual(SAMPLES[field]);
      expect(payload.opponent).toEqual({
        main_deck: [],
        sideboard: [],
        commander: [],
        planar_deck: [],
        scheme_deck: [],
      });
    });

    it("sends a deck without the optional lists byte-for-byte as before", async () => {
      // The input spelled as `MultiplayerPage` spells it: `ExpandedDeck`
      // always carries empty companion, signature-spell and sticker lists.
      const deck = {
        ...expandParsedDeck({ main: [{ count: 1, name: "Forest" }], sideboard: [] }),
        bracket_tier: "core" as const,
      };
      expect(deck).toHaveProperty("companion", []);
      expect(deck).toHaveProperty("signature_spell", []);
      expect(deck).toHaveProperty("sticker_sheets", []);
      const legacyBytes =
        '{"main_deck":["Forest"],"sideboard":[],"commander":[],"planar_deck":[],"scheme_deck":[],"bracket_tier":"core"}';

      useMultiplayerStore.getState().startHosting(hostingSettings(), deck, HOST_URL);
      await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
      expect(socketMocks.send.mock.calls[0][0] as string).toContain(`"deck":${legacyBytes},`);

      const ok = await useMultiplayerStore
        .getState()
        .startP2PHostingSession(hostingSettings(), deck, { brokerUrl: null });
      expect(ok).toBe(true);
      expect(JSON.stringify(p2pHandOff().player)).toBe(legacyBytes);
    });
  });

  it("saves server-host metadata with the reconnect token while waiting for players", async () => {
    useMultiplayerStore.getState().startHosting(
      hostingSettings(),
      {
        main_deck: ["Forest"],
        sideboard: [],
        commander: ["Goreclaw, Terror of Qal Sisma"],
      },
      HOST_URL,
    );

    await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
    emitServerMessage("GameCreated", {
      game_code: "ABCDE",
      player_token: "host-token",
      full_key: { game_code: "ABCDE", generation: 1 },
    });

    expect(loadWsSession()).toMatchObject({
      gameCode: "ABCDE",
      playerToken: "host-token",
      fullKey: { game_code: "ABCDE", generation: 1 },
      serverUrl: "ws://localhost:8787",
      hostIsPublic: true,
      hostSession: {
        formatConfig: FORMAT_DEFAULTS.Commander,
        timerSeconds: null,
        matchType: "Bo1",
      },
    });
  });

  it("resumes a saved server-host room and receives joined-seat updates", async () => {
    saveWsSession({
      gameCode: "ABCDE",
      playerToken: "host-token",
      fullKey: { game_code: "ABCDE", generation: 1 },
      serverUrl: "ws://localhost:8787",
      timestamp: Date.now(),
      hostIsPublic: true,
      hostSession: {
        formatConfig: FORMAT_DEFAULTS.Commander,
        timerSeconds: null,
        matchType: "Bo1",
      },
    });

    expect(useMultiplayerStore.getState().resumeServerHosting()).toBe(true);

    await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
    expect(JSON.parse(socketMocks.send.mock.calls[0][0] as string)).toEqual({
      type: "Reconnect",
      data: {
        game_code: "ABCDE",
        player_token: "host-token",
        full_key: { game_code: "ABCDE", generation: 1 },
      },
    });

    const slots: PlayerSlot[] = [
      { playerId: 0, name: "Host", kind: { type: "HostHuman" } },
      { playerId: 1, name: "Guest", kind: { type: "JoinedHuman" } },
    ];
    emitServerMessage("GameCreated", {
      game_code: "ABCDE",
      player_token: "host-token",
      full_key: { game_code: "ABCDE", generation: 1 },
    });
    emitServerMessage("PlayerSlotsUpdate", { slots });

    await waitFor(() => {
      expect(useMultiplayerStore.getState()).toMatchObject({
        hostingStatus: "waiting",
        hostGameCode: "ABCDE",
        hostIsPublic: true,
        hostSession: {
          formatConfig: FORMAT_DEFAULTS.Commander,
          timerSeconds: null,
          matchType: "Bo1",
        },
        playerSlots: slots,
      });
    });
  });

  it("does not resume ordinary in-game websocket sessions as pregame hosts", async () => {
    saveWsSession({
      gameCode: "ABCDE",
      playerToken: "host-token",
      fullKey: { game_code: "ABCDE", generation: 1 },
      serverUrl: "ws://localhost:8787",
      timestamp: Date.now(),
    });

    expect(useMultiplayerStore.getState().resumeServerHosting()).toBe(false);
    expect(socketMocks.send).not.toHaveBeenCalled();
  });

  describe("hosted AI sleeve bindings", () => {
    const custom = "a".repeat(64);
    const latest = "b".repeat(64);
    const deck = { main_deck: ["Forest"], sideboard: [], commander: [] };
    const aiDeck = {
      type: "DeckList" as const,
      data: { ...deck, sleeve: { type: "Pattern" as const, pattern: "Panel" as const, color: "#171e2a" } },
    };
    const host: PlayerSlot = { playerId: 0, name: "Host", kind: { type: "HostHuman" } };
    const waiting = (playerId: number): PlayerSlot =>
      ({ playerId, name: "", kind: { type: "WaitingHuman" } });
    const ai = (playerId: number, choice: DeckChoice = aiDeck): PlayerSlot =>
      ({ playerId, name: "AI", kind: { type: "Ai", data: { difficulty: "Hard", deck: choice } } });
    const created = {
      game_code: "ABCDE",
      player_token: "host-token",
      full_key: { game_code: "ABCDE", generation: 1 },
    };
    const selectAi = (seatIndex: number, hashes: string[], choice: DeckChoice = aiDeck) =>
      useMultiplayerStore.getState().seatMutateAsync({
        type: "SetKind", data: { seatIndex, kind: ai(seatIndex, choice).kind },
      }, hashes);

    async function createServerRoom(settings = hostingSettings()) {
      useMultiplayerStore.getState().startHosting(settings, deck, HOST_URL);
      await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
      emitServerMessage("GameCreated", created);
    }

    function gameBindings() {
      const gameId = useMultiplayerStore.getState().pendingGameRoute?.match(/^\/game\/([^?]+)/)?.[1];
      expect(gameId).toBeTruthy();
      const persisted = JSON.parse(localStorage.getItem("phase-local-game-sleeves") ?? "[]");
      return persisted.find(([id]: [string, unknown]) => id === gameId)?.[1];
    }

    it.each(["server", "immediate server", "p2p"] as const)("binds the initial AI selection at the %s host handoff", async (transport) => {
      const seat = transport === "immediate server" ? 1 : 2;
      const settings = hostingSettings({
        ...(transport === "immediate server" && { formatConfig: { ...FORMAT_DEFAULTS.Commander, max_players: 2 } }),
        aiSeats: [{ seatIndex: seat, difficulty: "Hard", deckName: null, deck: aiDeck }],
        localSleeves: { 0: [latest], [seat]: [custom] },
      });
      if (transport !== "p2p") {
        await createServerRoom(settings);
        const frame = socketMocks.send.mock.calls[0][0] as string;
        expect(JSON.parse(frame).data.ai_seats[0].deck).toEqual(aiDeck);
        expect(frame).not.toContain(custom);
        if (transport === "server") {
          emitServerMessage("PlayerSlotsUpdate", { slots: [host, waiting(1), ai(2)] });
        }
        emitServerMessage("GameStarted", {});
      } else {
        expect(await useMultiplayerStore.getState().startP2PHostingSession(settings, deck, { brokerUrl: null })).toBe(true);
        expect(p2pMocks.applySeatMutation.mock.calls[0]?.[0]).toMatchObject({
          data: { seatIndex: 2, kind: { data: { deck: aiDeck } } },
        });
        expect(JSON.stringify(p2pMocks.applySeatMutation.mock.calls[0])).not.toContain(custom);
        p2pMocks.getPlayerSlots.mockReturnValueOnce([host, waiting(1), ai(2)]);
        await useMultiplayerStore.getState().seatMutateAsync({ type: "Start" });
      }
      expect(gameBindings()).toEqual({ 0: [latest], [seat]: [custom] });
    });

    it.each(["server", "p2p"] as const)("binds the latest identical-wire retry at immediate %s start", async (transport) => {
      const slots = [host, ai(1)];
      if (transport === "server") {
        await createServerRoom();
        emitServerMessage("PlayerSlotsUpdate", { slots: [host, waiting(1)] });
        await selectAi(1, [custom]);
        emitServerMessage("PlayerSlotsUpdate", { slots });
        await selectAi(1, [latest]);
        expect(socketMocks.send.mock.lastCall?.[0]).toBe(socketMocks.send.mock.calls.at(-2)?.[0]);
        expect(socketMocks.send.mock.lastCall?.[0]).not.toContain(latest);
        emitServerMessage("GameStarted", {});
      } else {
        expect(await useMultiplayerStore.getState().startP2PHostingSession(hostingSettings(), deck, { brokerUrl: null })).toBe(true);
        p2pMocks.getPlayerSlots.mockReturnValue(slots);
        try {
          await selectAi(1, [custom]);
          await selectAi(1, [latest]);
          expect(p2pMocks.applySeatMutation.mock.calls.at(-1)).toEqual(p2pMocks.applySeatMutation.mock.calls.at(-2));
          await useMultiplayerStore.getState().seatMutateAsync({ type: "Start" });
        } finally {
          p2pMocks.getPlayerSlots.mockReturnValue([]);
        }
      }
      expect(gameBindings()).toEqual({ 1: [latest] });
    });

    it("binds a SetKind first observed in the reconnect snapshot after restoring the room", async () => {
      await createServerRoom();
      emitServerMessage("PlayerSlotsUpdate", { slots: [host, waiting(1)] });
      await selectAi(1, [custom]);
      const savedRoom = loadWsSession();
      expect(savedRoom?.hostSession?.aiSleeves).toBeDefined();

      vi.useFakeTimers();
      try {
        socketMocks.currentWs!.onclose!();
        // Rehydrate the room and drop the stale slot view before the re-dial.
        useMultiplayerStore.setState({ hostSession: savedRoom!.hostSession!, playerSlots: [] });
        await vi.advanceTimersByTimeAsync(1000);
        expect(JSON.parse(socketMocks.send.mock.lastCall![0] as string)).toMatchObject({ type: "Reconnect" });
        emitServerMessage("GameCreated", created);
        emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1)] });
        emitServerMessage("GameStarted", {});
      } finally {
        vi.useRealTimers();
      }
      expect(gameBindings()).toEqual({ 1: [custom] });
    });

    it("keeps the second submission through a publication for the first", async () => {
      await createServerRoom();
      emitServerMessage("PlayerSlotsUpdate", { slots: [host, waiting(1), waiting(2)] });
      await selectAi(1, [custom]);
      await selectAi(2, [latest]);
      emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1), waiting(2)] });
      emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1), ai(2)] });
      emitServerMessage("GameStarted", {});
      expect(gameBindings()).toEqual({ 1: [custom], 2: [latest] });
    });

    it("binds the latest same-seat selection after both server publications", async () => {
      const secondDeck = { ...aiDeck, data: { ...aiDeck.data, main_deck: ["Island"] } };
      const thirdDeck = { ...aiDeck, data: { ...aiDeck.data, main_deck: ["Mountain"] } };
      await createServerRoom();
      emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1)] });

      await selectAi(1, [custom], secondDeck);
      await selectAi(1, [latest], thirdDeck);
      emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1, secondDeck)] });
      emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1, thirdDeck)] });
      await useMultiplayerStore.getState().seatMutateAsync({ type: "Start" });
      emitServerMessage("GameStarted", {});

      expect(gameBindings()).toEqual({ 1: [latest] });
    });

    it("binds the latest same-seat selection after a hashless intermediate publication", async () => {
      const secondDeck = { ...aiDeck, data: { ...aiDeck.data, main_deck: ["Island"] } };
      const thirdDeck = { ...aiDeck, data: { ...aiDeck.data, main_deck: ["Mountain"] } };
      await createServerRoom();
      emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1)] });
      await selectAi(1, [custom]);
      emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1)] });

      await selectAi(1, [], secondDeck);
      await selectAi(1, [latest], thirdDeck);
      emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1, secondDeck)] });
      emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1, thirdDeck)] });
      await useMultiplayerStore.getState().seatMutateAsync({ type: "Start" });
      emitServerMessage("GameStarted", {});

      expect(gameBindings()).toEqual({ 1: [latest] });
    });

    it("binds the published AI sleeves when reconnect bootstraps into the started game", async () => {
      await createServerRoom();
      emitServerMessage("PlayerSlotsUpdate", { slots: [host, waiting(1), waiting(2)] });
      await selectAi(1, [custom]);
      await selectAi(2, [latest]);
      emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1), ai(2)] });
      await useMultiplayerStore.getState().seatMutateAsync({ type: "Start" });
      expect(JSON.parse(socketMocks.send.mock.lastCall![0] as string))
        .toMatchObject({ type: "SeatMutate", data: { mutation: { type: "Start" } } });
      const savedRoom = loadWsSession();

      vi.useFakeTimers();
      try {
        socketMocks.currentWs!.onclose!();
        useMultiplayerStore.setState({ hostSession: savedRoom!.hostSession!, playerSlots: [] });
        await vi.advanceTimersByTimeAsync(1000);
        expect(JSON.parse(socketMocks.send.mock.lastCall![0] as string)).toMatchObject({ type: "Reconnect" });
        emitServerMessage("GameStarted", {});
      } finally {
        vi.useRealTimers();
      }

      expect(gameBindings()).toEqual({ 1: [custom], 2: [latest] });
    });

    it("withholds AI images when started-game reconnect cannot confirm a seat removal", async () => {
      await createServerRoom(hostingSettings({ localSleeves: { 0: [latest] } }));
      emitServerMessage("PlayerSlotsUpdate", { slots: [host, waiting(1), ai(2)] });
      await selectAi(2, [custom]);
      emitServerMessage("PlayerSlotsUpdate", { slots: [host, waiting(1), ai(2)] });
      await useMultiplayerStore.getState().startLobbyWithCurrentPlayers();
      expect(socketMocks.send.mock.calls.slice(-2).map(([frame]) => JSON.parse(frame as string)))
        .toEqual([
          { type: "SeatMutate", data: { mutation: { type: "Remove", data: { seatIndex: 1 } } } },
          { type: "SeatMutate", data: { mutation: { type: "Start" } } },
        ]);
      const savedRoom = loadWsSession();

      vi.useFakeTimers();
      try {
        socketMocks.currentWs!.onclose!();
        useMultiplayerStore.setState({ hostSession: savedRoom!.hostSession!, playerSlots: [] });
        await vi.advanceTimersByTimeAsync(1000);
        expect(JSON.parse(socketMocks.send.mock.lastCall![0] as string)).toMatchObject({ type: "Reconnect" });
        emitServerMessage("GameStarted", {});
      } finally {
        vi.useRealTimers();
      }

      expect(gameBindings()).toEqual({ 0: [latest] });
    });

    it.each(["Remove", "Start Now"] as const)("recovers a dropped removal submitted through %s", async (entry) => {
      await createServerRoom(hostingSettings({
        formatConfig: { ...FORMAT_DEFAULTS.Commander, max_players: 4 },
      }));
      const before = [host, ai(1), waiting(2), ai(3)];
      emitServerMessage("PlayerSlotsUpdate", { slots: before });
      await selectAi(1, [latest]);
      await selectAi(3, [custom]);
      emitServerMessage("PlayerSlotsUpdate", { slots: before });

      const tile = render(createElement(MemoryRouter, null, createElement(HostControlTile)));
      const controls = within(tile.container);
      const start = controls.getByRole("button", { name: "Start Now" });
      const picker = controls.getAllByRole("combobox")[1];
      const commands = () => socketMocks.send.mock.calls.map(([frame]) => JSON.parse(frame as string))
        .filter(({ type }) => type === "SeatMutate" || type === "Reconnect");
      const openSocket = socketMocks.currentWs;
      vi.useFakeTimers();
      try {
        if (entry === "Start Now") {
          await act(async () => fireEvent.click(start));
          expect(commands().slice(-2)).toEqual([
            { type: "SeatMutate", data: { mutation: { type: "Remove", data: { seatIndex: 2 } } } },
            { type: "SeatMutate", data: { mutation: { type: "Start" } } },
          ]);
          act(() => emitServerMessage("Error", { message: "Seat mutation failed: NotFull" }));
        } else {
          await act(() => useMultiplayerStore.getState().seatMutateAsync({
            type: "Remove", data: { seatIndex: 2 },
          }));
        }
        expect(picker).toBeDisabled();
        expect(start).toBeDisabled();
        await act(() => vi.advanceTimersByTimeAsync(9_999));
        expect(commands().some(({ type }) => type === "Reconnect")).toBe(false);
        await act(() => vi.advanceTimersByTimeAsync(1));
        expect(socketMocks.currentWs).toBe(openSocket);
        expect(commands().at(-1)).toEqual({
          type: "Reconnect",
          data: { game_code: created.game_code, player_token: created.player_token, full_key: created.full_key },
        });
        expect(useMultiplayerStore.getState().hostSession?.aiSleeves).toMatchObject({ 1: { hashes: [latest] } });
        expect(loadWsSession()?.hostSession?.aiSleeves?.[3]).toBeUndefined();

        act(() => emitServerMessage("PlayerSlotsUpdate", { slots: before }));
        expect(start).toBeDisabled();
        act(() => emitServerMessage("GameCreated", created));
        expect(start).toBeDisabled();
        act(() => emitServerMessage("PlayerSlotsUpdate", { slots: before }));
        expect(start).toBeEnabled();
        expect(picker).toBeEnabled();

        // The delayed shrink must not revive the discarded image on the shifted seat.
        act(() => emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1), ai(2)] }));
        expect(useMultiplayerStore.getState().hostSession?.aiSleeves?.[2]).toBeUndefined();
        const replacement = "c".repeat(64);
        await act(() => selectAi(2, [replacement]));
        expect(commands().at(-1)?.data.mutation.type).toBe("SetKind");
        await act(async () => fireEvent.click(controls.getByRole("button", { name: "Start Game" })));
        expect(commands().at(-1)).toEqual({ type: "SeatMutate", data: { mutation: { type: "Start" } } });
        act(() => emitServerMessage("GameStarted", {}));
        expect(gameBindings()).toEqual({ 1: [latest], 2: [replacement] });
      } finally {
        tile.unmount();
        vi.useRealTimers();
      }
    });

    it.each([false, true])("recovers the older lobby without overwriting another room (late removal publication=%s)", async (latePublication) => {
      await createServerRoom(hostingSettings({
        formatConfig: { ...FORMAT_DEFAULTS.Commander, max_players: 3 },
      }));
      const before = [host, ai(1), waiting(2)];
      const after = [host, ai(1)];
      emitServerMessage("PlayerSlotsUpdate", { slots: before });
      const tile = render(createElement(MemoryRouter, null, createElement(HostControlTile)));
      const controls = within(tile.container);
      const picker = controls.getAllByRole("combobox")[1];

      vi.useFakeTimers();
      try {
        await act(() => useMultiplayerStore.getState().seatMutateAsync({
          type: "Remove", data: { seatIndex: 2 },
        }));
        expect(picker).toBeDisabled();
        const newerRoom = {
          ...loadWsSession()!,
          gameCode: "FGHIJ",
          fullKey: { game_code: "FGHIJ", generation: 2 },
          playerToken: "newer-room-token",
          timestamp: Date.now(),
        };
        saveWsSession(newerRoom);
        await act(() => vi.advanceTimersByTimeAsync(10_000));
        expect(JSON.parse(socketMocks.send.mock.lastCall![0] as string))
          .toMatchObject({ type: "Reconnect", data: { game_code: created.game_code } });

        if (latePublication) act(() => emitServerMessage("PlayerSlotsUpdate", { slots: after }));
        act(() => emitServerMessage("GameCreated", created));
        act(() => emitServerMessage("PlayerSlotsUpdate", { slots: after }));
        expect(picker).toBeEnabled();
        expect(controls.getByRole("button", { name: "Start Game" })).toBeEnabled();
        expect(loadWsSession()).toEqual(newerRoom);
      } finally {
        tile.unmount();
        vi.useRealTimers();
      }
    });

    it("renews the lobby's expired resume record when the layout refresh succeeds", async () => {
      await createServerRoom(hostingSettings({
        formatConfig: { ...FORMAT_DEFAULTS.Commander, max_players: 3 },
      }));
      const before = [host, ai(1), waiting(2)];
      const after = [host, ai(1)];
      emitServerMessage("PlayerSlotsUpdate", { slots: before });

      vi.useFakeTimers();
      try {
        await act(() => useMultiplayerStore.getState().seatMutateAsync({
          type: "Remove", data: { seatIndex: 2 },
        }));
        // The record ages past its TTL while the connected lobby stays live.
        saveWsSession({ ...loadWsSession()!, timestamp: Date.now() - WS_SESSION_TTL_MS - 1 });
        await act(() => vi.advanceTimersByTimeAsync(10_000));
        act(() => emitServerMessage("GameCreated", created));
        act(() => emitServerMessage("PlayerSlotsUpdate", { slots: after }));
        expect(useMultiplayerStore.getState().hostSession?.sleeveRemovals ?? []).toEqual([]);
        expect(loadWsSession()).toMatchObject({ gameCode: created.game_code, playerToken: created.player_token });
      } finally {
        vi.useRealTimers();
      }
    });

    it("discards identical AI images when an unexplained shrink removes one copy", async () => {
      await createServerRoom();
      const before = [host, ai(1), ai(2)];
      emitServerMessage("PlayerSlotsUpdate", { slots: before });
      await selectAi(1, [latest]);
      await selectAi(2, [custom]);
      emitServerMessage("PlayerSlotsUpdate", { slots: before });

      emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1)] });
      emitServerMessage("GameStarted", {});
      expect(gameBindings()).toBeUndefined();
    });

    it("releases a removal on a same-size reconnect snapshot without discarding images", async () => {
      await createServerRoom();
      const before = [host, ai(1), ai(2)];
      emitServerMessage("PlayerSlotsUpdate", { slots: before });
      await selectAi(1, [latest]);
      await selectAi(2, [custom]);
      emitServerMessage("PlayerSlotsUpdate", { slots: before });

      vi.useFakeTimers();
      try {
        await useMultiplayerStore.getState().seatMutateAsync({ type: "Remove", data: { seatIndex: 1 } });
        socketMocks.currentWs!.onclose!();
        await vi.advanceTimersByTimeAsync(1_000);
        expect(JSON.parse(socketMocks.send.mock.lastCall![0] as string)).toMatchObject({ type: "Reconnect" });
        emitServerMessage("GameCreated", created);
        emitServerMessage("PlayerSlotsUpdate", { slots: before });
        expect(useMultiplayerStore.getState().hostSession?.sleeveRemovals).toBeUndefined();
        const sent = socketMocks.send.mock.calls.length;
        await vi.advanceTimersByTimeAsync(10_000);
        expect(socketMocks.send.mock.calls.slice(sent).map(([frame]) => JSON.parse(frame as string).type))
          .not.toContain("Reconnect");
        emitServerMessage("GameStarted", {});
        expect(gameBindings()).toEqual({ 1: [latest], 2: [custom] });
      } finally {
        vi.useRealTimers();
      }
    });

    it("discards a refused removal before reconciling the next removal", async () => {
      await createServerRoom();
      emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1), ai(2), waiting(3)] });
      await selectAi(1, ["c".repeat(64)]);
      await selectAi(2, [custom]);
      const guest: PlayerSlot = { playerId: 3, name: "Guest", kind: { type: "JoinedHuman" } };
      vi.useFakeTimers();
      try {
        await useMultiplayerStore.getState().seatMutateAsync({
          type: "Remove", data: { seatIndex: 3 },
        });
        emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1), ai(2), guest] });
        emitServerMessage("Error", { message: "Seat mutation failed: SeatClaimed" });
        const sent = socketMocks.send.mock.calls.length;
        await vi.advanceTimersByTimeAsync(10_000);
        expect(socketMocks.send.mock.calls.slice(sent).map(([frame]) => JSON.parse(frame as string).type))
          .not.toContain("Reconnect");
      } finally {
        vi.useRealTimers();
      }
      await useMultiplayerStore.getState().seatMutateAsync({
        type: "Remove", data: { seatIndex: 1 },
      });
      emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1), { ...guest, playerId: 2 }] });
      emitServerMessage("GameStarted", {});
      expect(gameBindings()).toEqual({ 1: [custom] });
    });

    it("remaps duplicate AI bindings when reconnect first observes the removal", async () => {
      await createServerRoom();
      emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1), ai(2), ai(3)] });
      await selectAi(1, ["c".repeat(64)]);
      await selectAi(2, [custom]);
      await selectAi(3, [latest]);
      await useMultiplayerStore.getState().seatMutateAsync({
        type: "Remove", data: { seatIndex: 1 },
      });
      const savedRoom = loadWsSession();

      vi.useFakeTimers();
      try {
        socketMocks.currentWs!.onclose!();
        useMultiplayerStore.setState({ hostSession: savedRoom!.hostSession!, playerSlots: [] });
        await vi.advanceTimersByTimeAsync(1000);
        expect(JSON.parse(socketMocks.send.mock.lastCall![0] as string)).toMatchObject({ type: "Reconnect" });
        emitServerMessage("GameCreated", created);
        emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1), ai(2)] });
        emitServerMessage("GameStarted", {});
      } finally {
        vi.useRealTimers();
      }
      expect(gameBindings()).toEqual({ 1: [custom], 2: [latest] });
    });

    it("keeps only unaffected AI images when reconnect observes fewer removals than pending", async () => {
      await createServerRoom(hostingSettings({
        formatConfig: { ...FORMAT_DEFAULTS.Commander, max_players: 6 },
        startWhenFull: true,
      }));
      const before = [host, ai(1), waiting(2), ai(3), ai(4), waiting(5)];
      emitServerMessage("PlayerSlotsUpdate", { slots: before });
      const unaffected = "c".repeat(64);
      await selectAi(1, [unaffected]);
      await selectAi(3, [custom]);
      await selectAi(4, [latest]);
      emitServerMessage("PlayerSlotsUpdate", { slots: before });
      await useMultiplayerStore.getState().startLobbyWithCurrentPlayers();
      const savedRoom = loadWsSession();
      expect(savedRoom?.hostSession?.sleeveRemovals).toEqual([5, 2]);

      vi.useFakeTimers();
      try {
        socketMocks.currentWs!.onclose!();
        useMultiplayerStore.setState({ hostSession: savedRoom!.hostSession!, playerSlots: [] });
        await vi.advanceTimersByTimeAsync(1_000);
        expect(JSON.parse(socketMocks.send.mock.lastCall![0] as string)).toMatchObject({ type: "Reconnect" });
        emitServerMessage("GameCreated", created);
        // Only the lower waiting seat was removed. Both identical AI decks have shifted.
        emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1), ai(2), ai(3), waiting(4)] });
        emitServerMessage("PlayerSlotsUpdate", {
          slots: [host, ai(1), ai(2), ai(3), { playerId: 4, name: "Guest", kind: { type: "JoinedHuman" } }],
        });
        emitServerMessage("GameStarted", {});
      } finally {
        vi.useRealTimers();
      }
      expect(gameBindings()).toEqual({ 1: [unaffected] });
    });

    it.each([false, true])("preserves an unaffected AI binding after a waiting seat removal (ambiguous=%s)", async (ambiguous) => {
      await createServerRoom();
      const before = ambiguous ? [host, waiting(1), waiting(2)] : [host, waiting(1)];
      await selectAi(before.length, [custom]);
      emitServerMessage("PlayerSlotsUpdate", { slots: [...before, ai(before.length)] });
      if (!ambiguous) {
        await useMultiplayerStore.getState().seatMutateAsync({ type: "Remove", data: { seatIndex: 1 } });
      }
      // With two matching waiting seats, this snapshot cannot identify the removed seat.
      const seat = before.length - 1;
      emitServerMessage("PlayerSlotsUpdate", { slots: [...before.slice(0, -1), ai(seat)] });
      emitServerMessage("GameStarted", {});
      expect(gameBindings()).toEqual({ [seat]: [custom] });
    });

    it.each<DeckChoice>([{ type: "Named", data: "Catalog deck" }, { type: "Random" }])(
      "does not bind a custom image to a $type AI deck", async (choice) => {
        await createServerRoom();
        await selectAi(1, [custom]);
        emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1, choice)] });
        emitServerMessage("GameStarted", {});
        expect(gameBindings()).toBeUndefined();
      },
    );

    it("refuses a deck edit until the earlier server seat removal is published", async () => {
      const island = { ...aiDeck, data: { ...aiDeck.data, main_deck: ["Island"] } };
      const islandImage = "c".repeat(64);
      await createServerRoom(hostingSettings({
        formatConfig: { ...FORMAT_DEFAULTS.Commander, max_players: 4 },
      }));
      const before = [host, waiting(1), ai(2), ai(3)];
      emitServerMessage("PlayerSlotsUpdate", { slots: before });
      await selectAi(2, [custom]);
      await selectAi(3, [latest]);
      emitServerMessage("PlayerSlotsUpdate", { slots: before });

      render(createElement(MemoryRouter, null, createElement(HostControlTile)));
      expect(screen.getAllByRole("combobox")[1]).toBeEnabled();
      await act(() => useMultiplayerStore.getState().seatMutateAsync({ type: "Remove", data: { seatIndex: 1 } }));
      const sent = socketMocks.send.mock.calls.length;
      await expect(selectAi(2, [islandImage], island)).rejects.toThrow("Wait for the seat removal");
      await expect(useMultiplayerStore.getState()
        .seatMutateAsync({ type: "Remove", data: { seatIndex: 2 } })).rejects.toThrow("Wait for the seat removal");
      expect(socketMocks.send).toHaveBeenCalledTimes(sent);
      expect(screen.getAllByRole("combobox")[1]).toBeDisabled();

      act(() => emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1), ai(2)] }));
      expect(screen.getAllByRole("combobox")[1]).toBeEnabled();
      await act(() => selectAi(2, [islandImage], island));
      expect(socketMocks.send).toHaveBeenCalledTimes(sent + 1);
      act(() => {
        emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1), ai(2, island)] });
        emitServerMessage("GameStarted", {});
      });
      expect(gameBindings()).toEqual({ 1: [custom], 2: [islandImage] });
    });

    it.each(["pinned", "ambiguous", "deleted"] as const)("switches directly to the first identical AI deck from the %s selection", async (selection) => {
      const parsed = detectAndParseDeck("Deck\n1 Forest");
      const first: AiDeckCandidate = {
        id: "saved:First", name: "First", source: { type: "saved" }, deck: parsed,
        coveragePct: 100, archetype: null, bracket: null, declaredBracket: null,
        comboDeclaration: { kind: "undeclared" },
      };
      const second = { ...first, id: "saved:Second", name: "Second" };
      aiCatalog.candidates = [first, second];
      localStorage.setItem(DECK_METADATA_KEY, JSON.stringify({
        First: { addedAt: 1, sleeve: { choice: { custom }, updatedAt: 1 } },
        Second: { addedAt: 1, sleeve: { choice: { custom: latest }, updatedAt: 1 } },
      }));
      const shared = { ...aiDeck, data: { ...deck, sleeve: sleeveRef({ ...DEFAULT_SLEEVE, custom })! } };
      try {
        await createServerRoom(hostingSettings({
          aiSeats: [{
            seatIndex: 1, difficulty: "Hard", deckName: null, deck: shared,
            ...(selection !== "ambiguous" && { deckId: second.id }),
          }],
          localSleeves: { 1: [latest] },
        }));
        expect(socketMocks.send.mock.lastCall?.[0]).not.toContain(second.id);
        emitServerMessage("PlayerSlotsUpdate", { slots: [host, ai(1, shared)] });
        expect(useMultiplayerStore.getState().hostingStatus).toBe("waiting");
        const tile = render(createElement(MemoryRouter, null, createElement(HostControlTile)));
        const controls = within(tile.container);
        let picker = controls.getAllByRole("combobox")[1];
        expect(picker).toHaveValue(selection === "ambiguous" ? "" : second.id);
        if (selection === "deleted") {
          aiCatalog.candidates = [first];
          tile.rerender(createElement(MemoryRouter, null, createElement(HostControlTile)));
          picker = controls.getAllByRole("combobox")[1];
          expect(picker).toHaveValue("");
        }
        const sent = socketMocks.send.mock.calls.length;
        fireEvent.change(picker, { target: { value: first.id } });
        await waitFor(() => expect(socketMocks.send).toHaveBeenCalledTimes(sent + 1));
        expect(socketMocks.send.mock.lastCall?.[0]).not.toContain(first.id);
        expect(picker).toHaveValue(first.id);
        act(() => emitServerMessage("GameStarted", {}));
        expect(gameBindings()).toEqual({ 1: [custom] });
      } finally {
        aiCatalog.candidates = [];
      }
    });

    describe.each(["server", "p2p"] as const)("%s duplicate AI decks", (transport) => {
      function publish(slots: PlayerSlot[]) {
        if (transport === "server") emitServerMessage("PlayerSlotsUpdate", { slots });
        else p2pMocks.getPlayerSlots.mockReturnValue(slots);
      }

      async function hostRoom(settings = hostingSettings()) {
        if (transport === "server") await createServerRoom(settings);
        else expect(await useMultiplayerStore.getState()
          .startP2PHostingSession(settings, deck, { brokerUrl: null })).toBe(true);
      }

      async function start() {
        if (transport === "server") emitServerMessage("GameStarted", {});
        else await useMultiplayerStore.getState().seatMutateAsync({ type: "Start" });
      }

      afterEach(() => p2pMocks.getPlayerSlots.mockReturnValue([]));

      it("keeps both local images when the initial public deck and sleeve are identical", async () => {
        const slots = [host, waiting(1), ai(2), ai(3)];
        if (transport === "p2p") p2pMocks.getPlayerSlots.mockReturnValue(slots);
        await hostRoom(hostingSettings({
          aiSeats: [2, 3].map((seatIndex) => ({
            seatIndex, difficulty: "Hard", deckName: null, deck: aiDeck,
          })),
          localSleeves: { 2: [custom], 3: [latest] },
        }));
        publish(slots);
        await start();
        expect(gameBindings()).toEqual({ 2: [custom], 3: [latest] });
      });

      it("clears only the seat that submits a pattern-only selection", async () => {
        const slots = [host, ai(1), ai(2)];
        await hostRoom();
        publish(slots);
        await selectAi(1, [custom]);
        await selectAi(2, [latest]);
        await selectAi(1, []);
        publish(slots);
        await start();
        expect(gameBindings()).toEqual({ 2: [latest] });
      });

      it.each(["waiting", "ai"] as const)("keeps each surviving image after removing an earlier %s seat", async (removed) => {
        await hostRoom();
        const before = [host, removed === "waiting" ? waiting(1) : ai(1), ai(2), ai(3)];
        publish(before);
        if (removed === "ai") await selectAi(1, ["c".repeat(64)]);
        await selectAi(2, [custom]);
        await selectAi(3, [latest]);
        publish(before);
        const after = [host, ai(1), ai(2)];
        if (transport === "p2p") publish(after);
        await useMultiplayerStore.getState().seatMutateAsync({
          type: "Remove", data: { seatIndex: 1 },
        });
        if (transport === "server") publish(after);
        await start();
        expect(gameBindings()).toEqual({ 1: [custom], 2: [latest] });
      });
    });

  });

  it("removes pregame host metadata once the server starts the game", async () => {
    useMultiplayerStore.getState().startHosting(
      hostingSettings(),
      {
        main_deck: ["Forest"],
        sideboard: [],
        commander: ["Goreclaw, Terror of Qal Sisma"],
      },
      HOST_URL,
    );
    await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
    emitServerMessage("GameCreated", {
      game_code: "ABCDE",
      player_token: "host-token",
      full_key: { game_code: "ABCDE", generation: 1 },
    });

    emitServerMessage("GameStarted", {});

    expect(loadWsSession()).toMatchObject({
      gameCode: "ABCDE",
      playerToken: "host-token",
      fullKey: { game_code: "ABCDE", generation: 1 },
      serverUrl: "ws://localhost:8787",
    });
    expect(loadWsSession()?.hostSession).toBeUndefined();
  });

  describe("the lobby host's started-game session", () => {
    const deck = { main_deck: ["Forest"], sideboard: [], commander: ["Goreclaw, Terror of Qal Sisma"] };
    const startedGame = { gameCode: "ABCDE", playerToken: "host-token" };
    const failSessionKey = (method: "getItem" | "setItem", name: string) => {
      const real = localStorage[method] as (...args: string[]) => string | null | void;
      return vi.spyOn(localStorage, method).mockImplementation(((key: string, value?: string) => {
        if (key === WS_SESSION_STORAGE_KEY) throw new DOMException(name, name);
        return real(key, value as string);
      }) as never);
    };
    async function hostUntilCreated(): Promise<void> {
      useMultiplayerStore.getState().startHosting(hostingSettings(), deck, HOST_URL);
      await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
      emitServerMessage("GameCreated", {
        game_code: "ABCDE",
        player_token: "host-token",
        full_key: { game_code: "ABCDE", generation: 1 },
      });
    }
    function storedHostSession(gameCode: string, timestamp = Date.now()) {
      return {
        gameCode,
        playerToken: "resumed-token",
        fullKey: { game_code: gameCode, generation: 1 },
        serverUrl: HOST_URL,
        timestamp,
        hostIsPublic: true,
        hostSession: { formatConfig: FORMAT_DEFAULTS.Commander, timerSeconds: null, matchType: "Bo1" as const },
      };
    }

    it("stays reachable when the store refuses the session write", async () => {
      const refuse = failSessionKey("setItem", "QuotaExceededError");
      try {
        await hostUntilCreated();
        emitServerMessage("GameStarted", {});
        expect(refuse.mock.calls.some(([key]) => key === WS_SESSION_STORAGE_KEY)).toBe(true);
        expect(useMultiplayerStore.getState().pendingGameRoute).toMatch(/^\/game\/[^?]+\?mode=host$/);
        expect(loadWsSession()).toMatchObject(startedGame);
      } finally {
        refuse.mockRestore();
      }
    });

    it("stays reachable when the store blocks reads and writes", async () => {
      const blockedGet = failSessionKey("getItem", "SecurityError");
      const blockedSet = failSessionKey("setItem", "SecurityError");
      try {
        await hostUntilCreated();
        emitServerMessage("GameStarted", {});
        const session = loadWsSession();
        expect(blockedGet.mock.calls.some(([key]) => key === WS_SESSION_STORAGE_KEY)).toBe(true);
        expect(session).toMatchObject(startedGame);
      } finally {
        blockedGet.mockRestore();
        blockedSet.mockRestore();
      }
    });

    it("stays reachable when the pregame session outlived the TTL", async () => {
      const t0 = Date.now();
      const now = vi.spyOn(Date, "now").mockReturnValue(t0);
      try {
        await hostUntilCreated();
        expect(loadWsSession()?.gameCode).toBe("ABCDE");
        now.mockReturnValue(t0 + WS_SESSION_TTL_MS + 1000);
        emitServerMessage("GameStarted", {});
        expect(useMultiplayerStore.getState().pendingGameRoute).toMatch(/^\/game\/[^?]+\?mode=host$/);
        expect(loadWsSession()).toMatchObject(startedGame);
      } finally {
        now.mockRestore();
      }
    });

    it("stays reachable when the stored pregame copy expired and the re-stamp is refused", async () => {
      const t0 = Date.now();
      const now = vi.spyOn(Date, "now").mockReturnValue(t0);
      let refuse: ReturnType<typeof failSessionKey> | undefined;
      try {
        await hostUntilCreated();
        expect(loadWsSession()?.gameCode).toBe("ABCDE");
        now.mockReturnValue(t0 + WS_SESSION_TTL_MS + 1000);
        refuse = failSessionKey("setItem", "QuotaExceededError");
        emitServerMessage("GameStarted", {});
        expect(loadWsSession()).toMatchObject(startedGame);
        expect(refuse.mock.calls.some(([key]) => key === WS_SESSION_STORAGE_KEY)).toBe(true);
      } finally {
        refuse?.mockRestore();
        now.mockRestore();
      }
    });

    it("re-stamps a resumed host session without its pregame metadata", async () => {
      const before = Date.now() - 1000;
      saveWsSession(storedHostSession("ABCDE", before));
      expect(useMultiplayerStore.getState().resumeServerHosting()).toBe(true);
      await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
      emitServerMessage("GameStarted", {});
      const session = loadWsSession();
      expect(session).toMatchObject({ gameCode: "ABCDE", playerToken: "resumed-token" });
      expect(session?.hostSession).toBeUndefined();
      expect(session!.timestamp).toBeGreaterThan(before);
    });

    function expectRestamped(gameCode: string, writtenAt: number): void {
      const session = loadWsSession();
      expect(session?.gameCode).toBe(gameCode);
      expect(session?.hostSession).toBeUndefined();
      expect(session!.timestamp).toBeGreaterThan(writtenAt);
    }
    function dialedFrame(): { type: string; data?: { game_code?: string } } {
      return JSON.parse(socketMocks.send.mock.lastCall![0] as string);
    }

    it("re-stamps the resumed game, not an earlier hosting's held session", async () => {
      await hostUntilCreated();
      expect(loadWsSession()?.gameCode).toBe("ABCDE");
      useMultiplayerStore.getState().cancelHosting();
      const before = Date.now() - 1000;
      saveWsSession(storedHostSession("FGHIJ", before));
      socketMocks.send.mockClear();
      expect(useMultiplayerStore.getState().resumeServerHosting()).toBe(true);
      await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
      expect(dialedFrame()).toMatchObject({ type: "Reconnect", data: { game_code: "FGHIJ" } });
      emitServerMessage("GameStarted", {});
      expectRestamped("FGHIJ", before);
    });

    it("re-stamps the game a dropped host socket's reconnect dialed", async () => {
      await hostUntilCreated();
      vi.useFakeTimers();
      try {
        const before = Date.now() - 1000;
        const { hostSession: _h, hostIsPublic: _p, ...otherPagesGame } = storedHostSession("FGHIJ", before);
        localStorage.setItem(WS_SESSION_STORAGE_KEY, JSON.stringify(otherPagesGame));
        socketMocks.send.mockClear();
        socketMocks.currentWs!.onclose!();
        await vi.advanceTimersByTimeAsync(1000);
        expect(dialedFrame()).toMatchObject({ type: "Reconnect", data: { game_code: "FGHIJ" } });
        emitServerMessage("GameStarted", {});
        expectRestamped("FGHIJ", before);
      } finally {
        vi.useRealTimers();
      }
    });

    it("re-stamps the game a failed create's reconnect dialed", async () => {
      await hostUntilCreated();
      useMultiplayerStore.setState({ hostingStatus: "idle", hostGameCode: null });
      vi.useFakeTimers();
      try {
        vi.mocked(openPhaseSocket).mockRejectedValueOnce(new Error("dial failed"));
        socketMocks.send.mockClear();
        useMultiplayerStore.getState().startHosting(hostingSettings(), deck, HOST_URL);
        const before = Date.now() - 1000;
        localStorage.setItem(WS_SESSION_STORAGE_KEY, JSON.stringify(storedHostSession("FGHIJ", before)));
        await vi.advanceTimersByTimeAsync(1000);
        expect(dialedFrame()).toMatchObject({ type: "Reconnect", data: { game_code: "FGHIJ" } });
        emitServerMessage("GameStarted", {});
        expectRestamped("FGHIJ", before);
      } finally {
        vi.useRealTimers();
      }
    });

    it("re-stamps nothing when a new hosting's GameCreated carries no full key", async () => {
      await hostUntilCreated();
      expect(loadWsSession()?.gameCode).toBe("ABCDE");
      socketMocks.send.mockClear();
      useMultiplayerStore.getState().startHosting(hostingSettings(), deck, HOST_URL);
      await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
      emitServerMessage("GameCreated", { game_code: "KLMNO", player_token: "lobby-token" });
      expect(useMultiplayerStore.getState().hostGameCode).toBe("KLMNO");
      emitServerMessage("GameStarted", {});
      expect(useMultiplayerStore.getState().pendingGameRoute).toMatch(/^\/game\/[^?]+\?mode=host$/);
      expect(loadWsSession()).toBeNull();
    });

    it.each(["before", "after"] as const)(
      "re-stamps the delivering socket's game while another host socket is live (%s that socket's GameCreated)",
      async (window) => {
        await hostUntilCreated();
        vi.useFakeTimers();
        try {
          const A = socketMocks.currentWs!;
          A.onclose!();
          const before = Date.now() - 1000;
          localStorage.setItem(WS_SESSION_STORAGE_KEY, JSON.stringify(storedHostSession("FGHIJ", before)));
          useMultiplayerStore.setState({ hostingStatus: "idle", hostGameCode: null });
          socketMocks.send.mockClear();
          expect(useMultiplayerStore.getState().resumeServerHosting()).toBe(true);
          await vi.advanceTimersByTimeAsync(0);
          const B = socketMocks.currentWs!;
          expect(B).not.toBe(A);
          expect(dialedFrame()).toMatchObject({ type: "Reconnect", data: { game_code: "FGHIJ" } });
          emitServerMessage("GameCreated", {
            game_code: "FGHIJ",
            player_token: "resumed-token",
            full_key: { game_code: "FGHIJ", generation: 1 },
          }, B);
          await vi.advanceTimersByTimeAsync(1000);
          const C = socketMocks.currentWs!;
          expect(C).not.toBe(B);
          expect(dialedFrame()).toMatchObject({ type: "Reconnect", data: { game_code: "ABCDE" } });
          expect(B.close).not.toHaveBeenCalled();
          if (window === "after") {
            emitServerMessage("GameCreated", {
              game_code: "ABCDE",
              player_token: "host-token",
              full_key: { game_code: "ABCDE", generation: 1 },
            }, C);
          }
          expect(loadWsSession()?.gameCode).toBe("FGHIJ");
          if (window === "after") {
            // A separate tab can still replace the stored record before B starts.
            saveWsSession(storedHostSession("ABCDE"));
          }
          emitServerMessage("GameStarted", {}, B);
          expect(useMultiplayerStore.getState().pendingGameRoute).toMatch(/^\/game\/[^?]+\?mode=host$/);
          expectRestamped("FGHIJ", before);
        } finally {
          vi.useRealTimers();
        }
      },
    );

    // GamePage's `lobbyProgress` arm makes this write while a server hosting session is live.
    async function resumeWhileAReconnects() {
      const A = socketMocks.currentWs!;
      A.onclose!();
      localStorage.setItem(WS_SESSION_STORAGE_KEY, JSON.stringify(storedHostSession("FGHIJ", Date.now() - 1000)));
      useMultiplayerStore.setState({ hostingStatus: "idle", hostGameCode: null });
      socketMocks.send.mockClear();
      expect(useMultiplayerStore.getState().resumeServerHosting()).toBe(true);
      await vi.advanceTimersByTimeAsync(0);
      const B = socketMocks.currentWs!;
      expect(dialedFrame()).toMatchObject({ type: "Reconnect", data: { game_code: "FGHIJ" } });
      emitServerMessage("GameCreated", {
        game_code: "FGHIJ",
        player_token: "resumed-token",
        full_key: { game_code: "FGHIJ", generation: 1 },
      }, B);
      return B;
    }
    const createdFor = (code: string, token: string) => ({
      game_code: code,
      player_token: token,
      full_key: { game_code: code, generation: 1 },
    });

    it.each([
      { route: "live", handsOff: "resumed" },
      { route: "live", handsOff: "reconnected" },
      { route: "dial", handsOff: "resumed" },
    ] as const)(
      "keeps the started game when a superseded host bring-up delivers GameCreated after the handoff ($route, $handsOff socket hands off)",
      async ({ route, handsOff }) => {
        await hostUntilCreated();
        vi.useFakeTimers();
        try {
          const B = await resumeWhileAReconnects();
          let release = () => {};
          if (route === "dial") {
            const openDefault = vi.mocked(openPhaseSocket).getMockImplementation()!;
            const gate = new Promise<void>((resolve) => { release = resolve; });
            vi.mocked(openPhaseSocket).mockImplementationOnce(async (...args) => {
              await gate;
              return openDefault(...args);
            });
          }
          const dialsBefore = vi.mocked(openPhaseSocket).mock.calls.length;
          await vi.advanceTimersByTimeAsync(1000);
          expect(vi.mocked(openPhaseSocket).mock.calls.length - dialsBefore).toBe(1);
          const C = route === "live" ? socketMocks.currentWs! : null;
          if (C) expect(C).not.toBe(B);
          const [handoff, stale] = handsOff === "resumed" ? [B, C] : [C!, B];
          const [startedCode, staleCode] = handsOff === "resumed" ? ["FGHIJ", "ABCDE"] : ["ABCDE", "FGHIJ"];
          emitServerMessage("GameStarted", {}, handoff);
          const routed = useMultiplayerStore.getState().pendingGameRoute;
          expect(routed).toMatch(/^\/game\/[^?]+\?mode=host$/);
          expect(loadWsSession()?.gameCode).toBe(startedCode);
          socketMocks.send.mockClear();
          const closedAtHandoff = C?.close.mock.calls.length ?? 0;
          release();
          await vi.advanceTimersByTimeAsync(0);
          const late = stale ?? socketMocks.currentWs!;
          expect(late).not.toBe(handoff);
          const framesAfterHandoff = socketMocks.send.mock.calls.length;
          const closedBeforeItsFrame = late.close.mock.calls.length;
          emitServerMessage("GameCreated", createdFor(staleCode, "stale-token"), late);
          expect(loadWsSession()?.gameCode).toBe(startedCode);
          expect(useMultiplayerStore.getState()).toMatchObject({ hostingStatus: "idle", hostGameCode: null, pendingGameRoute: routed });
          expect(late.close).toHaveBeenCalled();
          if (route === "dial") {
            expect(framesAfterHandoff).toBe(0);
            expect(closedBeforeItsFrame).toBe(1);
          } else if (stale === C) {
            expect(closedAtHandoff).toBe(1);
          }
        } finally {
          vi.useRealTimers();
        }
      },
    );

    it("does not answer from memory once another page removed the stored session", async () => {
      await hostUntilCreated();
      emitServerMessage("GameStarted", {});
      expect(loadWsSession()).toMatchObject(startedGame);
      localStorage.removeItem(WS_SESSION_STORAGE_KEY);
      expect(loadWsSession()).toBeNull();
    });

    it("does not resume a cancelled hosting whose session the store refused", async () => {
      const refuse = failSessionKey("setItem", "QuotaExceededError");
      try {
        await hostUntilCreated();
        expect(refuse.mock.calls.some(([key]) => key === WS_SESSION_STORAGE_KEY)).toBe(true);
        expect(loadWsSession()?.gameCode).toBe("ABCDE");
        useMultiplayerStore.getState().cancelHosting();
        expect(loadWsSession()).toBeNull();
        expect(useMultiplayerStore.getState().resumeServerHosting()).toBe(false);
      } finally {
        refuse.mockRestore();
      }
    });

    it("answers the landed re-stamp, not the refused pregame copy", async () => {
      const refuse = failSessionKey("setItem", "QuotaExceededError");
      try {
        await hostUntilCreated();
        expect(refuse.mock.calls.some(([key]) => key === WS_SESSION_STORAGE_KEY)).toBe(true);
      } finally {
        refuse.mockRestore();
      }
      emitServerMessage("GameStarted", {});
      const session = loadWsSession();
      expect(session).toMatchObject(startedGame);
      expect(session?.hostSession).toBeUndefined();
      localStorage.removeItem(WS_SESSION_STORAGE_KEY);
      expect(loadWsSession()).toBeNull();
    });

    it("does not answer a refused session once it outlives the TTL", async () => {
      const t0 = Date.now();
      const now = vi.spyOn(Date, "now").mockReturnValue(t0);
      const refuse = failSessionKey("setItem", "QuotaExceededError");
      try {
        await hostUntilCreated();
        expect(refuse.mock.calls.some(([key]) => key === WS_SESSION_STORAGE_KEY)).toBe(true);
        expect(loadWsSession()?.gameCode).toBe("ABCDE");
        now.mockReturnValue(t0 + WS_SESSION_TTL_MS + 1000);
        expect(loadWsSession()).toBeNull();
      } finally {
        refuse.mockRestore();
        now.mockRestore();
      }
    });
  });

  it("localizes a compatible LobbyOnly hosting refusal and sends setup for Full", async () => {
    const { default: appI18n } = await import("../../i18n");
    const { openPhaseSocket: realOpenPhaseSocket } =
      await vi.importActual<typeof import("../../services/openPhaseSocket")>("../../services/openPhaseSocket");
    const sockets: HostHandshakeSocket[] = [];
    class HostHandshakeSocket extends EventTarget {
      static OPEN = 1;
      readyState = HostHandshakeSocket.OPEN;
      onmessage: ((event: MessageEvent) => void) | null = null;
      send = vi.fn<(frame: string) => void>();
      close = vi.fn(() => { this.readyState = 3; });

      constructor() {
        super();
        sockets.push(this);
      }
    }
    const previousWebSocket = globalThis.WebSocket;
    const previousLanguage = usePreferencesStore.getState().language;
    vi.stubGlobal("WebSocket", HostHandshakeSocket);
    usePreferencesStore.getState().setLanguage("de");
    useMultiplayerStore.setState({ toasts: new Map() });

    const start = () => useMultiplayerStore.getState().startHosting(
      hostingSettings(),
      { main_deck: ["Forest"], sideboard: [], commander: [] },
      HOST_URL,
    );
    const deliverHello = (ws: HostHandshakeSocket, mode: ServerInfo["mode"]) => {
      expect(ws.onmessage).toBeTypeOf("function");
      ws.onmessage?.(new MessageEvent("message", { data: JSON.stringify({
        type: "ServerHello",
        data: {
          server_version: "test",
          build_commit: "test",
          protocol_version: PROTOCOL_VERSION,
          lobby_protocol_version: LOBBY_PROTOCOL_VERSION,
          mode,
        },
      }) }));
    };

    try {
      expect(appI18n.language).toBe("de");
      vi.mocked(openPhaseSocket).mockImplementationOnce(realOpenPhaseSocket);
      start();
      await waitFor(() => expect(sockets).toHaveLength(1));
      expect(useMultiplayerStore.getState().hostingStatus).not.toBe("idle");
      const lobby = sockets[0];
      deliverHello(lobby, "LobbyOnly");
      await waitFor(() => {
        const state = useMultiplayerStore.getState();
        expect(state.toasts.get("generic")?.message).toBe(multiplayerDe.connectionToast.lobbyOnly);
        expect(state.hostingStatus).toBe("idle");
      });
      expect(lobby.close).toHaveBeenCalledOnce();
      expect(lobby.send).not.toHaveBeenCalled();

      vi.mocked(openPhaseSocket).mockImplementationOnce(realOpenPhaseSocket);
      start();
      await waitFor(() => expect(sockets).toHaveLength(2));
      const full = sockets[1];
      deliverHello(full, "Full");
      await waitFor(() => expect(full.send.mock.calls.map(([frame]) => JSON.parse(frame).type))
        .toEqual(["ClientHello", "CreateGameWithSettings"]));
    } finally {
      useMultiplayerStore.getState().cancelHosting();
      usePreferencesStore.getState().setLanguage(previousLanguage);
      vi.stubGlobal("WebSocket", previousWebSocket);
    }
  });

  it.each(SUPPORTED_LNGS)("supplies the lobby-only hosting message in %s", (lng) => {
    expect(resources[lng].multiplayer).toHaveProperty("connectionToast.lobbyOnly", expect.stringMatching(/\S/));
  });

  // ── U15: the chosen host server ─────────────────────────────────────────

  // V-U15d
  it("dials the server startHosting was given, not the browsing anchor", async () => {
    const URL_A = "ws://anchor.example:8787";
    const URL_B = "ws://chosen.example:8787";
    useMultiplayerStore.setState({ hostingServer: URL_A });

    useMultiplayerStore.getState().startHosting(
      hostingSettings(),
      { main_deck: ["Forest"], sideboard: [], commander: [] },
      URL_B,
    );

    // Positive FIRST: without it the negative below would be satisfied by a
    // `startHosting` that opened nothing at all.
    await waitFor(() => expect(openPhaseSocket).toHaveBeenCalledWith(URL_B, { requireFull: true }));
    expect(vi.mocked(openPhaseSocket).mock.calls.map(([url]) => url)).not.toContain(URL_A);
  });

  // V-U15e
  it("records the chosen server in the session and resumes on it", async () => {
    const URL_A = "ws://anchor.example:8787";
    const URL_B = "ws://chosen.example:8787";
    useMultiplayerStore.setState({ hostingServer: URL_A });

    useMultiplayerStore.getState().startHosting(
      hostingSettings(),
      { main_deck: ["Forest"], sideboard: [], commander: [] },
      URL_B,
    );
    await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
    // `full_key.game_code === game_code` is a PRECONDITION, not decoration:
    // without it `savePregameHostSession` early-returns and no session is
    // written for the resume to find.
    emitServerMessage("GameCreated", {
      game_code: "ABCDE",
      player_token: "host-token",
      full_key: { game_code: "ABCDE", generation: 1 },
    });

    // The two authorities disagree by construction: the anchor says A, the
    // session says B.
    const written = loadWsSession()!;
    expect(written.serverUrl).toBe(URL_B);

    // Put the store back in the state a fresh page load starts from. The
    // session is re-saved because `cancelHosting` clears storage, and it is the
    // session THIS run's production path wrote — not a hand-built one.
    useMultiplayerStore.getState().cancelHosting();
    saveWsSession(written);
    vi.mocked(openPhaseSocket).mockClear();
    expect(useMultiplayerStore.getState().resumeServerHosting()).toBe(true);
    await waitFor(() => expect(openPhaseSocket).toHaveBeenCalledWith(URL_B, { requireFull: true }));
    expect(vi.mocked(openPhaseSocket).mock.calls.map(([url]) => url)).not.toContain(URL_A);

    // Paired negative: with the session cleared there is nothing to resume.
    useMultiplayerStore.getState().cancelHosting();
    clearWsSession();
    expect(useMultiplayerStore.getState().resumeServerHosting()).toBe(false);
  });

  it("closes a cancelled host socket after a bounded wait for GameAbandoned", async () => {
    useMultiplayerStore.getState().startHosting(
      hostingSettings(),
      { main_deck: ["Forest"], sideboard: [], commander: [] },
      HOST_URL,
    );
    await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
    emitServerMessage("GameCreated", {
      game_code: "ABCDE",
      player_token: "host-token",
      full_key: { game_code: "ABCDE", generation: 1 },
    });
    const ws = socketMocks.currentWs!;
    const sentTypes = () =>
      socketMocks.send.mock.calls.map(
        (call) => (JSON.parse(call[0] as string) as { type: string }).type,
      );
    expect(sentTypes()).toContain("CreateGameWithSettings");

    vi.useFakeTimers();
    try {
      useMultiplayerStore.getState().cancelHosting();

      expect(sentTypes()).toContain("AbandonGame");
      expect(ws.close).not.toHaveBeenCalled();
      vi.runOnlyPendingTimers();
      expect(ws.close).toHaveBeenCalledOnce();
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps a cancelled LAN host bridge open until the server confirms the abandon", async () => {
    const log: string[] = [];
    let deliverAbandon: (() => void) | null = null;
    const bridgeMessage = (type: string, data: unknown) =>
      tauriMocks.bridgeListener!({ type: "message", text: JSON.stringify({ type, data }) });
    tauriMocks.isDesktopTauri.mockReturnValue(true);
    tauriMocks.invoke.mockImplementation(async (command: string, args: { text?: string }) => {
      const frame = args.text ? `:${(JSON.parse(args.text) as { type: string }).type}` : "";
      log.push(`${command}${frame}`);
      if (command === "connect_lan_server") return 7;
      if (frame === ":AbandonGame") {
        deliverAbandon = () => {
          log.push("delivered");
          bridgeMessage("GameAbandoned", { game_code: "ABCDE" });
        };
      }
      return undefined;
    });
    vi.mocked(openPhaseSocket).mockImplementationOnce(async (url) => {
      const ws = new NativeEngineSocket({ type: "lan", url, origin: "https://phase-rs.dev" });
      await waitFor(() => expect(ws.readyState).toBe(NativeEngineSocket.OPEN));
      return { serverInfo: { mode: "Full", protocolVersion: 14 }, ws } as unknown as Awaited<
        ReturnType<typeof openPhaseSocket>
      >;
    });
    try {
      useMultiplayerStore.getState().startHosting(
        hostingSettings(),
        { main_deck: ["Forest"], sideboard: [], commander: [] },
        "ws://192.168.1.10:9374/ws",
      );
      await waitFor(() => expect(log).toContain("lan_bridge_send:CreateGameWithSettings"));
      bridgeMessage("GameCreated", {
        game_code: "ABCDE",
        player_token: "host-token",
        full_key: { game_code: "ABCDE", generation: 1 },
      });
      useMultiplayerStore.getState().cancelHosting();
      expect(useMultiplayerStore.getState().hostingStatus).toBe("idle");
      await waitFor(() => expect(deliverAbandon).not.toBeNull());
      expect(log).not.toContain("lan_bridge_close");
      deliverAbandon!();
      await waitFor(() => expect(log).toContain("lan_bridge_close"));
      expect(log.indexOf("delivered")).toBeLessThan(log.indexOf("lan_bridge_close"));
    } finally {
      tauriMocks.isDesktopTauri.mockReturnValue(false);
      tauriMocks.invoke.mockReset();
    }
  });

  it("drops a host socket that finishes connecting after cancel", async () => {
    const openDefault = vi.mocked(openPhaseSocket).getMockImplementation()!;
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    vi.mocked(openPhaseSocket).mockImplementationOnce(async (...args) => {
      await gate;
      return openDefault(...args);
    });
    useMultiplayerStore.getState().startHosting(
      hostingSettings(),
      { main_deck: ["Forest"], sideboard: [], commander: [] },
      HOST_URL,
    );
    expect(useMultiplayerStore.getState().hostingStatus).toBe("connecting");

    useMultiplayerStore.getState().cancelHosting();
    release();
    await new Promise((resolve) => setTimeout(resolve, 0));
    const ws = socketMocks.currentWs!;
    expect(ws).not.toBeNull();
    emitServerMessage("GameCreated", {
      game_code: "ABCDE",
      player_token: "host-token",
      full_key: { game_code: "ABCDE", generation: 1 },
    });

    expect(socketMocks.send).not.toHaveBeenCalled();
    expect(ws.close).toHaveBeenCalled();
    expect(useMultiplayerStore.getState().hostingStatus).toBe("idle");
  });

  it("drops a host socket that finishes connecting after a P2P host replaces it", async () => {
    const openDefault = vi.mocked(openPhaseSocket).getMockImplementation()!;
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    vi.mocked(openPhaseSocket).mockImplementationOnce(async (...args) => {
      await gate;
      return openDefault(...args);
    });
    useMultiplayerStore.getState().startHosting(
      hostingSettings(),
      { main_deck: ["Forest"], sideboard: [], commander: [] },
      HOST_URL,
    );
    const ok = await useMultiplayerStore.getState().startP2PHostingSession(
      hostingSettings(),
      { main_deck: ["Forest"], sideboard: [], commander: [] },
      { brokerUrl: null },
    );
    expect(ok).toBe(true);
    const { hostingStatus, hostGameCode } = useMultiplayerStore.getState();

    release();
    await new Promise((resolve) => setTimeout(resolve, 0));
    const ws = socketMocks.currentWs!;
    expect(ws).not.toBeNull();
    emitServerMessage("GameCreated", {
      game_code: "SRVCD",
      player_token: "host-token",
      full_key: { game_code: "SRVCD", generation: 1 },
    });

    expect(socketMocks.send).not.toHaveBeenCalled();
    expect(ws.close).toHaveBeenCalled();
    expect(useMultiplayerStore.getState()).toMatchObject({ hostingStatus, hostGameCode });
    expect(loadWsSession()?.gameCode).not.toBe("SRVCD");
  });

  it("ignores a host dial that fails after cancel", async () => {
    const lostToasts = () =>
      [...useMultiplayerStore.getState().toasts.values()].filter(
        (toast) => toast.message === "Connection to server lost.",
      ).length;
    const failDial = async (cancelFirst: boolean) => {
      let fail!: () => void;
      vi.mocked(openPhaseSocket).mockImplementationOnce(
        () => new Promise((_, reject) => (fail = () => reject(new Error("down")))),
      );
      useMultiplayerStore.getState().startHosting(
        hostingSettings(),
        { main_deck: ["Forest"], sideboard: [], commander: [] },
        HOST_URL,
      );
      if (cancelFirst) useMultiplayerStore.getState().cancelHosting();
      fail();
      await new Promise((resolve) => setTimeout(resolve, 0));
    };

    await failDial(false);
    expect(lostToasts()).toBe(1);
    useMultiplayerStore.setState({ toasts: new Map() });
    await failDial(true);
    expect(lostToasts()).toBe(0);
  });

  it("spares the replacement hosting when a closed host socket errors late", async () => {
    const deck = { main_deck: ["Forest"], sideboard: [], commander: [] };
    useMultiplayerStore.getState().startHosting(hostingSettings(), deck, HOST_URL);
    await new Promise((resolve) => setTimeout(resolve, 0));
    const first = socketMocks.currentWs!;
    emitServerMessage("GameCreated", {
      game_code: "AAAAA",
      player_token: "host-token",
      full_key: { game_code: "AAAAA", generation: 1 },
    });
    useMultiplayerStore.getState().startHosting(hostingSettings(), deck, HOST_URL);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(socketMocks.currentWs).not.toBe(first);
    expect(first.close).toHaveBeenCalled();

    first.onerror?.();
    await new Promise((resolve) => setTimeout(resolve, 0));

    const lost = [...useMultiplayerStore.getState().toasts.values()].filter(
      (toast) => toast.message === "Connection to server lost.",
    ).length;
    expect({ status: useMultiplayerStore.getState().hostingStatus, lost }).toEqual({
      status: "connecting",
      lost: 0,
    });
  });

  it("re-dials when the live host socket errors before the game starts", async () => {
    vi.useFakeTimers();
    try {
      useMultiplayerStore.getState().startHosting(
        hostingSettings(),
        { main_deck: ["Forest"], sideboard: [], commander: [] },
        HOST_URL,
      );
      await vi.advanceTimersByTimeAsync(0);
      emitServerMessage("GameCreated", {
        game_code: "ABCDE",
        player_token: "host-token",
        full_key: { game_code: "ABCDE", generation: 1 },
      });
      const opensBefore = vi.mocked(openPhaseSocket).mock.calls.length;
      socketMocks.currentWs!.onerror!();
      await vi.advanceTimersByTimeAsync(1000);
      expect(vi.mocked(openPhaseSocket).mock.calls.length).toBeGreaterThan(opensBefore);
    } finally {
      vi.useRealTimers();
    }
  });

  // V-U15h — the LIVE mid-game reconnect, the third `openServerHostSocket`
  // call site. The only case in this file that needs fake timers, so they are
  // scoped to this block: installing them suite-wide would perturb two
  // thousand lines of real-timer tests.
  it("re-dials the latched server after a mid-game host-socket drop", async () => {
    const URL_A = "ws://anchor.example:8787";
    const URL_B = "ws://chosen.example:8787";
    const URL_C = "ws://moved.example:8787";
    vi.useFakeTimers();
    try {
      useMultiplayerStore.setState({ hostingServer: URL_A });
      useMultiplayerStore.getState().startHosting(
        hostingSettings(),
        { main_deck: ["Forest"], sideboard: [], commander: [] },
        URL_B,
      );

      // A microtask drain, NOT `waitFor`: RTL's fake-timer detector keys on a
      // `jest` global that vitest does not define, so `waitFor` would arm its
      // own timers on the frozen clock and spin to its 15 s cap. It must come
      // BEFORE the emit — `socket.ws.onmessage` is assigned only after the
      // awaited `openPhaseSocket` resolves.
      await vi.advanceTimersByTimeAsync(0);

      // Reach-guard: the INITIAL open was already B, so the assertion after
      // the drop cannot pass on a reconnect that never fired.
      expect(openPhaseSocket).toHaveBeenCalledWith(URL_B, { requireFull: true });
      const opensBefore = vi.mocked(openPhaseSocket).mock.calls.length;

      emitServerMessage("GameCreated", {
        game_code: "ABCDE",
        player_token: "host-token",
        full_key: { game_code: "ABCDE", generation: 1 },
      });
      expect(loadWsSession()?.serverUrl).toBe(URL_B);

      // Hostile multi-authority: the anchor MOVES between the open and the
      // re-dial. A reconnect that re-read it would land on C.
      useMultiplayerStore.getState().setHostingServer(URL_C);

      socketMocks.currentWs?.onclose?.();
      await vi.advanceTimersByTimeAsync(1000);

      // The call count rose, so this is not passing on a timer that never ran.
      expect(vi.mocked(openPhaseSocket).mock.calls.length).toBeGreaterThan(opensBefore);
      expect(openPhaseSocket).toHaveBeenLastCalledWith(URL_B, { requireFull: true });
      expect(vi.mocked(openPhaseSocket).mock.calls.map(([url]) => url)).not.toContain(URL_C);
    } finally {
      vi.useRealTimers();
    }
  });

  it("applies setup-time AI seats when starting a P2P host session", async () => {
    const ok = await useMultiplayerStore.getState().startP2PHostingSession(
      hostingSettings({
        aiSeats: [
          { seatIndex: 1, difficulty: "Hard", deckName: null },
          { seatIndex: 3, difficulty: "Easy", deckName: "My Deck" },
        ],
      }),
      {
        main_deck: ["Forest"],
        sideboard: [],
        commander: ["Goreclaw, Terror of Qal Sisma"],
      },
      { brokerUrl: null },
    );

    expect(ok).toBe(true);
    expect(p2pMocks.applySeatMutation).toHaveBeenNthCalledWith(1, {
      type: "SetKind",
      data: {
        seatIndex: 1,
        expectedKind: { type: "WaitingHuman" },
        kind: {
          type: "Ai",
          data: { difficulty: "Hard", deck: { type: "Random" } },
        },
      },
    });
    expect(p2pMocks.applySeatMutation).toHaveBeenNthCalledWith(2, {
      type: "SetKind",
      data: {
        seatIndex: 3,
        expectedKind: { type: "WaitingHuman" },
        kind: {
          type: "Ai",
          data: { difficulty: "Easy", deck: { type: "Named", data: "My Deck" } },
        },
      },
    });
  });

  it("shows a retryable adapter-initialization failure while creating a P2P lobby", async () => {
    p2pMocks.initialize.mockRejectedValueOnce(
      new AdapterError(
        AdapterErrorCode.NOT_INITIALIZED,
        "Adapter initialization was canceled. Please try again.",
        true,
      ),
    );

    await expect(
      useMultiplayerStore.getState().startP2PHostingSession(
        hostingSettings(),
        {
          main_deck: ["Forest"],
          sideboard: [],
          commander: ["Goreclaw, Terror of Qal Sisma"],
        },
        { brokerUrl: null },
      ),
    ).resolves.toBe(false);

    expect(useMultiplayerStore.getState().toasts.get("generic")?.message).toBe(
      "Adapter initialization was canceled. Please try again.",
    );
  });

  it("does not apply setup-time AI seats when starting a team-based P2P host session", async () => {
    const ok = await useMultiplayerStore.getState().startP2PHostingSession(
      hostingSettings({
        formatConfig: FORMAT_DEFAULTS.TwoHeadedGiant,
        aiSeats: [{ seatIndex: 1, difficulty: "Hard", deckName: null }],
      }),
      {
        main_deck: ["Forest"],
        sideboard: [],
        commander: [],
      },
      { brokerUrl: null },
    );

    expect(ok).toBe(true);
    expect(p2pMocks.applySeatMutation).not.toHaveBeenCalled();
  });

  it.each([false, true])(
    "uses the P2P host visibility setting when listing in the broker: %s",
    async (isPublic) => {
      const hosting = useMultiplayerStore.getState().startP2PHostingSession(
        hostingSettings({ public: isPublic }),
        {
          main_deck: ["Forest"],
          sideboard: [],
          commander: ["Goreclaw, Terror of Qal Sisma"],
        },
        { brokerUrl: "wss://broker.example/ws" },
      );

      // Host initialization awaits transport setup; changing the browsing
      // anchor during that work must not redirect the captured broker URL.
      useMultiplayerStore.setState({ hostingServer: "wss://dedicated.example/ws" });
      expect(await hosting).toBe(true);
      expect(useMultiplayerStore.getState().hostIsPublic).toBe(isPublic);
      expect(brokerMocks.openBrokerClient).toHaveBeenCalledWith("wss://broker.example/ws");
      expect(brokerMocks.registerHost).toHaveBeenCalledOnce();
      expect(brokerMocks.registerHost).toHaveBeenCalledWith(
        expect.objectContaining({ public: isPublic }),
      );
    },
  );

  describe("registerHost lobby-capability toast", () => {
    beforeEach(() => {
      useMultiplayerStore.setState({ toasts: new Map() });
    });

    function openBrokerRequest(): RegisterHostRequest {
      return {
        hostPeerId: "peer-host",
        displayName: "Host",
        public: true,
        password: null,
        timerSeconds: null,
        playerCount: 2,
        matchConfig: { match_type: "Bo1" },
        formatConfig: null,
        roomName: null,
        draftMetadata: null,
      };
    }

    it("startP2PHostingSession resolves false and toasts on LobbyCapabilityError", async () => {
      brokerMocks.registerHost.mockRejectedValueOnce(new LobbyCapabilityError(10, 9));

      const ok = await useMultiplayerStore.getState().startP2PHostingSession(
        hostingSettings(),
        {
          main_deck: ["Forest"],
          sideboard: [],
          commander: ["Goreclaw, Terror of Qal Sisma"],
        },
        { brokerUrl: "wss://broker.example/ws" },
      );

      expect(ok).toBe(false);
      expect(useMultiplayerStore.getState().toasts.get("generic")?.message).toBe(
        i18n.t("multiplayer:lobbyCapability.formatNeedsNewerServer", { needed: 10 }),
      );
    });

    it("startP2PHostingSession resolves false with no capability toast on a generic error", async () => {
      brokerMocks.registerHost.mockRejectedValueOnce(new Error("boom"));

      const ok = await useMultiplayerStore.getState().startP2PHostingSession(
        hostingSettings(),
        {
          main_deck: ["Forest"],
          sideboard: [],
          commander: ["Goreclaw, Terror of Qal Sisma"],
        },
        { brokerUrl: "wss://broker.example/ws" },
      );

      expect(ok).toBe(false);
      expect(useMultiplayerStore.getState().toasts.get("generic")).toBeUndefined();
    });

    it("openBroker resolves null and toasts on LobbyCapabilityError", async () => {
      useMultiplayerStore.getState().setHostingServer("wss://broker.example/ws");
      brokerMocks.registerHost.mockRejectedValueOnce(new LobbyCapabilityError(10, 9));

      const result = await useMultiplayerStore.getState().openBroker(openBrokerRequest());

      expect(result).toBeNull();
      expect(brokerMocks.close).toHaveBeenCalledOnce();
      expect(useMultiplayerStore.getState().toasts.get("generic")?.message).toBe(
        i18n.t("multiplayer:lobbyCapability.formatNeedsNewerServer", { needed: 10 }),
      );
    });

    it("openBroker resolves null with no capability toast on a generic error", async () => {
      useMultiplayerStore.getState().setHostingServer("wss://broker.example/ws");
      brokerMocks.registerHost.mockRejectedValueOnce(new Error("boom"));

      const result = await useMultiplayerStore.getState().openBroker(openBrokerRequest());

      expect(result).toBeNull();
      expect(useMultiplayerStore.getState().toasts.get("generic")).toBeUndefined();
    });

    it("closes the broker socket it opened when registerHost rejects", async () => {
      useMultiplayerStore.getState().setHostingServer("wss://broker.example/ws");
      brokerMocks.registerHost.mockRejectedValueOnce(new Error("boom"));

      const result = await useMultiplayerStore.getState().openBroker(openBrokerRequest());

      expect(result).toBeNull();
      expect(brokerMocks.close).toHaveBeenCalledOnce();
    });

    it("keeps the broker open and hands it to getBroker when registerHost resolves", async () => {
      useMultiplayerStore.getState().setHostingServer("wss://broker.example/ws");

      const result = await useMultiplayerStore.getState().openBroker(openBrokerRequest());

      expect(result).not.toBeNull();
      expect(brokerMocks.close).not.toHaveBeenCalled();
      expect(useMultiplayerStore.getState().getBroker()).toEqual({
        broker: result!.broker,
        gameCode: result!.gameCode,
      });
    });

    function fakeBroker(gameCode: string, registerHost = vi.fn(async () => ({ gameCode, playerToken: "t" }))) {
      return {
        serverInfo: { mode: "LobbyOnly", protocolVersion: 14 },
        registerHost,
        updateMetadata: vi.fn(),
        unregister: vi.fn(async () => undefined),
        close: vi.fn(),
      };
    }

    it("keeps the newer of two overlapping openBroker calls and closes the older", async () => {
      useMultiplayerStore.getState().setHostingServer("wss://broker.example/ws");
      const older = fakeBroker("OLDER");
      const newer = fakeBroker("NEWER");
      let releaseOlder!: (broker: unknown) => void;
      brokerMocks.openBrokerClient
        .mockImplementationOnce(() => new Promise((resolve) => { releaseOlder = resolve; }))
        .mockResolvedValueOnce(newer);
      const first = useMultiplayerStore.getState().openBroker(openBrokerRequest());
      expect(await useMultiplayerStore.getState().openBroker(openBrokerRequest())).not.toBeNull();
      releaseOlder(older);
      expect(await first).toBeNull();
      expect(useMultiplayerStore.getState().getBroker()?.gameCode).toBe("NEWER");
      expect(newer.close).not.toHaveBeenCalled();
      expect(older.close).toHaveBeenCalledOnce();
    });

    it("keeps the newer broker when the older call is parked in registerHost", async () => {
      useMultiplayerStore.getState().setHostingServer("wss://broker.example/ws");
      let releaseRegister!: () => void;
      const older = fakeBroker("OLDER", vi.fn(() => new Promise<{ gameCode: string; playerToken: string }>((resolve) => {
        releaseRegister = () => resolve({ gameCode: "OLDER", playerToken: "t" });
      })));
      const newer = fakeBroker("NEWER");
      brokerMocks.openBrokerClient.mockResolvedValueOnce(older).mockResolvedValueOnce(newer);
      const first = useMultiplayerStore.getState().openBroker(openBrokerRequest());
      await waitFor(() => expect(older.registerHost).toHaveBeenCalled());
      expect(await useMultiplayerStore.getState().openBroker(openBrokerRequest())).not.toBeNull();
      releaseRegister();
      expect(await first).toBeNull();
      expect(useMultiplayerStore.getState().getBroker()?.gameCode).toBe("NEWER");
      expect(older.close).toHaveBeenCalledOnce();
    });

    it("closes the broker and registers nothing when openBroker's signal aborts while the socket opens", async () => {
      useMultiplayerStore.getState().setHostingServer("wss://broker.example/ws");
      const broker = fakeBroker("ROOM1");
      let release!: (broker: unknown) => void;
      brokerMocks.openBrokerClient.mockImplementationOnce(() => new Promise((resolve) => { release = resolve; }));
      const abort = new AbortController();
      const open = useMultiplayerStore.getState().openBroker(openBrokerRequest(), abort.signal);
      expect(brokerMocks.openBrokerClient).toHaveBeenCalledOnce();
      abort.abort();
      release(broker);
      expect(await open).toBeNull();
      expect(broker.registerHost).not.toHaveBeenCalled();
      expect(broker.close).toHaveBeenCalledOnce();
      expect(useMultiplayerStore.getState().getBroker()).toBeNull();
    });

    it("closeBroker of a replaced broker leaves the active one open", async () => {
      useMultiplayerStore.getState().setHostingServer("wss://broker.example/ws");
      const first = fakeBroker("B1");
      const second = fakeBroker("B2");
      brokerMocks.openBrokerClient.mockResolvedValueOnce(first).mockResolvedValueOnce(second);
      await useMultiplayerStore.getState().openBroker(openBrokerRequest());
      await useMultiplayerStore.getState().openBroker(openBrokerRequest());
      const closesBefore = first.close.mock.calls.length;
      useMultiplayerStore.getState().closeBroker(first as never);
      expect(first.close).toHaveBeenCalledTimes(closesBefore + 1);
      expect(useMultiplayerStore.getState().getBroker()?.gameCode).toBe("B2");
      expect(second.close).not.toHaveBeenCalled();
    });
  });

  it("removes open P2P seats in order before starting with current players", async () => {
    const ok = await useMultiplayerStore.getState().startP2PHostingSession(
      hostingSettings(),
      {
        main_deck: ["Forest"],
        sideboard: [],
        commander: ["Goreclaw, Terror of Qal Sisma"],
      },
      { brokerUrl: null },
    );
    expect(ok).toBe(true);

    const slots: PlayerSlot[] = [
      { playerId: 0, name: "Host", kind: { type: "HostHuman" } },
      { playerId: 1, name: "", kind: { type: "WaitingHuman" } },
      { playerId: 2, name: "Guest", kind: { type: "JoinedHuman" } },
      { playerId: 3, name: "", kind: { type: "WaitingHuman" } },
    ];
    useMultiplayerStore.setState({ playerSlots: slots });

    await useMultiplayerStore.getState().startLobbyWithCurrentPlayers();

    expect(p2pMocks.applySeatMutation).toHaveBeenNthCalledWith(1, {
      type: "Remove",
      data: { seatIndex: 3 },
    });
    expect(p2pMocks.applySeatMutation).toHaveBeenNthCalledWith(2, {
      type: "Remove",
      data: { seatIndex: 1 },
    });
    expect(p2pMocks.startNow).toHaveBeenCalledOnce();
    expect(p2pMocks.startPregameGame).toHaveBeenCalledOnce();
  });

  it("transfers a started P2P host to the game route exactly once", async () => {
    useMultiplayerStore.setState({ activePlayerId: 2 });
    const ok = await useMultiplayerStore.getState().startP2PHostingSession(
      hostingSettings(),
      {
        main_deck: ["Forest"],
        sideboard: [],
        commander: ["Goreclaw, Terror of Qal Sisma"],
      },
      { brokerUrl: null },
    );
    expect(ok).toBe(true);

    await useMultiplayerStore.getState().startLobbyWithCurrentPlayers();
    const route = useMultiplayerStore.getState().pendingGameRoute;
    expect(route).toMatch(/^\/game\/[^?]+\?mode=p2p-host$/);
    expect(useMultiplayerStore.getState().activePlayerId).toBe(0);
    const gameId = route!.slice("/game/".length, -"?mode=p2p-host".length);

    // A different route cannot steal the active host; the correct route can
    // still claim it afterwards.
    expect(useMultiplayerStore.getState().takeActiveP2PHost("different-game")).toBeNull();
    const adapter = useMultiplayerStore.getState().takeActiveP2PHost(gameId);
    expect(adapter).not.toBeNull();
    expect(useMultiplayerStore.getState().takeActiveP2PHost(gameId)).toBeNull();

    // The game route owns the transferred adapter. Lobby cancellation cannot
    // dispose it before the route's own cleanup runs.
    useMultiplayerStore.getState().cancelHosting();
    expect(p2pMocks.dispose).not.toHaveBeenCalled();
  });

  it("does not assign the host seat until the P2P game has started", async () => {
    const ok = await useMultiplayerStore.getState().startP2PHostingSession(
      hostingSettings(),
      { main_deck: ["Forest"], sideboard: [], commander: [] },
      { brokerUrl: null },
    );
    expect(ok).toBe(true);
    useMultiplayerStore.setState({ activePlayerId: 2 });
    p2pMocks.startPregameGame.mockRejectedValueOnce(new Error("start failed"));

    await expect(useMultiplayerStore.getState().startLobbyWithCurrentPlayers()).rejects.toThrow(
      "start failed",
    );

    expect(useMultiplayerStore.getState().activePlayerId).toBe(2);
    expect(useMultiplayerStore.getState().pendingGameRoute).toBeNull();
  });

  describe("Discord requested codes", () => {
    const deck = { main_deck: ["Forest"], sideboard: [], commander: [] };
    const BROKER_URL = "wss://broker.example/ws";

    beforeEach(() => {
      useMultiplayerStore.setState({ toasts: new Map() });
    });

    it("withdraws a P2P listing when an old broker mints its own code", async () => {
      brokerMocks.registerHost.mockResolvedValueOnce({
        gameCode: "ZZZ999",
        playerToken: "host-token",
      });

      const ok = await useMultiplayerStore.getState().startP2PHostingSession(
        hostingSettings({ requestedCode: "AB12CD" }),
        deck,
        { brokerUrl: BROKER_URL },
      );

      // Reach guard: the requested code reached the broker request.
      expect(brokerMocks.registerHost).toHaveBeenCalledWith(
        expect.objectContaining({ requestedCode: "AB12CD" }),
      );
      expect(ok).toBe(false);
      expect(brokerMocks.unregister).toHaveBeenCalledWith("ZZZ999");
      expect(useMultiplayerStore.getState().toasts.get("generic")?.message).toBe(
        multiplayerEn.botLink.codeUnsupported,
      );
      expect(useMultiplayerStore.getState().hostingStatus).toBe("idle");
    });

    it("keeps a P2P listing whose code matches the requested one", async () => {
      brokerMocks.registerHost.mockResolvedValueOnce({
        gameCode: "AB12CD",
        playerToken: "host-token",
      });

      const ok = await useMultiplayerStore.getState().startP2PHostingSession(
        hostingSettings({ requestedCode: "AB12CD" }),
        deck,
        { brokerUrl: BROKER_URL },
      );

      expect(ok).toBe(true);
      expect(brokerMocks.unregister).not.toHaveBeenCalled();
    });

    it("claims a queue pair on the originating broker after registering its room", async () => {
      brokerMocks.registerHost.mockResolvedValueOnce({
        gameCode: "ABC123",
        playerToken: "host-token",
      });

      const ok = await useMultiplayerStore.getState().startP2PHostingSession(
        hostingSettings({ queuePairId: "pair-1", queueClaimToken: "claim-token" }),
        deck,
        { brokerUrl: BROKER_URL },
      );

      expect(ok).toBe(true);
      expect(brokerMocks.openBrokerClient).toHaveBeenCalledWith(BROKER_URL);
      expect(brokerMocks.claimQueueMatch).toHaveBeenCalledWith(
        "pair-1",
        "claim-token",
        "ABC123",
      );
    });

    it("withdraws the room when the broker refuses the queue claim", async () => {
      brokerMocks.registerHost.mockResolvedValueOnce({
        gameCode: "ABC123",
        playerToken: "host-token",
      });
      brokerMocks.claimQueueMatch.mockResolvedValueOnce(false);

      const ok = await useMultiplayerStore.getState().startP2PHostingSession(
        hostingSettings({ queuePairId: "pair-1", queueClaimToken: "claim-token" }),
        deck,
        { brokerUrl: BROKER_URL },
      );

      expect(ok).toBe(false);
      expect(brokerMocks.unregister).toHaveBeenCalledWith("ABC123");
      expect(brokerMocks.close).toHaveBeenCalled();
      expect(p2pMocks.hostDestroy).toHaveBeenCalled();
      const state = useMultiplayerStore.getState();
      expect(state.hostingServer).toBe("ws://localhost:8787");
      expect(state.toasts.get("generic")?.message).toBe(multiplayerEn.queue.claimFailed);
    });

    it("explains a held code on the P2P host path", async () => {
      brokerMocks.registerHost.mockRejectedValueOnce(
        new BrokerRequestError("Game code AB12CD is already in use", "code_in_use"),
      );

      const ok = await useMultiplayerStore.getState().startP2PHostingSession(
        hostingSettings({ requestedCode: "AB12CD" }),
        deck,
        { brokerUrl: BROKER_URL },
      );

      expect(ok).toBe(false);
      expect(useMultiplayerStore.getState().toasts.get("generic")?.message).toBe(
        multiplayerEn.botLink.codeInUse,
      );
    });

    it("stays silent on a generic P2P registration failure", async () => {
      brokerMocks.registerHost.mockRejectedValueOnce(new Error("socket gone"));

      const ok = await useMultiplayerStore.getState().startP2PHostingSession(
        hostingSettings({ requestedCode: "AB12CD" }),
        deck,
        { brokerUrl: BROKER_URL },
      );

      expect(ok).toBe(false);
      expect(useMultiplayerStore.getState().toasts.get("generic")).toBeUndefined();
    });

    it("cancels a Full host when an old server mints its own code", async () => {
      useMultiplayerStore.getState().startHosting(
        hostingSettings({ requestedCode: "AB12CD" }),
        deck,
        HOST_URL,
      );

      await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
      const frame = JSON.parse(socketMocks.send.mock.calls[0][0] as string) as {
        data: { requested_code: unknown };
      };
      expect(frame.data.requested_code).toBe("AB12CD");

      emitServerMessage("GameCreated", { game_code: "ZZZ999", player_token: "host-token" });

      expect(useMultiplayerStore.getState().hostingStatus).toBe("idle");
      expect(useMultiplayerStore.getState().toasts.get("generic")?.message).toBe(
        multiplayerEn.botLink.codeUnsupported,
      );
    });

    it("waits on a Full host whose code matches the requested one", async () => {
      useMultiplayerStore.getState().startHosting(
        hostingSettings({ requestedCode: "AB12CD" }),
        deck,
        HOST_URL,
      );

      await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
      emitServerMessage("GameCreated", { game_code: "AB12CD", player_token: "host-token" });

      expect(useMultiplayerStore.getState().hostingStatus).toBe("waiting");
      expect(useMultiplayerStore.getState().hostGameCode).toBe("AB12CD");
    });

    it("explains a held code on the Full host path", async () => {
      useMultiplayerStore.getState().startHosting(
        hostingSettings({ requestedCode: "AB12CD" }),
        deck,
        HOST_URL,
      );

      await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
      emitServerMessage("Error", {
        message: "Game code AB12CD is already in use",
        code: "code_in_use",
      });

      expect(useMultiplayerStore.getState().toasts.get("generic")?.message).toBe(
        multiplayerEn.botLink.codeInUse,
      );
      expect(useMultiplayerStore.getState().hostingStatus).toBe("idle");
    });

    it("shows an un-coded Full host error verbatim", async () => {
      useMultiplayerStore.getState().startHosting(hostingSettings(), deck, HOST_URL);

      await waitFor(() => expect(socketMocks.send).toHaveBeenCalled());
      const frame = JSON.parse(socketMocks.send.mock.calls[0][0] as string) as {
        data: { requested_code: unknown };
      };
      expect(frame.data.requested_code).toBeNull();
      emitServerMessage("Error", { message: "Server is full" });

      expect(useMultiplayerStore.getState().toasts.get("generic")?.message).toBe(
        "Server is full",
      );
    });
  });

  it("reports a server host connection error instead of falling through to P2P", async () => {
    useMultiplayerStore.setState({
      hostingStatus: "waiting",
      hostGameCode: "ABCDE",
    });

    await expect(
      useMultiplayerStore.getState().seatMutateAsync({ type: "Start" }),
    ).rejects.toThrow("Host connection is not active.");
  });

  // ── Hosting-socket keepalive ────────────────────────────────────────────

  /** Ping frames seen on the shared hosting-socket send mock. */
  function pingFrames(): { type: string }[] {
    return socketMocks.send.mock.calls
      .map((call) => JSON.parse(call[0] as string) as { type: string })
      .filter((frame) => frame.type === "Ping");
  }

  async function startHostingOnFakeTimers(): Promise<void> {
    useMultiplayerStore.getState().startHosting(
      hostingSettings(),
      { main_deck: ["Forest"], sideboard: [], commander: [] },
      HOST_URL,
    );
    // A microtask drain, not `waitFor`: see the re-dial case above for why
    // `waitFor` cannot be used on a frozen clock.
    await vi.advanceTimersByTimeAsync(0);
  }

  it("keeps the waiting host socket alive with an application ping", async () => {
    vi.useFakeTimers();
    try {
      await startHostingOnFakeTimers();
      // Reach guard: the setup frame proves the mock is the socket the store
      // actually opened, so the count below is not measuring a detached mock.
      expect(socketMocks.send).toHaveBeenCalled();
      socketMocks.send.mockClear();

      await vi.advanceTimersByTimeAsync(11_000);

      expect(pingFrames().length).toBeGreaterThanOrEqual(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("stops the host ping when its socket closes", async () => {
    vi.useFakeTimers();
    try {
      await startHostingOnFakeTimers();
      expect(socketMocks.send).toHaveBeenCalled();
      const socket = socketMocks.currentWs;
      socketMocks.send.mockClear();

      // No `GameCreated` was emitted, so the close cannot start a re-dial
      // whose fresh pinger would mask a leaked one.
      socket?.onclose?.();
      await vi.advanceTimersByTimeAsync(11_000);

      expect(pingFrames()).toHaveLength(0);
    } finally {
      vi.useRealTimers();
    }
  });

  it("leaves no pinger behind after the GameStarted handoff", async () => {
    vi.useFakeTimers();
    try {
      await startHostingOnFakeTimers();
      expect(socketMocks.send).toHaveBeenCalled();
      socketMocks.send.mockClear();

      // This arm closes the socket itself and raises no close event, so only
      // an explicit stop in the arm can end the interval.
      emitServerMessage("GameStarted", {});
      await vi.advanceTimersByTimeAsync(11_000);

      expect(pingFrames()).toHaveLength(0);
    } finally {
      vi.useRealTimers();
    }
  });

  it("spares the replacement socket when a superseded socket closes late", async () => {
    vi.useFakeTimers();
    try {
      await startHostingOnFakeTimers();
      expect(socketMocks.send).toHaveBeenCalled();
      const socketA = socketMocks.currentWs;
      emitServerMessage("GameCreated", {
        game_code: "ABCDE",
        player_token: "host-token",
        full_key: { game_code: "ABCDE", generation: 1 },
      });

      socketA?.onclose?.();
      await vi.advanceTimersByTimeAsync(1000);
      // Reach guard: the re-dial landed, so B is a different socket object.
      expect(socketMocks.currentWs).not.toBe(socketA);
      socketMocks.send.mockClear();

      // A's late duplicate close must not reach B's interval.
      socketA?.onclose?.();
      await vi.advanceTimersByTimeAsync(11_000);

      expect(pingFrames().length).toBeGreaterThanOrEqual(2);
    } finally {
      vi.useRealTimers();
    }
  });

  // ── Multi-source subscription channels ──────────────────────────────────

  /**
   * Opens one subscription channel on `url` and hands back the fake socket the
   * store dialed, so a caller can read its frames and fire its close listener.
   */
  async function subscribeOneSource(
    url: string,
  ): Promise<{ socket: ReturnType<typeof fakeSocket>; detach: (() => void) | null }> {
    useMultiplayerStore.setState({
      hostingServer: url,
      userLobbySources: [{ url, name: "one.example", origin: "user" }],
      sourceStatus: new Map(),
    });
    driveReconnect();
    const dialed: ReturnType<typeof fakeSocket>[] = [];
    vi.mocked(openPhaseSocket).mockImplementation(async (target: string) => {
      const socket = fakeSocket(target);
      dialed.push(socket);
      return socket as unknown as Awaited<ReturnType<typeof openPhaseSocket>>;
    });

    const detach = await useMultiplayerStore.getState().subscribeLobby(() => {});
    // Reach guard: this source's channel really opened, so the frame counts
    // below are read off a socket the store owns rather than an unused fake.
    const mine = dialed.filter((socket) => socket.url === url);
    expect(mine).toHaveLength(1);
    return { socket: mine[0], detach };
  }

  /** Ping frames seen on one subscription socket. */
  function pingFramesOn(socket: ReturnType<typeof fakeSocket>): { type: string }[] {
    return socket.ws.send.mock.calls
      .map((call) => JSON.parse(call[0] as string) as { type: string })
      .filter((frame) => frame.type === "Ping");
  }

  it("keeps the idle lobby-subscription socket alive with an application ping", async () => {
    vi.useFakeTimers();
    try {
      const { socket, detach } = await subscribeOneSource("wss://one.example/ws");

      await vi.advanceTimersByTimeAsync(11_000);

      expect(pingFramesOn(socket).length).toBeGreaterThanOrEqual(2);
      detach?.();
    } finally {
      vi.useRealTimers();
    }
  });

  it("stops the lobby-subscription ping when its socket closes", async () => {
    vi.useFakeTimers();
    try {
      const { socket, detach } = await subscribeOneSource("wss://one.example/ws");
      const closeHandler = socket.ws.addEventListener.mock.calls.find(
        (call) => call[0] === "close",
      )?.[1] as (() => void) | undefined;
      // Reach guard: a stopper really was registered on this socket's close.
      expect(closeHandler).toBeTypeOf("function");
      socket.ws.send.mockClear();

      closeHandler?.();
      await vi.advanceTimersByTimeAsync(11_000);

      expect(pingFramesOn(socket)).toHaveLength(0);
      detach?.();
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps the healthy source's lobby when another source's handshake fails", async () => {
    const A = "wss://a.example/ws";
    const B = "wss://b.example/ws";
    useMultiplayerStore.setState({
      hostingServer: PRESET_URL,
      userLobbySources: [
        { url: A, name: "a.example", origin: "user" },
        { url: B, name: "b.example", origin: "user" },
      ],
      sourceStatus: new Map(),
      serverInfo: null,
    });
    driveReconnect();
    // Distinguishable identities per authority: A is opened AFTER the hosting
    // preset, so if the store took every source's handshake the last writer
    // would be the community source.
    vi.mocked(openPhaseSocket).mockImplementation(async (url: string) => {
      if (url === B) {
        throw new HandshakeError("ws_error", "connection refused");
      }
      return fakeSocket(url, {
        version: url === PRESET_URL ? "hosting-identity" : "community-identity",
      }) as unknown as Awaited<ReturnType<typeof openPhaseSocket>>;
    });

    const seen: { url: string; codes: string[] }[] = [];
    const detach = await useMultiplayerStore
      .getState()
      .subscribeLobby((games, source) => {
        seen.push({ url: source.url, codes: games.map((g) => g.game_code) });
      });

    // A degraded source must not take the lobby down with it.
    expect(detach).not.toBeNull();
    brokerMocks.lobbyUpdaters.get(A)?.([lobbyGame({ game_code: "AAA11" })]);

    // Reach-guard: the healthy source's snapshot actually arrived, tagged
    // with the source that listed it — the assertion is not vacuous on an
    // empty fan-out.
    expect(seen).toContainEqual({ url: A, codes: ["AAA11"] });
    expect(useMultiplayerStore.getState().sourceStatus.get(B)?.state).toBe("offline");
    expect(useMultiplayerStore.getState().sourceStatus.get(A)?.state).toBe("open");
    // The global `serverInfo` is the HOSTING server's identity — it feeds
    // `HostControlTile`'s join-share URL and `GamePage`'s `useBroker`
    // inference. A browsed community source's handshake must not overwrite
    // it. Non-vacuous: it started `null` and now holds the hosting
    // handshake, so the field was written exactly once, by the right source.
    expect(useMultiplayerStore.getState().serverInfo?.version).toBe("hosting-identity");
    expect(useMultiplayerStore.getState().sourceStatus.get(A)?.serverInfo?.version).toBe(
      "community-identity",
    );
    detach?.();
  });

  it("reports the lobby offline only when every source fails", async () => {
    useMultiplayerStore.setState({
      userLobbySources: [{ url: "wss://a.example/ws", name: "a.example", origin: "user" }],
      sourceStatus: new Map(),
    });
    driveReconnect();
    vi.mocked(openPhaseSocket).mockImplementation(async () => {
      throw new HandshakeError("ws_error", "connection refused");
    });

    const detach = await useMultiplayerStore.getState().subscribeLobby(() => {});

    expect(detach).toBeNull();
  });

  it("only counts user entries against the source cap", () => {
    driveReconnect();
    const store = useMultiplayerStore.getState();
    for (let i = 0; i < MAX_USER_LOBBY_SOURCES; i++) {
      expect(store.addUserLobbySource(`wss://s${i}.example/ws`).ok).toBe(true);
    }
    // Reach-guard above: the cap is reached by user entries alone, whatever
    // `SERVER_PRESETS.length` happens to be on this build.
    expect(useMultiplayerStore.getState().userLobbySources).toHaveLength(
      MAX_USER_LOBBY_SOURCES,
    );
    expect(store.addUserLobbySource("wss://one-too-many.example/ws")).toEqual({
      ok: false,
      reason: "cap_reached",
    });
  });

  it("refuses a preset URL and a malformed URL as user sources", () => {
    const store = useMultiplayerStore.getState();

    expect(store.addUserLobbySource(PRESET_URL)).toEqual({
      ok: false,
      reason: "duplicate",
    });
    expect(store.addUserLobbySource("http://not-a-socket.example")).toEqual({
      ok: false,
      reason: "invalid_url",
    });
    expect(useMultiplayerStore.getState().userLobbySources).toEqual([]);
  });

  it("removes only the named user source and leaves the hosting choice alone", () => {
    const store = useMultiplayerStore.getState();
    store.addUserLobbySource("wss://a.example/ws");
    store.addUserLobbySource("wss://b.example/ws");
    const hosting = useMultiplayerStore.getState().hostingServer;
    // Guards the sibling below from passing for the wrong reason: the
    // fixture's hosting server is not already the fallback value.
    expect(hosting).not.toBe(DEFAULT_MULTIPLAYER_SERVER_URL);

    store.removeUserLobbySource("wss://a.example/ws");

    expect(useMultiplayerStore.getState().userLobbySources.map((s) => s.url)).toEqual([
      "wss://b.example/ws",
    ]);
    expect(useMultiplayerStore.getState().hostingServer).toBe(hosting);
  });

  it("falls back to the official server when the hosting source is removed", () => {
    const store = useMultiplayerStore.getState();
    expect(store.addUserLobbySource("wss://a.example/ws").ok).toBe(true);
    const [added] = useMultiplayerStore.getState().userLobbySources;
    store.setHostingServer(added.url);
    // Reach-guard: hosting really moved onto the hand-added source, so the
    // assertions below measure the removal and not the initial state.
    expect(useMultiplayerStore.getState().hostingServer).toBe(added.url);

    store.removeUserLobbySource(added.url);

    // Hosting on a URL that is no longer browsed hides the player's own game
    // from the merged list with no selection the picker can show or change.
    expect(useMultiplayerStore.getState().hostingServer).toBe(
      DEFAULT_MULTIPLAYER_SERVER_URL,
    );
    expect(useMultiplayerStore.getState().userLobbySources).toEqual([]);
  });

  it("finds a code in a non-hosting source's snapshot with its source", async () => {
    const A = "wss://a.example/ws";
    const B = "wss://b.example/ws";
    useMultiplayerStore.setState({
      hostingServer: A,
      userLobbySources: [
        { url: A, name: "a.example", origin: "user" },
        { url: B, name: "b.example", origin: "user" },
      ],
      sourceStatus: new Map(),
    });
    driveReconnect();
    vi.mocked(openPhaseSocket).mockImplementation(
      async (url: string) =>
        fakeSocket(url) as unknown as Awaited<ReturnType<typeof openPhaseSocket>>,
    );

    const detach = await useMultiplayerStore.getState().subscribeLobby(() => {});
    brokerMocks.lobbyUpdaters.get(A)?.([lobbyGame({ game_code: "ONA11" })]);
    brokerMocks.lobbyUpdaters.get(B)?.([lobbyGame({ game_code: "ONB22" })]);

    expect(findLobbyGameByCode("onb22")?.source.url).toBe(B);
    expect(findLobbyGameByCode("ona11")?.source.url).toBe(A);
    expect(findLobbyGameByCode("NOPE9")).toBeUndefined();
    detach?.();
  });

  it("scopes a code lookup to one source's snapshot", async () => {
    const A = "wss://a.example/ws";
    const B = "wss://b.example/ws";
    useMultiplayerStore.setState({
      hostingServer: A,
      userLobbySources: [
        { url: A, name: "a.example", origin: "user" },
        { url: B, name: "b.example", origin: "user" },
      ],
      sourceStatus: new Map(),
    });
    driveReconnect();
    vi.mocked(openPhaseSocket).mockImplementation(
      async (url: string) =>
        fakeSocket(url) as unknown as Awaited<ReturnType<typeof openPhaseSocket>>,
    );

    const detach = await useMultiplayerStore.getState().subscribeLobby(() => {});
    // "DUP11" is listed by BOTH authorities — codes are unique per server,
    // not across the merged list — while "ONB22" is listed only by B.
    brokerMocks.lobbyUpdaters.get(A)?.([
      lobbyGame({ game_code: "DUP11", host_name: "OnA" }),
    ]);
    brokerMocks.lobbyUpdaters.get(B)?.([
      lobbyGame({ game_code: "DUP11", host_name: "OnB" }),
      lobbyGame({ game_code: "ONB22" }),
    ]);

    // Paired unscoped positive on the same fixture: both codes ARE findable
    // unscoped (resolving to A, first in derived order, for the collision),
    // so the scoped misses below are the scope refusing them and not an
    // empty snapshot.
    expect(findLobbyGameByCode("DUP11")?.game.host_name).toBe("OnA");
    expect(findLobbyGameByCode("onb22")?.source.url).toBe(B);

    // Scoped: each source answers only for its own snapshot.
    expect(findLobbyGameByCode("DUP11", B)?.game.host_name).toBe("OnB");
    expect(findLobbyGameByCode("DUP11", B)?.source.url).toBe(B);
    expect(findLobbyGameByCode("DUP11", A)?.game.host_name).toBe("OnA");
    expect(findLobbyGameByCode("onb22", A)).toBeUndefined();
    // A URL that is no source at all resolves to nothing rather than falling
    // back to a global scan.
    expect(findLobbyGameByCode("onb22", "wss://nobody.example/ws")).toBeUndefined();
    detach?.();
  });

  /** Two browsed sources, each dialed through the flap-capable driver, with
   * every socket the store opened kept so a test can push frames at one
   * specific socket — including the pre-reconnect one. */
  function twoFlappableSources() {
    const A = "wss://a.example/ws";
    const B = "wss://b.example/ws";
    useMultiplayerStore.setState({
      hostingServer: A,
      userLobbySources: [
        { url: A, name: "a.example", origin: "user" },
        { url: B, name: "b.example", origin: "user" },
      ],
      sourceStatus: new Map(),
    });
    const controls = driveReconnectWithFlaps();
    const opened = new Map<string, ReturnType<typeof fakeSocket>>();
    vi.mocked(openPhaseSocket).mockImplementation(async (url: string) => {
      const socket = fakeSocket(url);
      opened.set(url, socket);
      return socket as unknown as Awaited<ReturnType<typeof openPhaseSocket>>;
    });
    return { A, B, controls, opened };
  }

  it("rebinds a source's ambient listener to the socket its reconnect produced", async () => {
    const { A, B, controls, opened } = twoFlappableSources();
    const detach = await useMultiplayerStore.getState().subscribeLobby(() => {});

    emitAmbient(opened.get(A)!, "PlayerCount", { count: 3 });
    emitAmbient(opened.get(B)!, "PlayerCount", { count: 5 });
    // Reach-guard: each source's pre-flap frame really did land, on its own
    // row, so the assertions below measure the flap and not an empty map.
    expect(useMultiplayerStore.getState().sourceStatus.get(A)?.playerCount).toBe(3);
    expect(useMultiplayerStore.getState().sourceStatus.get(B)?.playerCount).toBe(5);

    controls.get(B)!.drop();

    // Leaving "open" clears the count with the row: the socket that reported
    // it is gone, so nothing live is backing the number any more.
    expect(useMultiplayerStore.getState().sourceStatus.get(B)).toMatchObject({
      state: "reconnecting",
      playerCount: null,
    });

    const reopened = fakeSocket(B);
    controls.get(B)!.reopen(reopened);

    // Back open on a new socket that has reported nothing yet — the old
    // count must not return with the connection.
    expect(useMultiplayerStore.getState().sourceStatus.get(B)).toMatchObject({
      state: "open",
      playerCount: null,
    });

    emitAmbient(reopened, "PlayerCount", { count: 2 });

    // Heard on the POST-reconnect socket: the listener followed the socket
    // instead of staying bound to the dead one (which is the whole defect —
    // a source that flapped once would otherwise be deaf for the session).
    expect(useMultiplayerStore.getState().sourceStatus.get(B)?.playerCount).toBe(2);
    // The source that never flapped is untouched.
    expect(useMultiplayerStore.getState().sourceStatus.get(A)?.playerCount).toBe(3);
    detach?.();
  });

  it("fans a post-reconnect PasswordRequired frame out tagged with its source", async () => {
    const { B, controls, opened } = twoFlappableSources();
    const frames: { frame: AmbientLobbyFrame; url: string }[] = [];
    const detachAmbient = useMultiplayerStore
      .getState()
      .subscribeAmbientLobby((frame, source) => {
        frames.push({ frame, url: source.url });
      });
    const detach = await useMultiplayerStore.getState().subscribeLobby(() => {});

    emitAmbient(opened.get(B)!, "PasswordRequired", { game_code: "PRE111" });

    // Reach-guard: the fan-out reaches this subscriber before the flap...
    expect(frames).toEqual([
      { frame: { kind: "passwordRequired", gameCode: "PRE111" }, url: B },
    ]);

    controls.get(B)!.drop();
    const reopened = fakeSocket(B);
    controls.get(B)!.reopen(reopened);
    emitAmbient(reopened, "PasswordRequired", { game_code: "ABC123" });

    // ...and still after it, from the new socket, tagged with the authority
    // that asked for the password. A subscriber holds no socket, so this is
    // only true because the store re-attached its own listener.
    expect(frames).toHaveLength(2);
    expect(frames[frames.length - 1]).toEqual({
      frame: { kind: "passwordRequired", gameCode: "ABC123" },
      url: B,
    });
    detachAmbient();
    detach?.();
  });

  it("does not list games from a join-origin socket", async () => {
    const A = "wss://a.example/ws";
    const AD_HOC = "wss://adhoc.example/ws";
    useMultiplayerStore.setState({
      hostingServer: A,
      userLobbySources: [{ url: A, name: "a.example", origin: "user" }],
      sourceStatus: new Map(),
    });
    driveReconnect();
    vi.mocked(openPhaseSocket).mockImplementation(
      async (url: string) =>
        fakeSocket(url) as unknown as Awaited<ReturnType<typeof openPhaseSocket>>,
    );
    brokerMocks.lookupJoinTargetOver.mockResolvedValue({
      ok: true,
      info: { is_p2p: false, format_config: null },
    });

    const detach = await useMultiplayerStore.getState().subscribeLobby(() => {});
    const origin = adHocLobbySource(AD_HOC) as LobbySource;
    await useMultiplayerStore.getState().lookupJoinTarget("ABC123", origin);

    // The ad-hoc channel never gets a lobby listener attached, so no frame on
    // it can reach a subscriber; the browsed source's channel does have one.
    // (Paired positive below — a bare `not.toHaveBeenCalled` here would pass
    // even if fan-out were broken everywhere.)
    expect(brokerMocks.lobbyUpdaters.has(AD_HOC)).toBe(false);
    expect(brokerMocks.lobbyUpdaters.has(A)).toBe(true);
    // The RPC's channel is closed once it settles: no lingering reconnect
    // loop and no status row for a server nobody browses.
    expect(useMultiplayerStore.getState().sourceStatus.has(AD_HOC)).toBe(false);
    detach?.();
  });

  it("leaves nothing behind when a join-origin dial fails", async () => {
    const A = "wss://a.example/ws";
    const AD_HOC = "wss://adhoc.example/ws";
    useMultiplayerStore.setState({
      hostingServer: A,
      userLobbySources: [{ url: A, name: "a.example", origin: "user" }],
      sourceStatus: new Map(),
    });
    driveReconnect();
    vi.mocked(openPhaseSocket).mockImplementation(async (url: string) => {
      if (url === AD_HOC) {
        throw new HandshakeError("ws_error", "connection refused");
      }
      return fakeSocket(url) as unknown as Awaited<ReturnType<typeof openPhaseSocket>>;
    });

    const detach = await useMultiplayerStore.getState().subscribeLobby(() => {});
    const origin = adHocLobbySource(AD_HOC) as LobbySource;
    const result = await useMultiplayerStore
      .getState()
      .lookupJoinTarget("ABC123", origin);

    // Reach-guards: the dial reached the refusal branch, and the browsed
    // source DOES keep a status row — so the negative below is measuring the
    // failed ad-hoc channel's cleanup, not an empty map.
    expect(result).toMatchObject({ ok: false, reason: "connection_lost" });
    expect(useMultiplayerStore.getState().sourceStatus.has(A)).toBe(true);
    // A mistyped host is the likeliest way to reach this branch; each attempt
    // must not accumulate a dead reconnect handle and a phantom status row.
    expect(useMultiplayerStore.getState().sourceStatus.has(AD_HOC)).toBe(false);
    detach?.();
  });

  // ── Merged-list ordering ────────────────────────────────────────────────

  it("orders official rows first, then by score, then by wait time", () => {
    const official: LobbySource = { url: PRESET_URL, name: "official", origin: "official" };
    const scored: LobbySource = { url: "wss://s.example/ws", name: "s", origin: "user", score: 70 };
    const unscored: LobbySource = { url: "wss://u.example/ws", name: "u", origin: "user" };
    const zero: LobbySource = { url: "wss://z.example/ws", name: "z", origin: "user", score: 0 };

    const entry = (source: LobbySource, createdAt: number, code: string): LobbyGameEntry => ({
      game: lobbyGame({ game_code: code, created_at: createdAt }),
      source,
    });

    const ordered = [
      entry(unscored, 100, "UNSC1"),
      entry(scored, 300, "SCOR1"),
      entry(official, 400, "OFFI1"),
      entry(zero, 200, "ZERO1"),
    ]
      .sort(compareLobbyGameEntries)
      .map((e) => e.game.game_code);

    // Official first despite being newest; then score descending with an
    // absent score ranking below an explicit 0.
    expect(ordered).toEqual(["OFFI1", "SCOR1", "ZERO1", "UNSC1"]);
  });

  it("breaks ties on the longest-waiting table", () => {
    const source: LobbySource = { url: "wss://s.example/ws", name: "s", origin: "user" };
    const older: LobbyGameEntry = {
      game: lobbyGame({ game_code: "OLD11", created_at: 10 }),
      source,
    };
    const newer: LobbyGameEntry = {
      game: lobbyGame({ game_code: "NEW11", created_at: 20 }),
      source,
    };

    expect([newer, older].sort(compareLobbyGameEntries).map((e) => e.game.game_code)).toEqual([
      "OLD11",
      "NEW11",
    ]);
  });

  it("canonicalises a hand-added source's URL and host name", () => {
    expect(userLobbySource("  WSS://Play.Example.COM/ws  ")).toEqual({
      url: "wss://play.example.com/ws",
      name: "play.example.com",
      origin: "user",
    });
    expect(userLobbySource("wss:")).toBeNull();
  });

  // ── Directory sources ───────────────────────────────────────────────────

  function directoryRow(
    overrides: Partial<DirectoryRow> & { url: string },
  ): DirectoryRow {
    return {
      name: "listed",
      mode: "LobbyOnly",
      server_version: "0.71.0",
      protocol_version: PROTOCOL_VERSION,
      lobby_protocol_version: LOBBY_PROTOCOL_VERSION,
      current_players: 0,
      first_seen_ms: 1_700_000_000_000,
      last_seen_ms: 1_700_000_060_000,
      score: null,
      ...overrides,
    };
  }

  /** Project fixtures through the PRODUCTION projection, so a test row carries
   * the same canonical URL and the same stored `rejection` a real listing
   * would. */
  function directoryEntries(
    ...rows: (Partial<DirectoryRow> & { url: string })[]
  ): DirectorySource[] {
    return projectDirectoryBody({
      directory_version: DIRECTORY_VERSION,
      servers: rows.map(directoryRow),
    })!;
  }

  const dialedUrls = () => lobbySources(useMultiplayerStore.getState()).map((s) => s.url);

  // V-U11i
  it("keeps a directory disable across the entry disappearing and returning", () => {
    const URL_A = "wss://a.example/ws";
    const URL_B = "wss://b.example/ws";
    useMultiplayerStore.setState({ directorySources: directoryEntries({ url: URL_A }) });
    expect(dialedUrls()).toContain(URL_A);

    useMultiplayerStore.getState().setDirectorySourceEnabled(URL_A, false);
    useMultiplayerStore.setState({ directorySources: [] });
    expect(useMultiplayerStore.getState().disabledDirectorySources).toEqual([URL_A]);

    useMultiplayerStore.setState({
      directorySources: directoryEntries({ url: URL_A }, { url: URL_B }),
    });
    expect(useMultiplayerStore.getState().disabledDirectorySources).toEqual([URL_A]);
    expect(dialedUrls()).not.toContain(URL_A);
    // Paired: a different URL seeded in the same step IS dialed, so the
    // absence above is the disable and not an empty projection.
    expect(dialedUrls()).toContain(URL_B);
  });

  // V-U11l
  it("closes a directory source's channel when it is switched off", async () => {
    const URL_A = "wss://a.example/ws";
    const URL_B = "wss://b.example/ws";
    useMultiplayerStore.setState({
      directorySources: directoryEntries({ url: URL_A }, { url: URL_B }),
    });
    driveReconnect();
    vi.mocked(openPhaseSocket).mockImplementation(
      async (url: string) =>
        fakeSocket(url) as unknown as Awaited<ReturnType<typeof openPhaseSocket>>,
    );
    const detach = await useMultiplayerStore.getState().subscribeLobby(() => {});
    await waitFor(() => {
      expect(useMultiplayerStore.getState().sourceStatus.has(URL_A)).toBe(true);
    });

    useMultiplayerStore.getState().setDirectorySourceEnabled(URL_A, false);

    expect(useMultiplayerStore.getState().sourceStatus.has(URL_A)).toBe(false);
    // Paired: the enabled sibling keeps its row, so the teardown was scoped.
    expect(useMultiplayerStore.getState().sourceStatus.has(URL_B)).toBe(true);
    detach?.();
  });

  // V-U11m
  it("normalizes the persisted directory disable list", () => {
    expect(normalizeDisabledDirectorySources(undefined)).toEqual([]);
    expect(normalizeDisabledDirectorySources("nope")).toEqual([]);
    expect(normalizeDisabledDirectorySources([1, null, {}])).toEqual([]);
    expect(normalizeDisabledDirectorySources(["not a url"])).toEqual([]);
    // Deduped THROUGH the canonicaliser: two spellings of one authority are
    // one disable.
    expect(
      normalizeDisabledDirectorySources(["wss://a.example", "wss://a.example/"]),
    ).toEqual(["wss://a.example/"]);
    // The default is read from the initial state, never from a snapshot this
    // file's `beforeEach` wrote itself.
    expect(useMultiplayerStore.getInitialState().disabledDirectorySources).toEqual([]);
  });

  // V-U11n
  it("lets a currently-listed server be pinned as a hand-added source", () => {
    const URL_A = "wss://a.example/ws";
    useMultiplayerStore.setState({ directorySources: directoryEntries({ url: URL_A }) });
    expect(useMultiplayerStore.getState().addUserLobbySource(URL_A)).toMatchObject({
      ok: true,
    });

    const listed = lobbySources(useMultiplayerStore.getState()).filter(
      (s) => s.url === URL_A,
    );
    expect(listed).toHaveLength(1);
    expect(listed[0].origin).toBe("user");
    // Paired: a PRESET URL is still a duplicate — the rule was relaxed for
    // directory listings only.
    expect(useMultiplayerStore.getState().addUserLobbySource(PRESET_URL)).toEqual({
      ok: false,
      reason: "duplicate",
    });
  });

  // V-U11o
  it("keeps a removed user entry browsable while the directory still lists it", async () => {
    const LISTED = "wss://listed.example/ws";
    const LONE = "wss://lone.example/ws";
    useMultiplayerStore.setState({
      directorySources: directoryEntries({ url: LISTED }),
      userLobbySources: [userLobbySource(LISTED)!, userLobbySource(LONE)!],
    });
    driveReconnect();
    vi.mocked(openPhaseSocket).mockImplementation(
      async (url: string) =>
        fakeSocket(url) as unknown as Awaited<ReturnType<typeof openPhaseSocket>>,
    );
    const detach = await useMultiplayerStore.getState().subscribeLobby(() => {});
    await waitFor(() => {
      expect(useMultiplayerStore.getState().sourceStatus.has(LONE)).toBe(true);
    });

    useMultiplayerStore.getState().removeUserLobbySource(LISTED);
    const stillListed = lobbySources(useMultiplayerStore.getState()).filter(
      (s) => s.url === LISTED,
    );
    expect(stillListed).toHaveLength(1);
    expect(stillListed[0].origin).toBe("directory");
    expect(useMultiplayerStore.getState().sourceStatus.has(LISTED)).toBe(true);

    // Paired: a user entry with no directory twin is removed AND torn down.
    useMultiplayerStore.getState().removeUserLobbySource(LONE);
    expect(dialedUrls()).not.toContain(LONE);
    expect(useMultiplayerStore.getState().sourceStatus.has(LONE)).toBe(false);
    detach?.();
  });

  // V-U15f — the inversion of phase 4's V-U11p. Hosting placement over a
  // directory listing is now a supported, disclosed choice, so the listing
  // RESOLVES instead of falling through — and the join-origin fallback that
  // consumes the result must still dial the same URL.
  it("resolves a directory listing as the hosting source without moving the dial target", async () => {
    // Pathful ON PURPOSE: a pathless announced URL projects to a DIFFERENT
    // `source.url`, so a pathless fixture whose two spellings drift would make
    // every `find` below return undefined and the row would pass whatever the
    // filter does.
    const URL_D = "wss://d.example/ws";
    useMultiplayerStore.setState({
      directorySources: directoryEntries({
        url: URL_D,
        score: {
          value: 88,
          samples: 50,
          success_rate: 1,
          completion_rate: 1,
          median_rtt_ms: 20,
        },
      }),
      // A leaked disable would void the fixture the same way a drifting URL
      // would.
      disabledDirectorySources: [],
      userLobbySources: [],
      hostingServer: URL_D,
      sourceStatus: new Map(),
    });
    // Reach-guard, BEFORE the call: without it the negative half passes on an
    // absent fixture.
    expect(
      lobbySources(useMultiplayerStore.getState()).some(
        (s) => s.origin === "directory" && s.url === URL_D,
      ),
    ).toBe(true);

    const resolved = hostingLobbySource(useMultiplayerStore.getState());
    // Was "user" / undefined before this phase: the listing was filtered out
    // and the fall-through synthesised an ad-hoc source at the same URL.
    expect(resolved?.origin).toBe("directory");
    expect(resolved?.score).toBe(88);

    // The inertness leg. `hostingLobbySource` feeds the join-origin fallback in
    // both of its production consumers, so what must NOT have changed is the
    // URL a join opens on — only the label and score attached to it.
    driveReconnect();
    vi.mocked(openPhaseSocket).mockImplementation(
      async (url: string) =>
        fakeSocket(url) as unknown as Awaited<ReturnType<typeof openPhaseSocket>>,
    );
    brokerMocks.lookupJoinTargetOver.mockResolvedValue({ ok: true, info: {} });
    await useMultiplayerStore
      .getState()
      .lookupJoinTarget("ABCDE", hostingLobbySource(useMultiplayerStore.getState())!);
    expect(openPhaseSocket).toHaveBeenCalledWith(URL_D, { surface: "lobby" });

    // Discriminating control. `adHocLobbySource` IS `userLobbySource`, so a
    // hand-added entry with no status row is deep-equal to the synthesis of
    // the same URL — a control built that way would pass even against a filter
    // that refused everything. Seeding a status row gives the FOUND source
    // `kind: "Full"`, which the ad-hoc synthesis cannot produce, and `kind` is
    // the only field that separates the two paths.
    useMultiplayerStore.setState({
      userLobbySources: [userLobbySource(URL_D)!],
      sourceStatus: new Map([
        [
          URL_D,
          {
            state: "open" as const,
            serverInfo: server("Full", PROTOCOL_VERSION, LOBBY_PROTOCOL_VERSION),
            playerCount: null,
          },
        ],
      ]),
    });
    expect(hostingLobbySource(useMultiplayerStore.getState())?.kind).toBe("Full");
  });

  // ── U12: connect-outcome reporting ──────────────────────────────────────

  /** Open every enabled source's channel through the mocked `withReconnect`,
   * with a fake socket per URL. */
  function stubSocketsPerUrl(): void {
    vi.mocked(openPhaseSocket).mockImplementation(
      async (url: string) =>
        fakeSocket(url) as unknown as Awaited<ReturnType<typeof openPhaseSocket>>,
    );
  }

  // V-U12a
  it("reports one connect_ok per dialed directory source, with its rtt", async () => {
    const LISTED = "wss://listed.example/ws";
    const OFF = "wss://off.example/ws";
    useMultiplayerStore.setState({
      directorySources: directoryEntries({ url: LISTED }, { url: OFF }),
      // Paired negative: LISTED-BUT-DISABLED. It is in the directory and is not
      // dialed, so a reporter keyed on the LISTING rather than on the DIAL
      // would report it too.
      disabledDirectorySources: [OFF],
      hostingServer: LISTED,
    });
    driveReconnect();
    stubSocketsPerUrl();

    const detach = await useMultiplayerStore.getState().subscribeLobby(() => {});
    await waitFor(() => {
      expect(useMultiplayerStore.getState().sourceStatus.has(LISTED)).toBe(true);
    });

    const reported = metricsMocks.reportConnectOutcome.mock.calls;
    expect(reported).toHaveLength(1);
    expect(reported[0][0]).toBe(LISTED);
    expect(reported[0][1]).toBe("connect_ok");
    expect(typeof reported[0][2]).toBe("number");
    expect(reported.some(([url]) => url === OFF)).toBe(false);
    detach?.();
  });

  // V-U12b
  it("reports the announced key, and reports nothing for a shadowed listing", async () => {
    // Pathless ON PURPOSE: `wss://a.example` canonicalises to
    // `wss://a.example/`, so the announced and client spellings provably
    // DIFFER here. With a pathful fixture the two coincide and this row would
    // pass whichever one the code sent.
    const ANNOUNCED = "wss://a.example";
    const CLIENT = "wss://a.example/";
    useMultiplayerStore.setState({
      directorySources: directoryEntries({ url: ANNOUNCED }),
      userLobbySources: [],
      hostingServer: CLIENT,
    });
    driveReconnect();
    stubSocketsPerUrl();

    const detach = await useMultiplayerStore.getState().subscribeLobby(() => {});
    await waitFor(() => {
      expect(useMultiplayerStore.getState().sourceStatus.has(CLIENT)).toBe(true);
    });

    expect(metricsMocks.reportConnectOutcome).toHaveBeenCalledTimes(1);
    expect(metricsMocks.reportConnectOutcome.mock.calls[0][0]).toBe(ANNOUNCED);
    expect(metricsMocks.reportConnectOutcome.mock.calls[0][0]).not.toBe(CLIENT);
    detach?.();

    // Second half, the control: the SAME host, now also claimed by a
    // hand-added entry, so the listing is shadowed out of the join and the
    // client can no longer name it to the directory. No report at all.
    useMultiplayerStore.getState().closeSubscriptionSocket();
    metricsMocks.reportConnectOutcome.mockClear();
    useMultiplayerStore.setState({
      directorySources: directoryEntries({ url: ANNOUNCED }),
      userLobbySources: [userLobbySource(CLIENT)!],
    });
    driveReconnect();
    const detachTwo = await useMultiplayerStore.getState().subscribeLobby(() => {});
    await waitFor(() => {
      expect(useMultiplayerStore.getState().sourceStatus.has(CLIENT)).toBe(true);
    });
    expect(metricsMocks.reportConnectOutcome).not.toHaveBeenCalled();
    detachTwo?.();
  });

  // V-U12c
  it("reports connect_fail with no rtt, and still lets the error propagate", async () => {
    const LISTED = "wss://listed.example/ws";
    useMultiplayerStore.setState({
      directorySources: directoryEntries({ url: LISTED }),
      hostingServer: LISTED,
    });
    driveReconnect();
    vi.mocked(openPhaseSocket).mockRejectedValue(
      new HandshakeError("ws_error", "could not reach the server"),
    );

    const detach = await useMultiplayerStore.getState().subscribeLobby(() => {});
    await waitFor(() => {
      // Reach-guard on the RETHROW: the store only reaches "offline" because
      // the factory's rejection propagated past the reporter.
      expect(useMultiplayerStore.getState().sourceStatus.get(LISTED)?.state).toBe("offline");
    });

    expect(metricsMocks.reportConnectOutcome).toHaveBeenCalledTimes(1);
    const [url, outcome, rtt] = metricsMocks.reportConnectOutcome.mock.calls[0];
    expect(url).toBe(LISTED);
    expect(outcome).toBe("connect_fail");
    expect(rtt).toBeUndefined();
    detach?.();
  });

  // V-U12d
  it("reports only the first attempt of a channel, not every re-dial", async () => {
    const A = "wss://a-listed.example/ws";
    const B = "wss://b-listed.example/ws";
    useMultiplayerStore.setState({
      directorySources: directoryEntries({ url: A }, { url: B }),
      hostingServer: A,
    });
    const controls = driveReconnectWithFlaps();
    stubSocketsPerUrl();

    const detach = await useMultiplayerStore.getState().subscribeLobby(() => {});
    await waitFor(() => {
      expect(controls.has(A)).toBe(true);
    });
    // Paired positive: a SECOND, different source opening does add a call, so
    // "exactly one for A" is not "the emitter never fires twice".
    expect(metricsMocks.reportConnectOutcome).toHaveBeenCalledTimes(2);

    const opensBefore = vi.mocked(openPhaseSocket).mock.calls.length;
    controls.get(A)!.drop();
    // The factory-faithful reopen: the real `withReconnect` re-invokes the
    // factory with a bumped attempt index. `reopen` would not, which is what
    // made this row vacuous against the harness as it stood.
    await controls.get(A)!.reopenViaFactory();

    // Reach-guard on the reopen: the factory really did run again.
    expect(vi.mocked(openPhaseSocket).mock.calls.length).toBe(opensBefore + 1);
    // Still two: the re-dial reported nothing.
    expect(metricsMocks.reportConnectOutcome).toHaveBeenCalledTimes(2);
    expect(
      metricsMocks.reportConnectOutcome.mock.calls.filter(([url]) => url === A),
    ).toHaveLength(1);

    // The egress check. Defence-in-depth, not the mitigation: the module mock
    // is what prevents a send, and this confirms the recording stub — not the
    // network — is what received every report above.
    expect(navigator.sendBeacon).not.toHaveBeenCalled();
    expect(globalThis.fetch).not.toHaveBeenCalled();
    detach?.();
  });

  // ── U18: the dial gate ──────────────────────────────────────────────────

  // V-U18a + V-U18b
  it("refuses to dial a directory source below the lobby protocol floor", async () => {
    const BAD_URL = "wss://old.example/ws";
    const GOOD_URL = "wss://new.example/ws";
    useMultiplayerStore.setState({
      directorySources: directoryEntries(
        {
          url: BAD_URL,
          lobby_protocol_version: MIN_SUPPORTED_SERVER_LOBBY_PROTOCOL - 1,
        },
        { url: GOOD_URL },
      ),
      userLobbySources: [],
    });
    driveReconnect();
    vi.mocked(openPhaseSocket).mockImplementation(
      async (url: string) =>
        fakeSocket(url) as unknown as Awaited<ReturnType<typeof openPhaseSocket>>,
    );

    const detach = await useMultiplayerStore.getState().subscribeLobby(() => {});

    // Reach-guards: the compatible sibling IS dialed, and the refused source
    // is present in the derived list — the negative is not passing because the
    // fixture was absent.
    expect(openPhaseSocket).toHaveBeenCalledWith(GOOD_URL, { surface: "lobby" });
    expect(dialedUrls()).toContain(BAD_URL);
    expect(openPhaseSocket).not.toHaveBeenCalledWith(BAD_URL, expect.anything());

    // V-U18b: the gate sits before `channelFor`, so a refused source writes no
    // status row and cannot read as "offline"/degraded.
    await waitFor(() => {
      expect(useMultiplayerStore.getState().sourceStatus.has(GOOD_URL)).toBe(true);
    });
    expect(useMultiplayerStore.getState().sourceStatus.has(BAD_URL)).toBe(false);
    detach?.();
  });

  // V-U18c
  it("gates the join path on the same verdict as the browse path", async () => {
    const BAD_URL = "wss://old.example/ws";
    const GOOD_URL = "wss://new.example/ws";
    const entries = directoryEntries(
      { url: BAD_URL, lobby_protocol_version: MIN_SUPPORTED_SERVER_LOBBY_PROTOCOL - 1 },
      { url: GOOD_URL },
    );
    useMultiplayerStore.setState({ directorySources: entries, userLobbySources: [] });
    driveReconnect();
    vi.mocked(openPhaseSocket).mockImplementation(
      async (url: string) =>
        fakeSocket(url) as unknown as Awaited<ReturnType<typeof openPhaseSocket>>,
    );
    brokerMocks.lookupJoinTargetOver.mockResolvedValue({
      ok: true,
      info: { is_p2p: false, format_config: null },
    });
    const bad = entries.find((e) => e.source.url === BAD_URL)!.source;
    const good = entries.find((e) => e.source.url === GOOD_URL)!.source;

    const refused = await useMultiplayerStore.getState().lookupJoinTarget("ABCDE", bad);
    expect(refused).toMatchObject({ ok: false, reason: "connection_lost" });
    expect(openPhaseSocket).not.toHaveBeenCalledWith(BAD_URL, expect.anything());

    // Paired: the compatible sibling reaches the RPC over a real socket.
    const allowed = await useMultiplayerStore.getState().lookupJoinTarget("ABCDE", good);
    expect(allowed).toMatchObject({ ok: true });
    expect(brokerMocks.lookupJoinTargetOver).toHaveBeenCalled();
  });

  // V-U18e
  it("takes the verdict on the lobby surface, not the full-game one", async () => {
    const URL_F = "wss://fullstale.example/ws";
    const entries = directoryEntries({
      url: URL_F,
      mode: "Full",
      protocol_version: PROTOCOL_VERSION - 1,
      lobby_protocol_version: LOBBY_PROTOCOL_VERSION,
    });
    // The full-game surface refuses exactly this identity
    // (`isServerCompatible(server("Full", PROTOCOL_VERSION - 1, …)) === false`,
    // asserted above in this file). The lobby surface must not.
    expect(entries[0].rejection).toBeNull();

    useMultiplayerStore.setState({ directorySources: entries, userLobbySources: [] });
    driveReconnect();
    vi.mocked(openPhaseSocket).mockImplementation(
      async (url: string) =>
        fakeSocket(url) as unknown as Awaited<ReturnType<typeof openPhaseSocket>>,
    );
    const detach = await useMultiplayerStore.getState().subscribeLobby(() => {});
    expect(openPhaseSocket).toHaveBeenCalledWith(URL_F, { surface: "lobby" });
    detach?.();
  });

  // V-U18f
  it("accepts a lobby version newer than this client's — no ceiling", async () => {
    const URL_N = "wss://newer.example/ws";
    const entries = directoryEntries({
      url: URL_N,
      lobby_protocol_version: LOBBY_PROTOCOL_VERSION + 5,
    });
    expect(entries[0].rejection).toBeNull();

    useMultiplayerStore.setState({ directorySources: entries, userLobbySources: [] });
    driveReconnect();
    vi.mocked(openPhaseSocket).mockImplementation(
      async (url: string) =>
        fakeSocket(url) as unknown as Awaited<ReturnType<typeof openPhaseSocket>>,
    );
    const detach = await useMultiplayerStore.getState().subscribeLobby(() => {});
    expect(openPhaseSocket).toHaveBeenCalledWith(URL_N, { surface: "lobby" });
    detach?.();
  });

  // V-U18h — the gate is keyed through the SHADOWING predicate, so a preset or
  // hand-added URL the directory also lists is still judged at the handshake.
  it("still dials a listed-but-incompatible server the user pinned as their own", async () => {
    const URL_X = "wss://x.example/ws";
    const belowFloor = (url: string) =>
      directoryEntries({
        url,
        lobby_protocol_version: MIN_SUPPORTED_SERVER_LOBBY_PROTOCOL - 1,
      });

    async function dial(claim: Partial<Parameters<typeof useMultiplayerStore.setState>[0]>) {
      useMultiplayerStore.getState().closeSubscriptionSocket();
      vi.mocked(openPhaseSocket).mockClear();
      useMultiplayerStore.setState({
        userLobbySources: [],
        sourceStatus: new Map(),
        disabledDirectorySources: [],
        ...claim,
      });
      driveReconnect();
      vi.mocked(openPhaseSocket).mockImplementation(
        async (url: string) =>
          fakeSocket(url) as unknown as Awaited<ReturnType<typeof openPhaseSocket>>,
      );
      return useMultiplayerStore.getState().subscribeLobby(() => {});
    }

    // (i) A PURE directory listing at URL_X: gated, no socket, no status row.
    let detach = await dial({ directorySources: belowFloor(URL_X) });
    expect(openPhaseSocket).not.toHaveBeenCalledWith(URL_X, expect.anything());
    expect(useMultiplayerStore.getState().sourceStatus.has(URL_X)).toBe(false);
    detach?.();

    // (ii) The SAME URL, the SAME below-floor row, now also hand-added. The
    // user's explicit claim wins and the server is judged at the handshake —
    // the only difference between the two halves is who claims the URL.
    detach = await dial({
      directorySources: belowFloor(URL_X),
      userLobbySources: [userLobbySource(URL_X)!],
    });
    expect(openPhaseSocket).toHaveBeenCalledWith(URL_X, { surface: "lobby" });
    await waitFor(() => {
      expect(useMultiplayerStore.getState().sourceStatus.has(URL_X)).toBe(true);
    });
    detach?.();

    // Third leg, same shape: a preset URL the directory lists as incompatible
    // is a preset, and presets are never gated.
    detach = await dial({ directorySources: belowFloor(PRESET_URL) });
    expect(openPhaseSocket).toHaveBeenCalledWith(PRESET_URL, { surface: "lobby" });
    detach?.();
  });
});

describe("tournament credential storage (sessionStorage, not localStorage)", () => {
  const SESSION_KEY = "phase-tournament-credentials";

  beforeEach(() => {
    sessionStorage.clear();
    localStorageItems.clear();
    useMultiplayerStore.setState({ tournamentCredentials: {} });
  });

  it("writes credentials to sessionStorage and NOT to the localStorage persist blob", () => {
    act(() => {
      useMultiplayerStore.setState((state) => ({
        tournamentCredentials: rememberTournamentCredential(
          state.tournamentCredentials,
          "TOUR01",
          { organizerToken: "secret" },
        ),
      }));
    });

    // Present in sessionStorage.
    const session = JSON.parse(sessionStorage.getItem(SESSION_KEY) ?? "null");
    expect(session?.TOUR01?.organizerToken).toBe("secret");

    // Absent from the localStorage persist blob — the whole point of the move.
    const persisted = JSON.parse(localStorageItems.get("phase-multiplayer") ?? "null");
    expect(persisted?.state?.tournamentCredentials).toBeUndefined();
  });

  it("hydrates credentials from sessionStorage into the store", () => {
    // The store is already empty from `beforeEach`; seed sessionStorage with no
    // intervening `setState`, or the change subscription would wipe the seed
    // (an emptied map removes the key).
    sessionStorage.setItem(
      SESSION_KEY,
      JSON.stringify({
        TOUR01: {
          playerToken: "secret",
          playerOrigin: "wss://o.example/ws",
          updatedAt: 5,
        },
      }),
    );

    hydrateSessionTournamentCredentials();

    expect(
      useMultiplayerStore.getState().tournamentCredentials.TOUR01?.playerToken,
    ).toBe("secret");
  });

  // Maintainer [HIGH] #2: a legacy persisted credential with NO recorded origin
  // is an authority bypass — it could be replayed against an unintended broker.
  // Fail closed: drop the origin-less token on load.
  it("drops an origin-less (legacy) stored credential on hydration", () => {
    sessionStorage.setItem(
      SESSION_KEY,
      JSON.stringify({
        // Organizer token with no organizerOrigin, and a player token with no
        // playerOrigin — both legacy, both must be dropped.
        LEGACY: { organizerToken: "org", updatedAt: 1 },
        MIXED: {
          organizerToken: "org2",
          playerToken: "ply",
          playerOrigin: "wss://o.example/ws",
          updatedAt: 2,
        },
      }),
    );

    hydrateSessionTournamentCredentials();

    const creds = useMultiplayerStore.getState().tournamentCredentials;
    // The wholly origin-less credential is gone entirely.
    expect(creds.LEGACY).toBeUndefined();
    // The mixed one keeps only the token whose origin survived.
    expect(creds.MIXED?.organizerToken).toBeUndefined();
    expect(creds.MIXED?.playerToken).toBe("ply");
  });

  it("removes the sessionStorage key when the credential map empties", () => {
    act(() => {
      useMultiplayerStore.setState((state) => ({
        tournamentCredentials: rememberTournamentCredential(
          state.tournamentCredentials,
          "TOUR01",
          { organizerToken: "secret" },
        ),
      }));
    });
    expect(sessionStorage.getItem(SESSION_KEY)).not.toBeNull();

    act(() => {
      useMultiplayerStore.setState({ tournamentCredentials: {} });
    });
    expect(sessionStorage.getItem(SESSION_KEY)).toBeNull();
  });
});


describe("proactive credential rotation", () => {
  const NOW = 1_700_000_000_000;
  const MARGIN = 24 * 60 * 60 * 1000;

  /** A socket whose only load-bearing property here is the broker's advertised
   *  lobby version — the version gate reads exactly that. */
  function socketAtLobbyVersion(
    lobbyProtocolVersion: number | undefined,
  ): PhaseSocket {
    return {
      serverInfo: {
        version: "0.0.0",
        buildCommit: "test",
        protocolVersion: 1,
        mode: "LobbyOnly",
        lobbyProtocolVersion,
      },
    } as unknown as PhaseSocket;
  }

  function seedOrganizer(expiresAtMs: number | undefined): void {
    useMultiplayerStore.setState({
      tournamentCredentials: {
        TOUR01: {
          organizerToken: "old",
          ...(expiresAtMs !== undefined
            ? { organizerTokenExpiresAtMs: expiresAtMs }
            : {}),
          updatedAt: 0,
        },
      },
    });
  }

  beforeEach(() => {
    sessionStorage.clear();
    vi.mocked(renewTournamentCredentialOver).mockReset();
    useMultiplayerStore.setState({ tournamentCredentials: {} });
  });

  it("shouldRenewCredential renews only a still-valid credential inside the margin", () => {
    // No expiry known (a pre-v6 broker minted none) -> never.
    expect(shouldRenewCredential(undefined, NOW, MARGIN)).toBe(false);
    // Already expired -> never: an expired credential is unrenewable, so this
    // would only draw a refusal.
    expect(shouldRenewCredential(NOW, NOW, MARGIN)).toBe(false);
    expect(shouldRenewCredential(NOW - 1, NOW, MARGIN)).toBe(false);
    // Valid but outside the margin -> not yet (no needless round trip).
    expect(shouldRenewCredential(NOW + MARGIN + 1, NOW, MARGIN)).toBe(false);
    // Valid and within the margin (inclusive at exactly the margin) -> renew.
    expect(shouldRenewCredential(NOW + MARGIN, NOW, MARGIN)).toBe(true);
    expect(shouldRenewCredential(NOW + 1, NOW, MARGIN)).toBe(true);
  });

  it("does NOT rotate against a broker below the recoverable-rotation floor", async () => {
    // Near expiry, so the ONLY thing stopping a rotation is the version gate:
    // an old broker invalidates instantly, so proactively rotating there would
    // risk stranding on a lost reply.
    seedOrganizer(NOW + 1000);
    const controller = new AbortController();
    const token = await maybeRenewNearExpiry(
      useMultiplayerStore.setState,
      useMultiplayerStore.getState,
      socketAtLobbyVersion(8),
      "wss://o.example/ws",
      "TOUR01",
      "organizer",
      "old",
      controller.signal,
      NOW,
    );
    expect(token).toBe("old");
    expect(renewTournamentCredentialOver).not.toHaveBeenCalled();
    expect(
      useMultiplayerStore.getState().tournamentCredentials.TOUR01
        ?.organizerToken,
    ).toBe("old");
  });

  it("does NOT rotate a credential that is not yet near expiry", async () => {
    seedOrganizer(NOW + MARGIN + 60_000); // well outside the margin
    const controller = new AbortController();
    const token = await maybeRenewNearExpiry(
      useMultiplayerStore.setState,
      useMultiplayerStore.getState,
      socketAtLobbyVersion(9),
      "wss://o.example/ws",
      "TOUR01",
      "organizer",
      "old",
      controller.signal,
      NOW,
    );
    expect(token).toBe("old");
    expect(renewTournamentCredentialOver).not.toHaveBeenCalled();
  });

  it("does NOT rotate a credential with no known expiry", async () => {
    seedOrganizer(undefined); // pre-v6 broker minted no expiry
    const controller = new AbortController();
    const token = await maybeRenewNearExpiry(
      useMultiplayerStore.setState,
      useMultiplayerStore.getState,
      socketAtLobbyVersion(9),
      "wss://o.example/ws",
      "TOUR01",
      "organizer",
      "old",
      controller.signal,
      NOW,
    );
    expect(token).toBe("old");
    expect(renewTournamentCredentialOver).not.toHaveBeenCalled();
  });

  it("rotates and adopts the fresh secret when near expiry against a v9 broker", async () => {
    seedOrganizer(NOW + 1000);
    const newExpiry = NOW + 7 * 24 * 60 * 60 * 1000;
    vi.mocked(renewTournamentCredentialOver).mockResolvedValue({
      ok: true,
      value: {
        code: "TOUR01",
        role: "Organizer",
        token: "fresh",
        expires_at_ms: newExpiry,
      },
    });

    const controller = new AbortController();
    const token = await maybeRenewNearExpiry(
      useMultiplayerStore.setState,
      useMultiplayerStore.getState,
      socketAtLobbyVersion(9),
      "wss://o.example/ws",
      "TOUR01",
      "organizer",
      "old",
      controller.signal,
      NOW,
    );

    expect(renewTournamentCredentialOver).toHaveBeenCalledWith(
      expect.anything(),
      "TOUR01",
      "Organizer", // the CAPITALIZED wire role
      "old",
      expect.any(String), // the client-minted rotation nonce
      expect.objectContaining({ signal: controller.signal }),
    );
    expect(token).toBe("fresh");
    const stored = useMultiplayerStore.getState().tournamentCredentials.TOUR01;
    expect(stored?.organizerToken).toBe("fresh");
    expect(stored?.organizerTokenExpiresAtMs).toBe(newExpiry);
    // The pending nonce is cleared once the rotation confirms.
    expect(stored?.organizerPendingRotationNonce).toBeUndefined();
  });

  // The #8782 [HIGH] regression, client layer: an uncertain renewal must not
  // strand the holder. It retries once in-call with the SAME nonce (to replay a
  // committed-but-lost rotation), and if still uncertain leaves the held token
  // and the PERSISTED nonce in place so the next attempt recovers.
  it("retries with the same nonce on an uncertain result and persists it for recovery", async () => {
    seedOrganizer(NOW + 1000);
    // A genuinely uncertain result (not an abort): triggers the in-call retry.
    vi.mocked(renewTournamentCredentialOver).mockResolvedValue({
      ok: false,
      reason: "timeout",
      message: "timeout",
    });

    const controller = new AbortController();
    const token = await maybeRenewNearExpiry(
      useMultiplayerStore.setState,
      useMultiplayerStore.getState,
      socketAtLobbyVersion(9),
      "wss://o.example/ws",
      "TOUR01",
      "organizer",
      "old",
      controller.signal,
      NOW,
    );

    // Initial attempt + one in-call retry, both with the SAME nonce.
    expect(renewTournamentCredentialOver).toHaveBeenCalledTimes(2);
    const firstNonce = vi.mocked(renewTournamentCredentialOver).mock.calls[0][4];
    const retryNonce = vi.mocked(renewTournamentCredentialOver).mock.calls[1][4];
    expect(retryNonce).toBe(firstNonce);

    // The held token flows through to the action; the secret is not advanced.
    expect(token).toBe("old");
    const stored = useMultiplayerStore.getState().tournamentCredentials.TOUR01;
    expect(stored?.organizerToken).toBe("old");
    // The nonce is PERSISTED so the next proactive renewal replays rather than
    // minting a fresh nonce the broker would refuse against a superseded token.
    expect(stored?.organizerPendingRotationNonce).toBe(firstNonce);
  });

  it("reuses the persisted nonce on a later attempt, then clears it on recovery", async () => {
    // Seed a credential mid-recovery: a prior uncertain attempt left a nonce.
    useMultiplayerStore.setState({
      tournamentCredentials: {
        TOUR01: {
          organizerToken: "old",
          organizerTokenExpiresAtMs: NOW + 1000,
          organizerPendingRotationNonce: "stuck-nonce",
          updatedAt: 0,
        },
      },
    });
    vi.mocked(renewTournamentCredentialOver).mockResolvedValue({
      ok: true,
      value: {
        code: "TOUR01",
        role: "Organizer",
        token: "recovered",
        expires_at_ms: NOW + 7 * 24 * 60 * 60 * 1000,
      },
    });

    const controller = new AbortController();
    const token = await maybeRenewNearExpiry(
      useMultiplayerStore.setState,
      useMultiplayerStore.getState,
      socketAtLobbyVersion(9),
      "wss://o.example/ws",
      "TOUR01",
      "organizer",
      "old",
      controller.signal,
      NOW,
    );

    // The retry reused the PERSISTED nonce (so the broker can replay), not a
    // fresh one.
    expect(vi.mocked(renewTournamentCredentialOver).mock.calls[0][4]).toBe(
      "stuck-nonce",
    );
    expect(token).toBe("recovered");
    const stored = useMultiplayerStore.getState().tournamentCredentials.TOUR01;
    expect(stored?.organizerToken).toBe("recovered");
    expect(stored?.organizerPendingRotationNonce).toBeUndefined();
  });

  // Superagent P2: two near-expiry gated actions firing at once must not rotate
  // twice (the second would orphan the first's fresh secret). They share one
  // in-flight renewal and both settle on the same surviving secret.
  it("dedupes concurrent near-expiry rotations of the same authority", async () => {
    seedOrganizer(NOW + 1000);
    const newExpiry = NOW + 7 * 24 * 60 * 60 * 1000;
    vi.mocked(renewTournamentCredentialOver).mockImplementation(async () => ({
      ok: true,
      value: {
        code: "TOUR01",
        role: "Organizer",
        token: "fresh",
        expires_at_ms: newExpiry,
      },
    }));

    const controller = new AbortController();
    // Fire both without awaiting between them, so the second observes the first's
    // in-flight renewal rather than starting its own.
    const [a, b] = await Promise.all([
      maybeRenewNearExpiry(
        useMultiplayerStore.setState,
        useMultiplayerStore.getState,
        socketAtLobbyVersion(9),
        "wss://o.example/ws",
        "TOUR01",
        "organizer",
        "old",
        controller.signal,
        NOW,
      ),
      maybeRenewNearExpiry(
        useMultiplayerStore.setState,
        useMultiplayerStore.getState,
        socketAtLobbyVersion(9),
        "wss://o.example/ws",
        "TOUR01",
        "organizer",
        "old",
        controller.signal,
        NOW,
      ),
    ]);

    // Rotated exactly once, and both actions carry the same surviving secret.
    expect(renewTournamentCredentialOver).toHaveBeenCalledTimes(1);
    expect(a).toBe("fresh");
    expect(b).toBe("fresh");
    expect(
      useMultiplayerStore.getState().tournamentCredentials.TOUR01
        ?.organizerToken,
    ).toBe("fresh");
  });

  // Maintainer [HIGH] #1, discriminating: with A's renewal in flight, a host
  // switch to B and a SECOND renewal against B (distinct socket + token) must
  // NOT dedupe onto A's promise — reverting the broker-origin component of the
  // key would make B await A's promise and send A's bearer to B, and this test
  // would catch it. B settles only from B's own response, and A's stale
  // completion afterward cannot clobber B's credential (the CAS adoption).
  it("scopes the dedupe by broker origin: a B renewal never awaits an in-flight A renewal", async () => {
    // Resolve each renewal by hand, keyed by the presented token, so A and B can
    // be driven independently.
    const resolvers: Record<
      string,
      (r: {
        ok: true;
        value: {
          code: string;
          role: "Organizer" | "Player";
          token: string;
          expires_at_ms: number;
        };
      }) => void
    > = {};
    vi.mocked(renewTournamentCredentialOver).mockImplementation(
      (_socket, _code, _role, token) =>
        new Promise((res) => {
          resolvers[token] = res;
        }),
    );
    const now = NOW;

    // Broker A: credential near expiry. Start A's renewal (pending).
    useMultiplayerStore.setState({
      hostingServer: "wss://a.example/ws",
      tournamentCredentials: {
        TOUR01: {
          organizerToken: "A-old",
          organizerTokenExpiresAtMs: now + 1000,
          updatedAt: 0,
        },
      },
    });
    const aInflight = maybeRenewNearExpiry(
      useMultiplayerStore.setState,
      useMultiplayerStore.getState,
      socketAtLobbyVersion(9),
      "wss://a.example/ws", // A's broker origin, passed immutably
      "TOUR01",
      "organizer",
      "A-old",
      new AbortController().signal,
      now,
    );

    // Host switch to B — SAME code, distinct credential — and start B's renewal
    // (distinct socket + token) while A is still pending.
    useMultiplayerStore.setState({
      hostingServer: "wss://b.example/ws",
      tournamentCredentials: {
        TOUR01: {
          organizerToken: "B-old",
          organizerTokenExpiresAtMs: now + 1000,
          updatedAt: 1,
        },
      },
    });
    const bInflight = maybeRenewNearExpiry(
      useMultiplayerStore.setState,
      useMultiplayerStore.getState,
      socketAtLobbyVersion(9),
      "wss://b.example/ws", // B's broker origin — distinct from A's
      "TOUR01",
      "organizer",
      "B-old",
      new AbortController().signal,
      now,
    );

    // Let the two microtasks reach their awaits, then assert BOTH rotations went
    // out — no cross-origin dedupe. (With a code:role-only key, B would await A's
    // promise and only ONE send would have happened.)
    await Promise.resolve();
    expect(renewTournamentCredentialOver).toHaveBeenCalledTimes(2);
    expect(resolvers["A-old"]).toBeDefined();
    expect(resolvers["B-old"]).toBeDefined();

    // Resolve B first: B settles from B's own response.
    resolvers["B-old"]({
      ok: true,
      value: {
        code: "TOUR01",
        role: "Organizer",
        token: "B-fresh",
        expires_at_ms: now + 7 * 24 * 60 * 60 * 1000,
      },
    });
    expect(await bInflight).toBe("B-fresh");
    expect(
      useMultiplayerStore.getState().tournamentCredentials.TOUR01
        ?.organizerToken,
    ).toBe("B-fresh");

    // A's stale completion lands afterward: it returns A's token for A's own
    // socket but does NOT clobber B's credential (CAS: stored token is B-fresh,
    // not the A-old this rotation started from).
    resolvers["A-old"]({
      ok: true,
      value: {
        code: "TOUR01",
        role: "Organizer",
        token: "A-fresh",
        expires_at_ms: now + 999,
      },
    });
    expect(await aInflight).toBe("A-fresh");
    expect(
      useMultiplayerStore.getState().tournamentCredentials.TOUR01
        ?.organizerToken,
    ).toBe("B-fresh");
  });
});
