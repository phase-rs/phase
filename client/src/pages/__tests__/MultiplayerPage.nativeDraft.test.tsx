import "fake-indexeddb/auto";
import { act, cleanup, render, waitFor } from "@testing-library/react";
import { clear as idbClear } from "idb-keyval";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { LobbyGame } from "../../adapter/types";
import { AdapterError } from "../../adapter/types";
import { Draft27IncompatibilityError } from "../../adapter/draft-compatibility";
import { refuseRealWebSockets } from "../../test/helpers/refusingWebSocket";

/*
 * Host Draft and the lobby's server-hosted join, driven through the real page
 * with the real multiplayer, draft lifecycle and pod stores and real storage
 * (fake-indexeddb). The doubles:
 * - `LobbyView` renders a marker and hands its props (the page's callbacks)
 *   to the test, which decides when to call them.
 * - `openPhaseSocket`, the seam under every subscription socket, answers each
 *   URL as `sockets.answers` says: a server's hello, a hello held until the
 *   test releases it, or a refused connection. An unlisted URL answers as a
 *   `LobbyOnly` broker. Every dial is recorded in order.
 * - `ServerDraftAdapter` is `NativeDouble`: it records its URL and its join
 *   arguments; by default `joinDraft(code)` takes seat 3 of that code and
 *   resolves with a lobby view, and `reconnectDraft` holds. A queued script
 *   replaces one call's answer. `dispose()` counts and rejects what it holds.
 * - `draftPersistence` is real except for three one-shot switches: a private
 *   record write that fails, a pointer publication that is not committed, and
 *   a record removal that rejects.
 * - `fetch` refuses and is counted: a directory the store holds as fresh is
 *   not fetched.
 */
interface NativeSeat {
  draftCode: string;
  playerToken: string;
  seatIndex: number;
}
interface Settle {
  resolve: (value?: unknown) => void;
  reject: (error: Error) => void;
}
interface NativeDoubleShape {
  readonly url: string;
  seat: NativeSeat | null;
  disposeCount: number;
  readonly joinCalls: unknown[][];
  readonly reconnectCalls: unknown[][];
}
type NativeScript = (double: NativeDoubleShape, settle: Settle, args: unknown[]) => void;

const native = vi.hoisted(() => {
  const state = {
    instances: [] as NativeDoubleShape[],
    nextJoin: [] as NativeScript[],
    lobbyView: null as unknown,
  };
  class NativeDouble implements NativeDoubleShape {
    seat: NativeSeat | null = null;
    disposeCount = 0;
    readonly joinCalls: unknown[][] = [];
    readonly reconnectCalls: unknown[][] = [];
    private readonly listeners = new Set<(event: unknown) => void>();
    private readonly pending = new Set<Settle>();

    constructor(readonly url: string) {
      state.instances.push(this);
    }

    get credential(): NativeSeat | null {
      return this.seat;
    }

    onEvent(listener: (event: unknown) => void): () => void {
      this.listeners.add(listener);
      return () => {
        this.listeners.delete(listener);
      };
    }

    private run(script: NativeScript, args: unknown[]): Promise<unknown> {
      return new Promise((resolve, reject) => {
        const settle: Settle = {
          resolve: (value) => {
            if (this.pending.delete(settle)) resolve(value);
          },
          reject: (error) => {
            if (this.pending.delete(settle)) reject(error);
          },
        };
        this.pending.add(settle);
        script(this, settle, args);
      });
    }

    joinDraft(...args: unknown[]): Promise<unknown> {
      this.joinCalls.push(args);
      return this.run(state.nextJoin.shift() ?? NativeDouble.takeSeat, args);
    }

    reconnectDraft(...args: unknown[]): Promise<unknown> {
      this.reconnectCalls.push(args);
      return this.run(() => {}, args);
    }

    dispose(): void {
      this.disposeCount += 1;
      for (const settle of [...this.pending]) settle.reject(new Error("Adapter disposed before draft started"));
      this.listeners.clear();
    }

    static takeSeat: NativeScript = (double, settle, args) => {
      double.seat = { draftCode: args[0] as string, playerToken: "tok-guest", seatIndex: 3 };
      settle.resolve(state.lobbyView);
    };
  }
  return { state, NativeDouble };
});

const harness = vi.hoisted(() => ({
  navigate: vi.fn(),
  lobby: null as Record<string, unknown> | null,
}));

type SocketAnswer =
  | { readonly kind: "hello"; readonly mode: "Full" | "LobbyOnly"; readonly protocolVersion?: number }
  | { readonly kind: "held"; readonly mode: "Full" | "LobbyOnly"; readonly release: Promise<void> }
  | { readonly kind: "refused" };

const sockets = vi.hoisted(() => ({
  answers: new Map<string, unknown>(),
  dialed: [] as string[],
  fullProtocol: 0,
  lobbyProtocol: 0,
}));

const storage = vi.hoisted(() => ({ failSave: false, uncommittedPublish: false, failClear: false }));

vi.mock("../../services/serverMetrics", () => ({
  reportConnectOutcome: vi.fn(),
  flushMetricsNow: vi.fn(),
  installServerMetricsLifecycle: vi.fn(),
  metricsUrl: vi.fn(() => "https://metrics.test/servers/metrics"),
}));
vi.mock("../../services/openPhaseSocket", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../services/openPhaseSocket")>()),
  openPhaseSocket: vi.fn(async (url: string) => {
    sockets.dialed.push(url);
    const answer = (sockets.answers.get(url) ?? { kind: "hello", mode: "LobbyOnly" }) as SocketAnswer;
    if (answer.kind === "refused") throw new Error("connection refused");
    if (answer.kind === "held") await answer.release;
    return {
      serverInfo: {
        version: "test",
        buildCommit: "test",
        mode: answer.mode,
        protocolVersion: answer.kind === "hello" ? (answer.protocolVersion ?? sockets.fullProtocol) : sockets.fullProtocol,
        lobbyProtocolVersion: sockets.lobbyProtocol,
        wireFormats: [],
      },
      ws: { readyState: 1, send: vi.fn(), close: vi.fn(), addEventListener: vi.fn(), removeEventListener: vi.fn() },
      close: vi.fn(),
    };
  }),
}));
// The draft engine's workspace policy and analysis, as contract-faithful
// fakes: the native adapter prepares the policy before it attaches.
vi.mock("../../adapter/draft-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../adapter/draft-adapter")>(),
  ...(await import("../../test/helpers/draftWorkspaceEngineFake")).draftWorkspaceEngineFakeExports,
}));
vi.mock("../../adapter/server-draft-adapter", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../adapter/server-draft-adapter")>()),
  ServerDraftAdapter: native.NativeDouble,
}));
vi.mock("../../services/draftPersistence", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../services/draftPersistence")>();
  return {
    ...actual,
    saveNativeDraftCapability: async (...args: Parameters<typeof actual.saveNativeDraftCapability>) => {
      if (storage.failSave) {
        storage.failSave = false;
        throw new Error("IndexedDB write failed");
      }
      return actual.saveNativeDraftCapability(...args);
    },
    withActiveDraftPointer: (async (...args: Parameters<typeof actual.withActiveDraftPointer>) => {
      if (storage.uncommittedPublish) {
        storage.uncommittedPublish = false;
        return { status: "skipped", reason: "lock-unavailable" };
      }
      return actual.withActiveDraftPointer(...args);
    }) as typeof actual.withActiveDraftPointer,
    clearNativeDraftCapability: async (...args: Parameters<typeof actual.clearNativeDraftCapability>) => {
      if (storage.failClear) {
        storage.failClear = false;
        throw new Error("IndexedDB delete failed");
      }
      return actual.clearNativeDraftCapability(...args);
    },
  };
});
vi.mock("../../network/connection", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../network/connection")>()),
  joinRoom: vi.fn(() => new Promise(() => {})),
}));
vi.mock("react-router", async (importOriginal) => ({
  ...(await importOriginal<typeof import("react-router")>()),
  useNavigate: () => harness.navigate,
}));
vi.mock("../../components/lobby/LobbyView", () => ({
  LobbyView: (props: Record<string, unknown>) => {
    harness.lobby = props;
    return <div data-testid="lobby" />;
  },
}));
vi.mock("../../components/lobby/HostSetup", () => ({ HostSetup: () => null }));
vi.mock("../../components/menu/MyDecks", () => ({ MyDecks: () => null }));
vi.mock("../../components/chrome/ScreenChrome", () => ({ ScreenChrome: () => null }));
vi.mock("../../components/chrome/ShellContext", () => ({ useInShell: () => false }));
vi.mock("../../components/menu/MenuParticles", () => ({ MenuParticles: () => null }));
vi.mock("../../audio/useAudioContext", () => ({ useAudioContext: () => undefined }));
vi.mock("../../stores/cardDataStore", () => ({ useCardDataStore: { getState: () => ({ warm: vi.fn() }) } }));
vi.mock("../../stores/gameStore", () => ({ useGameStore: { setState: vi.fn() }, saveActiveGame: vi.fn() }));
vi.mock("../../services/multiplayerSession", () => ({
  clearWsSession: vi.fn(),
  loadWsSession: vi.fn(() => null),
  saveWsSession: vi.fn(),
}));

import i18n from "i18next";
import { MultiplayerPage } from "../MultiplayerPage";
import {
  adHocLobbySource,
  fullHostCandidates,
  selectableHostCandidates,
  useMultiplayerStore,
  type LobbySource,
} from "../../stores/multiplayerStore";
import { useMultiplayerDraftStore } from "../../stores/multiplayerDraftStore";
import { useDraftPodStore } from "../../stores/draftPodStore";
import { useConnectivityStore } from "../../stores/connectivityStore";
import {
  getDraftStore,
  publishActiveNativeDraft,
  saveNativeDraftCapability,
} from "../../services/draftPersistence";
import { projectDirectoryBody } from "../../services/serverDirectory";
import { LOBBY_PROTOCOL_VERSION, PROTOCOL_VERSION } from "../../adapter/ws-adapter";
import { DIRECTORY_VERSION } from "../../generated/protocol-versions";

sockets.fullProtocol = PROTOCOL_VERSION;
sockets.lobbyProtocol = LOBBY_PROTOCOL_VERSION;

const ANCHOR = "wss://anchor.example/ws";
const LISTED = "wss://listed.example/ws";
const ORIGIN_URL = "wss://play.example.com/ws";
const ORIGIN = adHocLobbySource(ORIGIN_URL) as LobbySource;
const HOST_UNAVAILABLE = "No dedicated server can host a draft pod right now.";
const INCOMPATIBLE = "This draft is incompatible with your protocol version.";
const JOIN_FAILED = "Failed to join draft pod.";

/** A server draft view with every field the store reads. */
function draftView(fields: Record<string, unknown>): unknown {
  return {
    status: "Lobby", kind: "Premier", launch_capability: "None", distribution: "PickAndPass",
    commanders_required: 0, current_pack_number: 0, pick_number: 0, pass_direction: "Left",
    current_pack: null, required_pick_count: 1, pick_selection_mode: "Direct", pool: [], draft_effects: [],
    pool_groups: { creatures: [], non_creatures: [], lands: [] }, seats: [], cards_per_pack: 14,
    pick_steps_per_pack: 14, pack_count: 3, min_deck_size: 40, addable_cards: [], timer_remaining_ms: null,
    standings: [], current_round: 0, next_pairing_round: 1, tournament_format: "Swiss",
    pod_policy: "Competitive", pairings: [], match_config: { match_type: "Bo1" }, ...fields,
  };
}
native.state.lobbyView = draftView({ status: "Lobby" });

const serverRow: LobbyGame = {
  game_code: "NAT001",
  host_name: "Alice",
  created_at: 1_700_000_000,
  has_password: true,
  is_p2p: false,
  draft_metadata: { setCode: "TST", draftKind: "Premier" },
};

const p2pRow: LobbyGame = {
  game_code: "P2P001",
  host_name: "Bob",
  created_at: 1_700_000_000,
  has_password: false,
  is_p2p: true,
  draft_metadata: { setCode: "TST", draftKind: "Premier" },
};

const fetchDouble = vi.fn(async (_input: unknown): Promise<Response> => {
  throw new Error("no network in this suite");
});

const realActions = {
  lookupJoinTarget: useMultiplayerStore.getState().lookupJoinTarget,
  resolveGuest: useMultiplayerStore.getState().resolveGuest,
};

function renderPage() {
  return render(
    <MemoryRouter initialEntries={["/multiplayer"]}>
      <MultiplayerPage />
    </MemoryRouter>,
  );
}

function toasts(): string[] {
  return [...useMultiplayerStore.getState().toasts.values()].map((toast) => toast.message);
}

function settle(ms = 30): Promise<void> {
  return act(async () => {
    await new Promise((done) => setTimeout(done, ms));
  });
}

function heldHello(mode: "Full" | "LobbyOnly"): { answer: SocketAnswer; release: () => void } {
  let release!: () => void;
  const gate = new Promise<void>((done) => {
    release = done;
  });
  return { answer: { kind: "held", mode, release: gate }, release };
}

/** Presses Host Draft inside a short act scope and returns the press's settlement. */
function pressHostDraft(): Promise<void> {
  let pending!: Promise<void>;
  act(() => {
    pending = (harness.lobby!.onHostDraft as () => Promise<void>)();
  });
  return pending;
}

/** Presses Host Draft and waits for the press to settle. */
async function hostDraft(): Promise<void> {
  await act(async () => {
    await (harness.lobby!.onHostDraft as () => Promise<void>)();
  });
}

type JoinGame = (
  code: string,
  origin: LobbySource | null,
  password?: string,
  format?: undefined,
  context?: LobbyGame,
) => void;

function pressJoin(row: LobbyGame, password?: string, origin: LobbySource | null = ORIGIN) {
  return act(async () => {
    (harness.lobby!.onJoinGame as JoinGame)(row.game_code, origin, password, undefined, row);
  });
}

async function joinRow(row: LobbyGame, password?: string, origin: LobbySource | null = ORIGIN): Promise<void> {
  await pressJoin(row, password, origin);
  await settle();
}

/** Opens subscription sockets before the press, as the lobby does when it mounts. */
async function openSockets(...urls: string[]): Promise<void> {
  await act(async () => {
    await Promise.all(urls.map((url) => useMultiplayerStore.getState().ensureSubscriptionSocket(url)));
  });
}

function directoryRow(url: string, mode: "Full" | "LobbyOnly", score: unknown = null) {
  return {
    url, mode, score, name: "example", server_version: "0.71.0", protocol_version: PROTOCOL_VERSION,
    lobby_protocol_version: LOBBY_PROTOCOL_VERSION, current_players: 0,
    first_seen_ms: 1_700_000_000_000, last_seen_ms: 1_700_000_060_000,
  };
}

function directory(...rows: ReturnType<typeof directoryRow>[]) {
  return projectDirectoryBody({ directory_version: DIRECTORY_VERSION, servers: rows })!;
}

function selectableUrls(): string[] {
  const state = useMultiplayerStore.getState();
  return selectableHostCandidates(fullHostCandidates(state), state.sourceStatus).map((candidate) => candidate.source.url);
}

describe("MultiplayerPage server-hosted draft entry", () => {
  let realSocketUrls: string[] = [];

  beforeEach(async () => {
    vi.clearAllMocks();
    realSocketUrls = refuseRealWebSockets();
    vi.stubGlobal("fetch", fetchDouble);
    native.state.instances.length = 0;
    native.state.nextJoin.length = 0;
    sockets.answers.clear();
    sockets.dialed.length = 0;
    storage.failSave = false;
    storage.uncommittedPublish = false;
    storage.failClear = false;
    harness.lobby = null;
    localStorage.clear();
    await idbClear(getDraftStore());
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
    useMultiplayerStore.getState().closeSubscriptionSocket();
    useMultiplayerStore.setState({
      hostingServer: ANCHOR,
      connectionMode: "server",
      userLobbySources: [{ url: ANCHOR, name: "anchor.example", origin: "user" }],
      directorySources: [],
      directoryFetchedAtMs: Date.now(),
      disabledDirectorySources: [],
      sourceStatus: new Map(),
      displayName: "Tester",
      toasts: new Map(),
      ...realActions,
    });
    useDraftPodStore.getState().reset();
    useDraftPodStore.setState({ nativeSetup: null });
    await useMultiplayerDraftStore.getState().leave(true);
    useMultiplayerDraftStore.getState().reset();
  });

  afterEach(async () => {
    const opened = [...realSocketUrls];
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
    await useMultiplayerDraftStore.getState().leave(true);
    useMultiplayerStore.getState().closeSubscriptionSocket();
    cleanup();
    vi.unstubAllGlobals();
    expect(opened).toEqual([]);
  });

  describe("Host Draft under a dedicated choice", () => {
    it("opens the setup route on an anchor that runs games, through the admission", async () => {
      sockets.answers.set(ANCHOR, { kind: "hello", mode: "Full" });
      renderPage();

      await hostDraft();

      const setup = useDraftPodStore.getState().nativeSetup;
      expect(setup?.endpoint).toBe(ANCHOR);
      expect(harness.navigate).toHaveBeenCalledWith("/draft-pod?entry=native", {
        state: { nativeDraftSetup: setup!.token },
      });
      expect(harness.navigate).not.toHaveBeenCalledWith("/draft?mode=multiplayer");
      expect(toasts()).toEqual([]);
    });

    it("keeps the anchor over a better-scored server, as Host Game does", async () => {
      sockets.answers.set(ANCHOR, { kind: "hello", mode: "Full" });
      sockets.answers.set(LISTED, { kind: "hello", mode: "Full" });
      useMultiplayerStore.setState({
        directorySources: directory(directoryRow(LISTED, "Full", {
          value: 99, samples: 40, success_rate: 1, completion_rate: 1, median_rtt_ms: 50,
        })),
      });
      renderPage();
      await openSockets(ANCHOR, LISTED);
      // Reach guard: both are selectable, and the listing ranks first.
      expect(selectableUrls()).toEqual([LISTED, ANCHOR]);

      await hostDraft();

      expect(useDraftPodStore.getState().nativeSetup?.endpoint).toBe(ANCHOR);
    });

    it("takes a ready anchor without waiting for another server's handshake", async () => {
      sockets.answers.set(ANCHOR, { kind: "hello", mode: "Full" });
      const listed = heldHello("Full");
      sockets.answers.set(LISTED, listed.answer);
      useMultiplayerStore.setState({ directorySources: directory(directoryRow(LISTED, "Full")) });
      // The listed server's handshake is still in flight at the press.
      const listedDial = useMultiplayerStore.getState().ensureSubscriptionSocket(LISTED);
      renderPage();
      await openSockets(ANCHOR);
      expect(sockets.dialed).toContain(LISTED);

      let settled = false;
      const press = pressHostDraft().then(() => {
        settled = true;
      });
      await settle();

      expect(settled).toBe(true);
      expect(useMultiplayerStore.getState().sourceStatus.get(LISTED)?.state).not.toBe("open");
      expect(useDraftPodStore.getState().nativeSetup?.endpoint).toBe(ANCHOR);
      expect(harness.navigate).toHaveBeenCalledWith("/draft-pod?entry=native", expect.anything());
      listed.release();
      await act(async () => {
        await press;
        await listedDial;
      });
    });

    it("hosts on the best listed server when the anchor only brokers", async () => {
      sockets.answers.set(ANCHOR, { kind: "hello", mode: "LobbyOnly" });
      sockets.answers.set(LISTED, { kind: "hello", mode: "Full" });
      useMultiplayerStore.setState({ directorySources: directory(directoryRow(LISTED, "Full")) });
      renderPage();

      await hostDraft();

      expect(useDraftPodStore.getState().nativeSetup?.endpoint).toBe(LISTED);
      expect(harness.navigate).toHaveBeenCalledWith("/draft-pod?entry=native", expect.anything());
      // Reach guard: the directory the store held was fresh, so none was fetched.
      expect(fetchDouble).not.toHaveBeenCalled();
    });

    it("hosts on a listed server when the anchor cannot be reached, without dialing the anchor again", async () => {
      sockets.answers.set(ANCHOR, { kind: "refused" });
      sockets.answers.set(LISTED, { kind: "hello", mode: "Full" });
      useMultiplayerStore.setState({ directorySources: directory(directoryRow(LISTED, "Full")) });
      renderPage();

      await hostDraft();

      expect(useDraftPodStore.getState().nativeSetup?.endpoint).toBe(LISTED);
      const firstListedDial = sockets.dialed.indexOf(LISTED);
      expect(firstListedDial).toBeGreaterThan(sockets.dialed.indexOf(ANCHOR));
      expect(sockets.dialed.slice(firstListedDial)).not.toContain(ANCHOR);
    });

    it("waits for a directory still loading when the anchor cannot host, then hosts on its listing", async () => {
      sockets.answers.set(ANCHOR, { kind: "hello", mode: "LobbyOnly" });
      sockets.answers.set(LISTED, { kind: "hello", mode: "Full" });
      let answerFetch!: (response: Response) => void;
      fetchDouble.mockImplementationOnce(() => new Promise<Response>((done) => {
        answerFetch = done;
      }));
      useMultiplayerStore.setState({ directoryFetchedAtMs: null });
      renderPage();

      const press = pressHostDraft();
      await settle();
      expect(fetchDouble).toHaveBeenCalled();
      expect(harness.navigate).not.toHaveBeenCalled();

      answerFetch(new Response(
        JSON.stringify({ directory_version: DIRECTORY_VERSION, servers: [directoryRow(LISTED, "Full")] }),
        { status: 200, headers: { "content-type": "application/json" } },
      ));
      await act(async () => {
        await press;
      });

      expect(useDraftPodStore.getState().nativeSetup?.endpoint).toBe(LISTED);
      expect(harness.navigate).toHaveBeenCalledWith("/draft-pod?entry=native", expect.anything());
    });

    it("waits for an anchor still connecting, then hosts on it", async () => {
      const anchor = heldHello("Full");
      sockets.answers.set(ANCHOR, anchor.answer);
      renderPage();

      let settled = false;
      const press = pressHostDraft().then(() => {
        settled = true;
      });
      await settle();
      expect(settled).toBe(false);
      expect(harness.navigate).not.toHaveBeenCalled();

      anchor.release();
      await act(async () => {
        await press;
      });

      expect(useDraftPodStore.getState().nativeSetup?.endpoint).toBe(ANCHOR);
      expect(harness.navigate).toHaveBeenCalledWith("/draft-pod?entry=native", expect.anything());
    });

    it.each([
      ["only a broker is available", { kind: "hello", mode: "LobbyOnly" }],
      ["the anchor runs games at another protocol number", { kind: "hello", mode: "Full", protocolVersion: PROTOCOL_VERSION - 1 }],
      ["the anchor cannot be reached", { kind: "refused" }],
    ] as const)("says no server can host, and stays, when %s", async (_label, answer) => {
      sockets.answers.set(ANCHOR, answer);
      renderPage();

      await hostDraft();

      // Reach guard: the anchor was dialed before the refusal.
      expect(sockets.dialed).toContain(ANCHOR);
      expect(toasts()).toContain(HOST_UNAVAILABLE);
      expect(harness.navigate).not.toHaveBeenCalled();
      expect(useDraftPodStore.getState().nativeSetup).toBeNull();
    });

    it("says no server can host when the chosen server's address cannot name the setup route", async () => {
      const queried = "wss://anchor.example/ws?region=eu";
      useMultiplayerStore.setState({
        hostingServer: queried,
        userLobbySources: [{ url: queried, name: "anchor.example", origin: "user" }],
      });
      sockets.answers.set(queried, { kind: "hello", mode: "Full" });
      renderPage();

      await hostDraft();

      // Reach guard: that server was dialed and is the selector's choice.
      expect(sockets.dialed).toContain(queried);
      expect(selectableUrls()).toEqual([queried]);
      expect(toasts()).toContain(HOST_UNAVAILABLE);
      expect(harness.navigate).not.toHaveBeenCalled();
      expect(useDraftPodStore.getState().nativeSetup).toBeNull();
    });

    it.each([
      ["the anchor's handshake", ANCHOR],
      ["another server's handshake", LISTED],
    ])("acts on nothing once the player left while it waited for %s", async (_label, held) => {
      const hello = heldHello("Full");
      if (held === LISTED) {
        sockets.answers.set(ANCHOR, { kind: "hello", mode: "LobbyOnly" });
        useMultiplayerStore.setState({ directorySources: directory(directoryRow(LISTED, "Full")) });
      }
      sockets.answers.set(held, hello.answer);
      const page = renderPage();

      const press = pressHostDraft();
      await settle();
      expect(sockets.dialed).toContain(held);
      page.unmount();
      hello.release();
      await act(async () => {
        await press;
      });

      expect(harness.navigate).not.toHaveBeenCalled();
      expect(useDraftPodStore.getState().nativeSetup).toBeNull();
      expect(toasts()).toEqual([]);
    });

    it("acts once, as the latest press, when the player presses again while it waits", async () => {
      const anchor = heldHello("Full");
      sockets.answers.set(ANCHOR, anchor.answer);
      renderPage();

      const first = pressHostDraft();
      await settle();
      const second = pressHostDraft();
      await settle();
      // The second press joins the first one's dial.
      expect(sockets.dialed.filter((url) => url === ANCHOR)).toHaveLength(1);

      anchor.release();
      await act(async () => {
        await Promise.all([first, second]);
      });

      expect(harness.navigate).toHaveBeenCalledTimes(1);
      const setup = useDraftPodStore.getState().nativeSetup;
      expect(harness.navigate).toHaveBeenCalledWith("/draft-pod?entry=native", {
        state: { nativeDraftSetup: setup!.token },
      });
    });
  });

  describe("Host Draft without a dedicated choice", () => {
    it.each([["p2p" as const], [null]])("keeps the player-hosted setup route for a %s choice", async (mode) => {
      useMultiplayerStore.setState({ connectionMode: mode });
      sockets.answers.set(ANCHOR, { kind: "hello", mode: "Full" });
      renderPage();

      await hostDraft();

      expect(harness.navigate).toHaveBeenCalledWith("/draft?mode=multiplayer");
      expect(useDraftPodStore.getState().nativeSetup).toBeNull();
    });
  });

  describe("joining a server-hosted draft from the lobby", () => {
    it("joins on the server that lists the row, with its password, and opens the native route", async () => {
      // The row arrived over its origin's lobby socket, so that socket's
      // handshake is in the store, as in play.
      useMultiplayerStore.setState({
        sourceStatus: new Map([[ORIGIN_URL, {
          state: "open",
          playerCount: 0,
          serverInfo: {
            version: "test", buildCommit: "test", mode: "Full",
            protocolVersion: PROTOCOL_VERSION, lobbyProtocolVersion: LOBBY_PROTOCOL_VERSION,
          },
        }]]),
      });
      renderPage();

      await joinRow(serverRow, "pw");

      expect(native.state.instances.map((double) => double.url)).toEqual([ORIGIN_URL]);
      expect(native.state.instances[0]!.joinCalls).toEqual([["NAT001", "Tester", "pw", expect.any(Function)]]);
      expect(useMultiplayerDraftStore.getState().transport).toBe("native");
      expect(harness.navigate).toHaveBeenCalledWith("/draft-pod?entry=native");
      expect(toasts()).toEqual([]);

      // The route that navigation opens runs its seat recovery, which keeps
      // this live seat rather than rebuilding it.
      await act(async () => {
        await useDraftPodStore.getState().resumeNativeDraftPod({ routeToken: 1, signal: new AbortController().signal });
      });
      expect(native.state.instances).toHaveLength(1);
      expect(native.state.instances[0]!.disposeCount).toBe(0);
      expect(useDraftPodStore.getState().nativeEntryFailure).toBeNull();
      expect(useMultiplayerDraftStore.getState().phase).toBe("lobby");
    });

    it("joins a typed code of a server-hosted draft the same way", async () => {
      const lookupJoinTarget = vi.fn(async () => ({
        ok: true as const,
        info: { is_p2p: false, format_config: null, draft_metadata: { setCode: "TST", draftKind: "Premier" } },
      }));
      useMultiplayerStore.setState({ lookupJoinTarget } as never);
      renderPage();

      await act(async () => {
        (harness.lobby!.onJoinGame as JoinGame)("NAT001", ORIGIN);
      });
      await settle();

      expect(lookupJoinTarget).toHaveBeenCalled();
      expect(native.state.instances[0]!.joinCalls).toEqual([["NAT001", "Tester", undefined, expect.any(Function)]]);
      expect(harness.navigate).toHaveBeenCalledWith("/draft-pod?entry=native");
    });

    it.each([[""], ["   "]])("sends a name the server accepts when the stored name is %j", async (name) => {
      useMultiplayerStore.setState({ displayName: name });
      renderPage();

      await joinRow(serverRow);

      expect(native.state.instances[0]!.joinCalls[0]![1]).toBe("Player");
    });

    it("shows a protected pod's refusal as the adapter converted it", async () => {
      native.state.nextJoin.push((_double, done) => done.reject(
        new AdapterError("PASSWORD_REQUIRED", i18n.t("lobbyView.passwordRequired", { ns: "multiplayer" }), true),
      ));
      renderPage();

      await joinRow(serverRow);

      expect(native.state.instances[0]!.joinCalls).toHaveLength(1);
      expect(toasts()).toContain("Password Required");
      expect(harness.navigate).not.toHaveBeenCalled();
    });

    it("shows a compatibility refusal in the player's language", async () => {
      native.state.nextJoin.push((_double, done) => done.reject(
        new Draft27IncompatibilityError({ kind: "incompatible", code: "fifo_flow", message: "raw english" }),
      ));
      renderPage();

      await joinRow(serverRow);

      expect(native.state.instances[0]!.joinCalls).toHaveLength(1);
      expect(toasts()).toContain(INCOMPATIBLE);
      expect(toasts()).not.toContain("raw english");
    });

    it("shows a seat record that could not be saved in the player's language", async () => {
      storage.failSave = true;
      renderPage();

      await joinRow(serverRow);

      // Reach guard: the join answered and the failing write ran.
      expect(native.state.instances[0]!.joinCalls).toHaveLength(1);
      expect(storage.failSave).toBe(false);
      expect(toasts()).toContain("Could not save draft recovery details");
      expect(toasts()).not.toContain("podError.recoverySave");
    });

    it("shows a join that left no seat in the player's language", async () => {
      native.state.nextJoin.push((_double, done) => done.resolve(native.state.lobbyView));
      renderPage();

      await joinRow(serverRow);

      expect(native.state.instances[0]!.joinCalls).toHaveLength(1);
      expect(toasts()).toContain("Connection Error");
      expect(toasts()).not.toContain("podError.connection");
    });

    it("shows the server's own refusal as written", async () => {
      native.state.nextJoin.push((_double, done) => done.reject(
        new AdapterError("ACTION_REJECTED", "Draft not found: NAT001", true),
      ));
      renderPage();

      await joinRow(serverRow);

      expect(native.state.instances[0]!.joinCalls).toHaveLength(1);
      expect(toasts()).toContain("Draft not found: NAT001");
      expect(toasts()).not.toContain(JOIN_FAILED);
    });

    it("reads a join refused while offline as a failed join", async () => {
      native.state.nextJoin.push((_double, done) => {
        useConnectivityStore.setState({ forcedOffline: true });
        done.reject(new Error("socket closed"));
      });
      renderPage();

      await joinRow(serverRow);

      expect(native.state.instances[0]!.joinCalls).toHaveLength(1);
      expect(toasts()).toContain(JOIN_FAILED);
      expect(harness.navigate).not.toHaveBeenCalled();
    });

    it("reads a join whose cleanup failed as a failed join", async () => {
      storage.uncommittedPublish = true;
      storage.failClear = true;
      renderPage();

      await joinRow(serverRow);

      // Reach guard: the publication was not committed and the removal rejected.
      expect(storage.uncommittedPublish).toBe(false);
      expect(storage.failClear).toBe(false);
      expect(toasts()).toContain(JOIN_FAILED);
      expect(harness.navigate).not.toHaveBeenCalled();
    });

    it("reads an address the native route cannot name as a failed join", async () => {
      renderPage();

      await joinRow(serverRow, undefined, adHocLobbySource("wss://play.example.com/ws?x=1") as LobbySource);

      expect(native.state.instances).toEqual([]);
      expect(toasts()).toContain(JOIN_FAILED);
    });

    it("refuses a row on a server this client cannot play on, before any socket", async () => {
      useMultiplayerStore.setState({
        sourceStatus: new Map([[ORIGIN_URL, {
          state: "open",
          playerCount: 0,
          serverInfo: {
            version: "test", buildCommit: "test", mode: "Full",
            protocolVersion: PROTOCOL_VERSION - 1, lobbyProtocolVersion: LOBBY_PROTOCOL_VERSION,
          },
        }]]),
      });
      renderPage();

      // A server that predates `is_p2p` omits the field; its row is server-run.
      await joinRow({ ...serverRow, is_p2p: undefined });

      expect(native.state.instances).toEqual([]);
      expect(toasts()).toContain(INCOMPATIBLE);
    });

    it("leaves a player-hosted row to the broker whatever its origin's handshake says", async () => {
      const resolveGuest = vi.fn(async () => ({ ok: false as const, reason: "not_found" as const, message: "Room not found" }));
      useMultiplayerStore.setState({
        resolveGuest,
        sourceStatus: new Map([[ORIGIN_URL, {
          state: "open",
          playerCount: 0,
          serverInfo: {
            version: "test", buildCommit: "test", mode: "Full",
            protocolVersion: PROTOCOL_VERSION - 1, lobbyProtocolVersion: LOBBY_PROTOCOL_VERSION,
          },
        }]]),
      } as never);
      renderPage();

      await joinRow(p2pRow);

      expect(resolveGuest).toHaveBeenCalledWith("P2P001", ORIGIN, undefined);
      expect(native.state.instances).toEqual([]);
      expect(toasts()).not.toContain(INCOMPATIBLE);
    });

    it("refuses while a pod is live, before any socket", async () => {
      useMultiplayerDraftStore.setState({ role: "host", phase: "lobby" });
      renderPage();

      await joinRow(serverRow);

      expect(native.state.instances).toEqual([]);
      expect(toasts()).toContain("You're already in a draft pod. Leave it before joining another.");
    });

    it("refuses a server-hosted row with no server to join through", async () => {
      renderPage();

      await joinRow(serverRow, undefined, null);

      expect(native.state.instances).toEqual([]);
      expect(toasts()).toContain("Pick a server before joining a game.");
    });

    it("withdraws a join the player left while it was connecting", async () => {
      native.state.nextJoin.push(() => {});
      const page = renderPage();
      await joinRow(serverRow);
      // Reach guard: the join is in flight.
      expect(native.state.instances[0]!.joinCalls).toHaveLength(1);

      page.unmount();
      await settle();

      expect(native.state.instances[0]!.disposeCount).toBeGreaterThan(0);
      expect(harness.navigate).not.toHaveBeenCalled();
      expect(toasts()).toEqual([]);
    });

    it("ends a pending seat recovery before it joins", async () => {
      const pointer = await saveNativeDraftCapability({
        capabilityId: "cap-earlier",
        endpoint: "ws://earlier.example:9374/ws",
        draftCode: "OLD001",
        playerToken: "tok-earlier",
        seatIndex: 1,
        participant: "guest",
      });
      await publishActiveNativeDraft(pointer);
      renderPage();
      let resuming!: ReturnType<ReturnType<typeof useMultiplayerDraftStore.getState>["resumeNativeDraft"]>;
      act(() => {
        resuming = useMultiplayerDraftStore.getState().resumeNativeDraft();
      });
      await waitFor(() => expect(native.state.instances[0]?.reconnectCalls).toHaveLength(1));
      expect(native.state.instances.map((double) => double.url)).toEqual(["ws://earlier.example:9374/ws"]);
      const recovery = native.state.instances[0]!;
      let disposedAtJoin = 0;
      native.state.nextJoin.push((...args) => {
        disposedAtJoin = recovery.disposeCount;
        native.NativeDouble.takeSeat(...args);
      });

      await pressJoin(serverRow);
      await waitFor(() => expect(harness.navigate).toHaveBeenCalledWith("/draft-pod?entry=native"));
      expect(disposedAtJoin).toBeGreaterThan(0);
      await expect(resuming).resolves.toEqual({ status: "superseded" });
      expect(native.state.instances[1]!.joinCalls).toEqual([["NAT001", "Tester", undefined, expect.any(Function)]]);
    });
  });
});
