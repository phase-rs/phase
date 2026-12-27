import "fake-indexeddb/auto";
import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MotionGlobalConfig } from "framer-motion";
import { MemoryRouter, Route, Routes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { SeatPublicView, SpectatorDraftView } from "../../adapter/draft-adapter";
import { LOBBY_PROTOCOL_VERSION, PROTOCOL_VERSION } from "../../adapter/ws-adapter";
import type { GameState, JoinTargetInfo, PersistedGameState } from "../../adapter/types";
import ownGameState from "../../../e2e/ponderKeepOrder.state.json";
import { clearGame, loadActiveGame, loadGameStrict, saveActiveGame, saveResumableGameStrict } from "../../services/gamePersistence";
import { useGameSleeveImage } from "../../services/gameSleeves";
import { projectDirectoryRow, type DirectoryRow } from "../../services/serverDirectory";
import { __resetServerMetricsForTests } from "../../services/serverMetrics";
import { SETUP_CONFIRMATION_TIMEOUT_MS } from "../../services/setupConfirmation";
import { useCardDataStore } from "../../stores/cardDataStore";
import { useDraftSpectatorStore } from "../../stores/draftSpectatorStore";
import { useGameStore } from "../../stores/gameStore";
import { findLobbyGameByCode, useMultiplayerStore, userLobbySource } from "../../stores/multiplayerStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useUiStore } from "../../stores/uiStore";
import { gameObjectFactory } from "../../test/factories/gameObjectFactory";
import { formatConfigFactory, gameStateFactory } from "../../test/factories/gameStateFactory";
import { DraftSpectatorPage } from "../DraftSpectatorPage";
import { GamePage } from "../GamePage";
import { MultiplayerPage } from "../MultiplayerPage";

/**
 * Watching a game from the lobby: the Watch button's typed code has to reach
 * the server in `SpectatorJoin`, the game socket has to open on the server
 * that listed the row, and the server's `GameStarted` has to become the real
 * board. Pages, stores, provider, adapter and board are production code.
 * The suite uses a scripted WebSocket and an in-memory IndexedDB.
 */

const CODE = "GAME01";
const LISTING_URL = "wss://listed.example/ws";
const HOSTING_URL = "wss://hosting.example/ws";
const DIRECTORY_URL = "wss://directory.example/ws";
const LISTING_SOURCE = userLobbySource(LISTING_URL)!;
const FREEFORM = formatConfigFactory.build({
  format: "Freeform",
  deck_size: { type: "Minimum", data: 0 },
  default_deck_copy_limit: { type: "Unlimited" },
});

const SERVER_HELLO = {
  type: "ServerHello",
  data: {
    server_version: "0.0.0-test",
    build_commit: "testhash",
    protocol_version: PROTOCOL_VERSION,
    lobby_protocol_version: LOBBY_PROTOCOL_VERSION,
    mode: "Full",
    wire_formats: ["GzipEnvelopeV1"],
    heartbeat: { ping_interval_ms: 5_000, silence_budget_ms: 45_000 },
    command_correlation: "CommandIdV1",
    state_codecs: ["StateCodecV1"],
  },
};

const NO_DRAFT = { type: "Error", data: { message: "Draft not found" } };
const NO_LISTING = {
  type: "Error",
  data: { code: "game_not_found", message: `Game not found in lobby: ${CODE}` },
};

function waitingGame(hasPassword = false) {
  return {
    game_code: CODE,
    host_name: "Ada",
    room_name: "Forest Table",
    created_at: Math.floor(Date.now() / 1000) - 90,
    has_password: hasPassword,
    format: "Freeform",
    current_players: 1,
    max_players: 2,
    is_p2p: false,
    is_sandbox: false,
    is_ranked: false,
    host_version: "0.0.0-test",
    host_build_commit: "testhash",
  };
}

// draft-core's public legacy SpectatorDraftView, with private pools and packs withheld.
const DRAFT_VIEW = {
  type: "DraftSpectatorView",
  data: {
    view: {
      status: "Drafting",
      kind: "Premier",
      source: { type: "Set", data: { layout: { UniformByRound: { codes: ["MKM", "MKM", "MKM"] } } } },
      current_pack_number: 0,
      pick_number: 0,
      pass_direction: "Left",
      seats: Array.from({ length: 8 }, (_, index): SeatPublicView => ({
        seat_index: index,
        display_name: index === 0 ? "Ada" : `Drafter ${index + 1}`,
        is_bot: false,
        connected: true,
        has_submitted_deck: false,
        pick_status: "Pending",
        active_pack_count: 1,
        drafted_card_count: 0,
        face_up_draft_cards: [],
      })),
      cards_per_pack: 14,
      pack_sizes: [14, 14, 14],
      pack_set_codes: ["MKM", "MKM", "MKM"],
      pack_pick_steps: [14, 14, 14],
      pick_steps_per_pack: 14,
      pack_count: 3,
      min_deck_size: 40,
      addable_cards: ["Plains", "Island", "Swamp", "Mountain", "Forest"],
      standings: [],
      current_round: 0,
      tournament_format: "Swiss",
      pod_policy: "Casual",
      pairings: [],
      match_config: { match_type: "Bo1" },
    } satisfies SpectatorDraftView,
  },
};

type Frame = { type: string; data?: Record<string, unknown> };

/**
 * The socket boundary: a WebSocket stand-in that greets with `ServerHello`,
 * records what the client writes and delivers server frames to both raw
 * listeners and the IDL `onmessage` handler exactly once.
 */
class FakeSocket extends EventTarget {
  static OPEN = 1;
  static CLOSING = 2;
  static CLOSED = 3;
  static instances: FakeSocket[] = [];
  static refuseNextDialTo: string | null = null;

  readyState = FakeSocket.OPEN;
  onopen: ((event?: Event) => void) | null = null;
  onmessage: ((event: { data: string }) => void) | null = null;
  onerror: ((event?: Event) => void) | null = null;
  onclose: ((event?: CloseEvent) => void) | null = null;

  private readonly frames: Frame[] = [];
  private closed = false;

  constructor(public readonly url: string) {
    super();
    FakeSocket.instances.push(this);
    if (FakeSocket.refuseNextDialTo === url) {
      FakeSocket.refuseNextDialTo = null;
      // Browsers surface a refused upgrade as a socket error before ServerHello.
      queueMicrotask(() => this.onerror?.(new Event("error")));
      return;
    }
    // The server greets first; the handshake installs its handler synchronously after construction.
    queueMicrotask(() => this.receive(SERVER_HELLO));
  }

  send = vi.fn((raw: string) => {
    const frame = JSON.parse(raw) as Frame;
    this.frames.push(frame);
    if (frame.type === "ClientHello" && Array.isArray(frame.data?.state_codecs)
      && frame.data.state_codecs.includes("StateCodecV1")) {
      queueMicrotask(() => this.receive({
        ...SERVER_HELLO,
        data: { ...SERVER_HELLO.data, selected_state_codec: "StateCodecV1" },
      }));
    }
    // A spectator has no seat binding for this request.
    if (frame.type === "ExportAuthoritativeState") {
      queueMicrotask(() => this.receive({
        type: "AuthoritativeStateExportFailed",
        data: { message: "Not in a game" },
      }));
    }
    if (frame.type === "Ping") {
      queueMicrotask(() => this.receive({ type: "Pong", data: { timestamp: frame.data?.timestamp } }));
    }
  });

  close = vi.fn(() => this.disconnect());

  receive(frame: unknown) {
    const data = JSON.stringify(frame);
    const handler = this.onmessage;
    this.onmessage = null;
    this.dispatchEvent(new MessageEvent("message", { data }));
    this.onmessage = handler;
    handler?.({ data });
  }

  sentFrames(): Frame[] {
    return this.frames;
  }

  sentTypes(): string[] {
    return this.frames.map((frame) => frame.type);
  }

  disconnect() {
    if (this.closed) return;
    this.closed = true;
    this.readyState = FakeSocket.CLOSED;
    const event = new CloseEvent("close");
    this.onclose?.(event);
    this.dispatchEvent(event);
  }
}

async function socketWhere(match: (socket: FakeSocket) => boolean): Promise<FakeSocket> {
  let found: FakeSocket | undefined;
  await waitFor(() => {
    found = FakeSocket.instances.find(match);
    expect(found).toBeDefined();
  });
  return found!;
}

function renderLobby() {
  return render(
    <MemoryRouter initialEntries={["/multiplayer"]}>
      <Routes>
        <Route path="/multiplayer" element={<MultiplayerPage />} />
        <Route path="/draft-spectator" element={<DraftSpectatorPage />} />
        <Route path="/game/:id" element={<GamePage />} />
        <Route path="/" element={<h1>Main menu</h1>} />
      </Routes>
    </MemoryRouter>,
  );
}

async function reply(socket: FakeSocket, frame: unknown) {
  await act(async () => { socket.receive(frame); });
}

function joinTargetInfo() {
  return {
    type: "JoinTargetInfo",
    data: {
      game_code: CODE,
      is_p2p: false,
      format_config: FREEFORM,
      match_config: { match_type: "Bo1" },
      player_count: 2,
      filled_seats: 1,
    } satisfies JoinTargetInfo,
  };
}

function startSpectatorGame(socket: FakeSocket, state: GameState) {
  return reply(socket, {
    type: "GameStarted",
    data: {
      state_revision: 64,
      state,
      your_player: 255,
      opponent_name: null,
      player_names: ["Ada", "Grace"],
      legal_actions: [],
      auto_pass_recommended: false,
      derived: {
        pass_destination: null,
        unique_authorized_submitter: state.priority_player,
        priority_window_identity: 36,
      },
      viewer_interaction: {
        waitingForKind: { code: "choose", terminal: false, simultaneous: null },
        authorizedSubmitters: [state.priority_player],
        canSubmit: false,
        autoPassRecommended: false,
        opportunities: [],
        attachmentFans: {},
        attachmentViews: {},
        availability: { type: "waiting" },
      },
      full_key: { game_code: CODE, generation: 1 },
      events: [],
    },
  });
}

async function publishWaitingRoom(hasPassword = false) {
  const socket = await socketWhere(
    (entry) => entry.url === LISTING_URL && entry.sentTypes().includes("SubscribeLobby"),
  );
  await act(async () => {
    socket.receive({ type: "LobbyUpdate", data: { games: [waitingGame(hasPassword)] } });
    socket.receive({ type: "TournamentListUpdate", data: { tournaments: [] } });
    socket.receive({ type: "PlayerCount", data: { count: 1 } });
  });
  expect(await screen.findByText(CODE)).toBeInTheDocument();
  return socket;
}

async function watchByCode(user: ReturnType<typeof userEvent.setup>, code: string) {
  const field = screen.getByRole("textbox");
  await user.clear(field);
  await user.type(field, code);
  await user.click(screen.getByRole("button", { name: "Watch" }));
}

function lookupSocket(url: string, code = CODE, previousLookup?: FakeSocket) {
  return socketWhere((socket) =>
    socket.url === url
    && socket !== previousLookup
    && socket.sentFrames().some((frame) => frame.type === "LookupJoinTarget" && frame.data?.game_code === code),
  );
}

async function addDirectoryServer() {
  const source = projectDirectoryRow({
    url: DIRECTORY_URL,
    name: "Directory server",
    mode: "Full",
    server_version: SERVER_HELLO.data.server_version,
    protocol_version: PROTOCOL_VERSION,
    lobby_protocol_version: LOBBY_PROTOCOL_VERSION,
    current_players: 0,
    first_seen_ms: Date.now(),
    last_seen_ms: Date.now(),
    score: null,
  } satisfies DirectoryRow);
  if (!source) throw new Error("Expected a valid directory source");
  act(() => useMultiplayerStore.setState({ directorySources: [source] }));
  await socketWhere((socket) => socket.url === DIRECTORY_URL && socket.sentTypes().includes("SubscribeLobby"));
}

async function requestDraftLookup(url: string, probeUrl = url) {
  const lookup = await lookupSocket(url);
  return resolveDraftLookup(lookup, probeUrl);
}

async function resolveDraftLookup(lookup: FakeSocket, probeUrl: string, previousProbe?: FakeSocket) {
  await reply(lookup, NO_LISTING);
  const probe = await socketWhere((socket) => socket !== previousProbe && socket.sentTypes().includes("SpectateDraft"));
  expect(probe.url).toBe(probeUrl);
  expect(probe.sentFrames().filter((frame) => frame.type === "SpectateDraft")).toEqual([
    { type: "SpectateDraft", data: { draft_code: CODE } },
  ]);
  return probe;
}

function lifeTotal(playerId: number): HTMLElement | null {
  return document.querySelector<HTMLElement>(`[data-life-total="${playerId}"]`);
}

function snapshotStorage(storage: Storage): [string, string][] {
  const entries: [string, string][] = [];
  for (let index = 0; index < storage.length; index += 1) {
    const key = storage.key(index);
    if (key !== null) entries.push([key, storage.getItem(key) ?? ""]);
  }
  return entries;
}

function restoreStorage(storage: Storage, entries: [string, string][]) {
  storage.clear();
  for (const [key, value] of entries) storage.setItem(key, value);
}

const initialMultiplayer = useMultiplayerStore.getState();
const initialPreferences = usePreferencesStore.getState();
const initialUi = useUiStore.getState();

describe("Watching a game from the lobby", () => {
  let localBefore: [string, string][] = [];
  let sessionBefore: [string, string][] = [];

  beforeEach(() => {
    localBefore = snapshotStorage(localStorage);
    sessionBefore = snapshotStorage(sessionStorage);
    localStorage.clear();
    sessionStorage.clear();
    FakeSocket.instances = [];
    FakeSocket.refuseNextDialTo = null;
    vi.stubGlobal("WebSocket", FakeSocket);
    MotionGlobalConfig.skipAnimations = true;

    useGameStore.getState().reset();
    useCardDataStore.setState({ status: "ready" });
    useUiStore.setState(initialUi, true);
    usePreferencesStore.setState({
      ...initialPreferences,
      multiplayerBoardLayout: "focused",
      multiplayerSplitLayoutNudgeDismissed: true,
      animationSpeedMultiplier: 0,
      battlefieldCardDisplay: "art_crop",
      boardBackground: "none",
    });
    useMultiplayerStore.setState({
      ...initialMultiplayer,
      hostingServer: HOSTING_URL,
      userLobbySources: [LISTING_SOURCE],
      sourceStatus: new Map(),
      directorySources: [],
      directoryFetchedAtMs: Date.now(),
      disabledDirectorySources: [],
      toasts: new Map(),
      displayName: "Watcher",
      connectionMode: null,
      activePlayerId: null,
      isSpectator: false,
      connectionStatus: "disconnected",
      stateWithheld: null,
      playerNames: new Map(),
      playerAvatars: new Map(),
      spectators: [],
      hostGameCode: null,
      serverInfo: null,
      actionPending: false,
      latencyMs: null,
    });
  });

  afterEach(async () => {
    cleanup();
    useDraftSpectatorStore.getState().leave();
    __resetServerMetricsForTests();
    useMultiplayerStore.getState().closeSubscriptionSocket();
    for (const socket of FakeSocket.instances) socket.close();
    useGameStore.getState().reset();
    useMultiplayerStore.setState(initialMultiplayer, true);
    usePreferencesStore.setState(initialPreferences, true);
    useUiStore.setState(initialUi, true);
    useCardDataStore.setState({ status: "idle" });
    useGameSleeveImage.setState({ gameId: null, urls: {}, legacyViewerUrl: undefined });
    await clearGame("watch-test-own-game");
    restoreStorage(localStorage, localBefore);
    restoreStorage(sessionStorage, sessionBefore);
    MotionGlobalConfig.skipAnimations = false;
    vi.unstubAllGlobals();
    vi.unstubAllEnvs();
    FakeSocket.instances = [];
  });

  it("opens the listed game without exporting or saving it and leaves the player's saved game resumable", async () => {
    const ownGame = { id: "watch-test-own-game", mode: "local", difficulty: "Medium" } as const;
    const savedState = ownGameState as unknown as PersistedGameState;
    await saveResumableGameStrict(ownGame.id, savedState);
    saveActiveGame(ownGame);
    const user = userEvent.setup();
    renderLobby();
    const listingSocket = await publishWaitingRoom();
    await reply(listingSocket, { type: "LobbyGameRemoved", data: { game_code: CODE } });
    expect(screen.queryByText(CODE)).not.toBeInTheDocument();
    await watchByCode(user, CODE);
    const probe = await requestDraftLookup(LISTING_URL);
    await reply(probe, NO_DRAFT);
    expect(probe.close).toHaveBeenCalledOnce();

    // The game socket must open on the server that listed the row, not the hosting anchor,
    // and its SpectatorJoin must carry the lobby row's code.
    const gameSocket = await socketWhere((socket) => socket.sentTypes().includes("SpectatorJoin"));
    expect(gameSocket.url).toBe(LISTING_SOURCE.url);
    expect(gameSocket.sentFrames().filter((frame) => frame.type === "SpectatorJoin")).toEqual([
      { type: "SpectatorJoin", data: { game_code: CODE } },
    ]);

    // Before the server's bootstrap there is no board and neither value on the page.
    expect(screen.queryByRole("img", { name: "Grizzly Bears" })).not.toBeInTheDocument();
    expect(document.querySelector('[data-testid="player-area-0"]')).toBeNull();
    const zeroBefore = lifeTotal(0);
    const oneBefore = lifeTotal(1);
    expect(zeroBefore ? within(zeroBefore).queryByText("17") : null).toBeNull();
    expect(oneBefore ? within(oneBefore).queryByText("13") : null).toBeNull();

    // The server's answer to a watcher: no seat, no token, hidden hands, non-default life.
    const bears = gameObjectFactory
      .creature(2, 2)
      .named("Grizzly Bears")
      .withCost(["Green"], 1)
      .colored("Green")
      .onBattlefield()
      .ownedBy(0)
      .withId(101)
      .params({ card_types: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] } })
      .build();
    const hidden = (id: number, owner: number, zone: "Hand" | "Library") => ({
      ...gameObjectFactory.withId(id).named("Hidden Card").ownedBy(owner).build(),
      card_id: 0,
      zone,
      entered_battlefield_turn: null,
      face_down: true,
      display_visible_to_viewer: false,
      card_types: { supertypes: [], core_types: [], subtypes: [] },
    });
    const pile = (first: number, count: number, owner: number, zone: "Hand" | "Library") =>
      Array.from({ length: count }, (_, index) => hidden(first + index, owner, zone));
    const adaHand = pile(1, 7, 0, "Hand");
    const adaLibrary = pile(8, 9, 0, "Library");
    const graceHand = pile(21, 7, 1, "Hand");
    const graceLibrary = pile(28, 11, 1, "Library");
    const fetch = (id: number, owner: number) => gameObjectFactory.land().named("Verdant Catacombs")
      .inGraveyard().ownedBy(owner).withId(id).build();
    const tomb = (id: number, owner: number) => gameObjectFactory.land().named("Overgrown Tomb")
      .onBattlefield().ownedBy(owner).withId(id)
      .params({ card_types: { subtypes: ["Swamp", "Forest"] } }).build();
    const forest = gameObjectFactory.land().named("Forest").withId(18).onBattlefield()
      .params({ card_types: { supertypes: ["Basic"], subtypes: ["Forest"] }, entered_battlefield_turn: 3 })
      .build();
    // Both paid for a fetch and shock. Ada cast Bears on turn three and attacked
    // on five and seven. Grace kept four cards and is on her fourth turn.
    const state = gameStateFactory
      .withPlayers(
        { id: 0, life: 17, turns_taken: 4, hand: adaHand.map((card) => card.id),
          library: adaLibrary.map((card) => card.id), graveyard: [19] },
        { id: 1, life: 13, turns_taken: 4, hand: graceHand.map((card) => card.id),
          library: graceLibrary.map((card) => card.id), graveyard: [39], has_drawn_this_turn: true },
      )
      .withObjects(
        ...adaHand, ...adaLibrary, ...graceHand, ...graceLibrary,
        { ...bears, entered_battlefield_turn: 3, tapped: true },
        forest, fetch(19, 0), tomb(20, 0), fetch(39, 1), tomb(40, 1),
      )
      .onTurn(8)
      .activePlayer(1)
      .priority(1)
      .build({ format_config: FREEFORM });

    await startSpectatorGame(gameSocket, state);

    // The real board must draw the permanent and both life totals.
    await waitFor(() => {
      const area = document.querySelector<HTMLElement>('[data-testid="player-area-0"]');
      expect(area).not.toBeNull();
      expect(within(area!).getByRole("img", { name: "Grizzly Bears" })).toBeInTheDocument();
    });
    const permanent = document.querySelector<HTMLElement>(
      '[data-testid="player-area-0"] [data-object-id="101"]',
    );
    expect(permanent).not.toBeNull();
    expect(within(permanent!).getByRole("img", { name: "Grizzly Bears" })).toBeInTheDocument();
    expect(permanent!.querySelector("[data-permanent-pt]")?.textContent?.replace(/\s+/g, "")).toBe("2/2");

    await waitFor(() => {
      const zero = lifeTotal(0);
      const one = lifeTotal(1);
      expect(zero).not.toBeNull();
      expect(one).not.toBeNull();
      expect(within(zero!).getByText("17")).toBeInTheDocument();
      expect(within(one!).getByText("13")).toBeInTheDocument();
    });
    const watchedGameId = useGameStore.getState().gameId!;
    expect(watchedGameId).toEqual(expect.any(String));
    expect(watchedGameId).not.toBe(ownGame.id);
    expect(gameSocket.sentTypes()).not.toContain("ExportAuthoritativeState");
    expect(await loadGameStrict(watchedGameId)).toBeNull();
    expect(loadActiveGame()).toEqual(ownGame);

    await user.click(screen.getByRole("button", { name: "Game menu" }));
    await user.click(await screen.findByRole("button", { name: "Main Menu" }));
    expect(await screen.findByRole("heading", { name: "Main menu" })).toBeInTheDocument();
    expect(gameSocket.close).toHaveBeenCalledOnce();
    expect(gameSocket.sentTypes()).not.toContain("ExportAuthoritativeState");
    expect(await loadGameStrict(watchedGameId)).toBeNull();
    expect(loadActiveGame()).toEqual(ownGame);
    expect(await loadGameStrict(ownGame.id)).toEqual(savedState);
  });

  it("joins and renders the second Watch after the first Watch's late refusal", async () => {
    const oversizedCode = "X".repeat(65);
    const refusal = "game_code must be at most 64 bytes";
    const user = userEvent.setup();
    renderLobby();
    const lobby = await publishWaitingRoom();

    await watchByCode(user, `${oversizedCode}@listed.example`);
    const first = await lookupSocket(LISTING_URL, oversizedCode);
    await watchByCode(user, CODE);
    const second = await lookupSocket(LISTING_URL);
    await reply(first, { type: "Error", data: { message: refusal } });
    await reply(second, joinTargetInfo());

    const game = await socketWhere((socket) => socket.sentTypes().includes("SpectatorJoin"));
    expect(game.url).toBe(LISTING_URL);
    expect(game.sentFrames()).toContainEqual({ type: "SpectatorJoin", data: { game_code: CODE } });
    const forest = gameObjectFactory.land().named("Forest").onBattlefield().ownedBy(0)
      .params({ card_types: { supertypes: ["Basic"], subtypes: ["Forest"] } });
    const bears = gameObjectFactory.creature(2, 2).named("Grizzly Bears").onBattlefield().ownedBy(0)
      .withCost(["Green"], 1).colored("Green")
      .params({ card_types: { subtypes: ["Bear"] }, entered_battlefield_turn: 3 });
    await startSpectatorGame(game, gameStateFactory.withPlayers(0, 1).onTurn(3).activePlayer(0).priority(0)
      .withObjects(
        forest.withId(101).tapped().build({ entered_battlefield_turn: 1 }),
        forest.withId(102).tapped().build({ entered_battlefield_turn: 3 }),
        bears.withId(103).build(),
      ).build({ format_config: FREEFORM }));
    await waitFor(() => {
      for (const [id, name] of [[101, "Forest"], [102, "Forest"], [103, "Grizzly Bears"]] as const) {
        const card = document.querySelector<HTMLElement>(`[data-testid="player-area-0"] [data-object-id="${id}"]`);
        expect(card).not.toBeNull();
        expect(within(card!).getByRole("img", { name })).toBeInTheDocument();
      }
    });
    expect(first.close).toHaveBeenCalledOnce();
    expect(second.close).toHaveBeenCalledOnce();
    expect(lobby.sentTypes()).not.toContain("LookupJoinTarget");
    expect(screen.queryByText(refusal)).not.toBeInTheDocument();
  });

  it("watches through the existing lobby when the dedicated lookup dial is refused", async () => {
    const user = userEvent.setup();
    renderLobby();
    const lobby = await publishWaitingRoom();
    FakeSocket.refuseNextDialTo = LISTING_URL;

    await watchByCode(user, CODE);
    await waitFor(() => expect(lobby.sentFrames()).toContainEqual(expect.objectContaining({
      type: "LookupJoinTarget",
      data: expect.objectContaining({ game_code: CODE, reserve: false }),
    })));
    const refused = FakeSocket.instances.find((socket) => socket !== lobby && socket.url === LISTING_URL);
    expect(refused?.sentTypes()).toEqual([]);
    expect(refused?.close).toHaveBeenCalledOnce();
    await reply(lobby, joinTargetInfo());

    const game = await socketWhere((socket) => socket.sentTypes().includes("SpectatorJoin"));
    expect(game.url).toBe(LISTING_URL);
    expect(game.sentFrames()).toContainEqual({ type: "SpectatorJoin", data: { game_code: CODE } });
    expect(lobby.close).not.toHaveBeenCalled();
  });

  it("discards a cancelled Watch password reply before the next Watch", async () => {
    const oldCode = "OLD001";
    const showToast = vi.fn(useMultiplayerStore.getState().showToast);
    useMultiplayerStore.setState({ showToast });
    const user = userEvent.setup();
    renderLobby();
    const lobby = await publishWaitingRoom();
    const lookupCodes = () => lobby.sentFrames()
      .filter((frame) => frame.type === "LookupJoinTarget")
      .map((frame) => frame.data?.game_code);

    FakeSocket.refuseNextDialTo = LISTING_URL;
    await watchByCode(user, `${oldCode}@listed.example`);
    await waitFor(() => expect(lookupCodes()).toEqual([oldCode]));
    FakeSocket.refuseNextDialTo = LISTING_URL;
    await watchByCode(user, CODE);
    await waitFor(() => expect(lookupCodes()).toEqual([oldCode, CODE]));

    const passwordRequired = { type: "PasswordRequired", data: { game_code: oldCode } };
    await reply(lobby, passwordRequired);
    expect(screen.queryByPlaceholderText("Enter password")).not.toBeInTheDocument();
    expect(showToast).not.toHaveBeenCalledWith("Password Required");

    // A later ambient response for the old room still opens the Join dialog.
    await reply(lobby, passwordRequired);
    expect(screen.getByPlaceholderText("Enter password")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Cancel" }));

    await reply(lobby, joinTargetInfo());
    const game = await socketWhere((socket) => socket.sentTypes().includes("SpectatorJoin"));
    expect(game.sentFrames()).toContainEqual({ type: "SpectatorJoin", data: { game_code: CODE } });
  });

  it("times out an unanswered lookup without closing the next lookup or the subscription", async () => {
    renderLobby();
    const lobby = await publishWaitingRoom();
    const { lookupJoinTarget } = useMultiplayerStore.getState();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      const first = lookupJoinTarget("NOANSR", LISTING_SOURCE);
      await act(async () => {});
      await act(async () => { await vi.advanceTimersByTimeAsync(1); });
      const second = lookupJoinTarget(CODE, LISTING_SOURCE);
      await act(async () => {});
      const firstSocket = FakeSocket.instances.find((socket) =>
        socket.sentFrames().some((frame) => frame.type === "LookupJoinTarget" && frame.data?.game_code === "NOANSR"),
      );
      const secondSocket = FakeSocket.instances.find((socket) =>
        socket.sentFrames().some((frame) => frame.type === "LookupJoinTarget" && frame.data?.game_code === CODE),
      );
      expect(firstSocket).toBeDefined();
      expect(secondSocket).toBeDefined();

      await act(async () => { await vi.advanceTimersByTimeAsync(9_999); });
      await expect(first).resolves.toEqual({
        ok: false,
        reason: "connection_lost",
        message: "No response from lobby within 10000ms",
      });
      expect(firstSocket?.close).toHaveBeenCalledOnce();
      expect(secondSocket?.close).not.toHaveBeenCalled();
      expect(lobby.close).not.toHaveBeenCalled();
      await reply(firstSocket!, { type: "Error", data: { message: "Late refusal" } });
      await reply(secondSocket!, joinTargetInfo());
      await expect(second).resolves.toMatchObject({ ok: true, info: { game_code: CODE } });
    } finally {
      vi.useRealTimers();
    }
  });

  it("continues a pending Join when the server directory changes", async () => {
    const user = userEvent.setup();
    renderLobby();
    const field = screen.getByRole("textbox");
    await user.type(field, `${CODE}@listed.example`);
    await user.click(within(field.parentElement!).getByRole("button", { name: "Join" }));
    const lookup = await lookupSocket(LISTING_URL);

    await addDirectoryServer();
    await reply(lookup, joinTargetInfo());

    expect(screen.queryByRole("heading", { name: "Choose a deck." })).toBeInTheDocument();
  });

  it("cancels a pending Join lookup when its directory source is disabled", async () => {
    const user = userEvent.setup();
    const prompt = vi.fn(() => "secret");
    vi.stubGlobal("prompt", prompt);
    renderLobby();
    await addDirectoryServer();
    const field = screen.getByRole("textbox");
    await user.type(field, `${CODE}@directory.example`);
    await user.click(within(field.parentElement!).getByRole("button", { name: "Join" }));
    const lookup = await lookupSocket(DIRECTORY_URL);

    act(() => useMultiplayerStore.getState().setDirectorySourceEnabled(DIRECTORY_URL, false));
    expect(lookup.close).toHaveBeenCalledOnce();
    await reply(lookup, { type: "PasswordRequired", data: { game_code: CODE } });

    expect(prompt).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Watch" })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Choose a deck." })).not.toBeInTheDocument();
  });

  it("looks up typed Watch and Join on the retained draft's source when a colliding source refreshes first", async () => {
    const user = userEvent.setup();
    renderLobby();
    const lobby = await publishWaitingRoom();
    await reply(lobby, {
      type: "LobbyUpdate",
      data: { games: [{ ...waitingGame(), draft_metadata: { setCode: "MKM", draftKind: "Premier" } }] },
    });
    await addDirectoryServer();
    const later = await socketWhere((socket) => socket.url === DIRECTORY_URL && socket.sentTypes().includes("SubscribeLobby"));
    await reply(later, { type: "LobbyUpdate", data: { games: [{ ...waitingGame(), room_name: "Other table" }] } });
    expect(findLobbyGameByCode(CODE, LISTING_URL)).toBeUndefined();
    expect(screen.getByText("Forest Table")).toBeInTheDocument();
    expect(await screen.findByText("Other table")).toBeInTheDocument();

    await watchByCode(user, CODE);
    const watchLookup = await lookupSocket(LISTING_URL);
    await user.click(screen.getByRole("button", { name: "Join" }));
    await lookupSocket(LISTING_URL, CODE, watchLookup);
    expect(watchLookup.close).toHaveBeenCalledOnce();
  });

  it("looks up a typed protected draft on its retained source before retrying with a password", async () => {
    const user = userEvent.setup();
    const prompt = vi.fn(() => "secret");
    vi.stubGlobal("prompt", prompt);
    renderLobby();
    const lobby = await publishWaitingRoom(true);
    await reply(lobby, {
      type: "LobbyUpdate",
      data: { games: [{ ...waitingGame(true), draft_metadata: { setCode: "MKM", draftKind: "Premier" } }] },
    });
    await addDirectoryServer();
    expect(findLobbyGameByCode(CODE, LISTING_URL)).toBeUndefined();
    expect(screen.getByText(CODE)).toBeInTheDocument();

    await user.type(screen.getByRole("textbox"), CODE);
    await user.click(screen.getByRole("button", { name: "Join" }));
    const lookup = await lookupSocket(LISTING_URL);
    await reply(lookup, { type: "PasswordRequired", data: { game_code: CODE } });

    const retry = await lookupSocket(LISTING_URL, CODE, lookup);
    expect(prompt).toHaveBeenCalledOnce();
    expect(retry.sentFrames().find((frame) => frame.type === "LookupJoinTarget")).toMatchObject({
      data: { game_code: CODE, password: "secret", reserve: false },
    });
  });

  it("opens the watched game after an unrelated server joins the directory during lookup", async () => {
    const user = userEvent.setup();
    renderLobby();
    await publishWaitingRoom();
    await watchByCode(user, CODE);
    const lookup = await lookupSocket(LISTING_URL);

    await addDirectoryServer();
    expect(lookup.close).not.toHaveBeenCalled();
    await reply(lookup, joinTargetInfo());

    const game = await socketWhere((socket) => socket.sentTypes().includes("SpectatorJoin"));
    expect(game.url).toBe(LISTING_URL);
    expect(game.sentFrames()).toContainEqual({ type: "SpectatorJoin", data: { game_code: CODE } });
    await startSpectatorGame(game, gameStateFactory.build({ format_config: FREEFORM }));
    await waitFor(() => expect(screen.getByTestId("player-area-0")).toBeVisible());
  });

  it("opens the watched draft after an unrelated server joins the directory during its probe", async () => {
    const user = userEvent.setup();
    renderLobby();
    await watchByCode(user, CODE);
    const probe = await requestDraftLookup(HOSTING_URL);

    await addDirectoryServer();
    expect(probe.close).not.toHaveBeenCalled();
    await reply(probe, DRAFT_VIEW);

    expect(await screen.findByRole("heading", { name: `Watching draft ${CODE}` })).toBeInTheDocument();
    expect(probe.close).not.toHaveBeenCalled();
  });

  describe.each(["game lookup", "draft probe"])("pending Watch %s after a directory refresh", (phase) => {
    it.each([
      "leaving the page",
      "starting a newer Watch",
      "starting a newer Join",
      "changing the hosting server",
      "removing the watched server",
    ])(
      "cancels only after %s",
      async (reason) => {
        const user = userEvent.setup();
        renderLobby();
        await publishWaitingRoom();
        await watchByCode(user, CODE);
        const lookup = await lookupSocket(LISTING_URL);
        const pending = phase === "draft probe" ? await resolveDraftLookup(lookup, LISTING_URL) : lookup;

        await addDirectoryServer();
        expect(pending.close).not.toHaveBeenCalled();

        switch (reason) {
          case "leaving the page":
            await user.click(screen.getByRole("button", { name: "Back" }));
            expect(await screen.findByRole("heading", { name: "Main menu" })).toBeInTheDocument();
            break;
          case "starting a newer Watch":
            await watchByCode(user, "NEW001@listed.example");
            await lookupSocket(LISTING_URL, "NEW001");
            break;
          case "starting a newer Join": {
            const field = screen.getByRole("textbox");
            await user.clear(field);
            await user.type(field, "NEW001@listed.example");
            await user.click(within(field.parentElement!).getByRole("button", { name: "Join" }));
            await lookupSocket(LISTING_URL, "NEW001");
            break;
          }
          case "changing the hosting server":
            act(() => useMultiplayerStore.getState().setHostingServer(DIRECTORY_URL));
            break;
          case "removing the watched server":
            act(() => useMultiplayerStore.getState().removeUserLobbySource(LISTING_URL));
            break;
        }

        await waitFor(() => expect(pending.close).toHaveBeenCalledOnce());
        await reply(pending, phase === "draft probe" ? DRAFT_VIEW : joinTargetInfo());
        expect(FakeSocket.instances.some((socket) => socket.sentTypes().includes("SpectatorJoin"))).toBe(false);
        expect(useDraftSpectatorStore.getState().session).toBeNull();
      },
    );
  });

  it.each(["Watch", "Join"] as const)("closes a pending %s lookup when the lobby unmounts", async (action) => {
    const user = userEvent.setup();
    const prompt = vi.fn(() => null);
    vi.stubGlobal("prompt", prompt);
    try {
      const { unmount } = renderLobby();
      await publishWaitingRoom();
      const field = screen.getByRole("textbox");
      await user.type(field, CODE);
      await user.click(within(field.parentElement!).getByRole("button", { name: action }));
      const lookup = await lookupSocket(LISTING_URL);
      unmount();
      await reply(lookup, action === "Watch"
        ? joinTargetInfo()
        : { type: "PasswordRequired", data: { game_code: CODE } });
      expect(lookup.close).toHaveBeenCalledOnce();
      expect(prompt).not.toHaveBeenCalled();
      expect(FakeSocket.instances.some((socket) => socket.sentTypes().includes("SpectatorJoin"))).toBe(false);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("hands the unlisted draft's first view and socket to the draft route", async () => {
    const user = userEvent.setup();
    renderLobby();
    await watchByCode(user, CODE);
    const probe = await requestDraftLookup(HOSTING_URL);
    await reply(probe, DRAFT_VIEW);

    expect(await screen.findByRole("heading", { name: `Watching draft ${CODE}` })).toBeInTheDocument();
    expect(await screen.findByText("Ada")).toBeInTheDocument();
    expect(probe.close).not.toHaveBeenCalled();
    expect(FakeSocket.instances.flatMap((socket) => socket.sentTypes())
      .filter((type) => type === "SpectateDraft" || type === "SpectatorJoin")).toEqual(["SpectateDraft"]);
    await user.click(screen.getByRole("button", { name: "Back to lobby" }));
    expect(probe.close).toHaveBeenCalledOnce();
  });

  it("returns to the lobby with exactly one server refusal for an unavailable game", async () => {
    const reason = `Game not found: ${CODE}`;
    const showToast = vi.fn(useMultiplayerStore.getState().showToast);
    useMultiplayerStore.setState({ showToast });
    const user = userEvent.setup();
    renderLobby();
    await watchByCode(user, CODE);
    const probe = await requestDraftLookup(HOSTING_URL);
    await reply(probe, NO_DRAFT);
    const game = await socketWhere((socket) => socket.sentTypes().includes("SpectatorJoin"));
    expect(game.sentFrames()).toContainEqual({ type: "SpectatorJoin", data: { game_code: CODE } });
    await reply(game, { type: "Error", data: { message: reason } });
    expect(await screen.findByText(reason)).toBeInTheDocument();
    expect(await screen.findByRole("button", { name: "Watch" })).toBeInTheDocument();
    expect(showToast).toHaveBeenCalledExactlyOnceWith(reason);
    expect(game.close).toHaveBeenCalledOnce();
    expect(screen.queryByText("Waiting for game...")).not.toBeInTheDocument();
    expect(document.querySelector('[data-testid="player-area-0"]')).toBeNull();
  });

  it("ends the game-page wait after the server refuses a waiting room", async () => {
    const user = userEvent.setup();
    renderLobby();
    await publishWaitingRoom();
    await watchByCode(user, CODE);
    const lookup = await lookupSocket(LISTING_URL);
    await reply(lookup, joinTargetInfo());
    const game = await socketWhere((socket) => socket.sentTypes().includes("SpectatorJoin"));
    expect(await screen.findByText("Waiting for game...")).toBeInTheDocument();
    await reply(game, { type: "Error", data: { message: "Game has not started yet" } });
    expect(await screen.findByText("Game has not started yet")).toBeInTheDocument();
    expect(await screen.findByRole("button", { name: "Watch" })).toBeInTheDocument();
    expect(screen.queryByText("Waiting for game...")).not.toBeInTheDocument();
  });

  it("closes an unanswered SpectatorJoin and returns to the lobby once", async () => {
    const showToast = vi.fn(useMultiplayerStore.getState().showToast);
    useMultiplayerStore.setState({ showToast });
    const user = userEvent.setup();
    renderLobby();
    await publishWaitingRoom();
    await watchByCode(user, CODE);
    const lookup = await lookupSocket(LISTING_URL);
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      await reply(lookup, joinTargetInfo());
      const game = FakeSocket.instances.find((socket) => socket.sentTypes().includes("SpectatorJoin"))!;
      expect(game.url).toBe(LISTING_URL);
      await act(async () => { await vi.advanceTimersByTimeAsync(SETUP_CONFIRMATION_TIMEOUT_MS - 1); });
      expect(screen.getByText("Waiting for game...")).toBeInTheDocument();
      await act(async () => { await vi.advanceTimersByTimeAsync(1); });

      expect(screen.getByRole("button", { name: "Watch" })).toBeInTheDocument();
      await reply(game, { type: "Error", data: { message: "Late refusal" } });
      expect(showToast).toHaveBeenCalledExactlyOnceWith("Connection failed. Retry or change server in Settings.");
      expect(game.close).toHaveBeenCalledOnce();
    } finally {
      vi.useRealTimers();
    }
  });

  it("returns to the lobby with one message when the game socket drops before its first snapshot", async () => {
    const showToast = vi.fn(useMultiplayerStore.getState().showToast);
    useMultiplayerStore.setState({ showToast });
    const user = userEvent.setup();
    renderLobby();
    await watchByCode(user, CODE);
    const probe = await requestDraftLookup(HOSTING_URL);
    await reply(probe, NO_DRAFT);
    const game = await socketWhere((socket) => socket.sentTypes().includes("SpectatorJoin"));
    expect(await screen.findByText("Waiting for game...")).toBeInTheDocument();
    await act(async () => { game.disconnect(); });
    const message = "Connection failed. Retry or change server in Settings.";
    expect(await screen.findByText(message)).toBeInTheDocument();
    expect(await screen.findByRole("button", { name: "Watch" })).toBeInTheDocument();
    expect(showToast).toHaveBeenCalledExactlyOnceWith(message);
    expect(game.readyState).toBe(FakeSocket.CLOSED);
    expect(screen.queryByText("Waiting for game...")).not.toBeInTheDocument();
  });

  it("answers a Watch lookup's PasswordRequired once without opening the Join dialog", async () => {
    const showToast = vi.fn(useMultiplayerStore.getState().showToast);
    useMultiplayerStore.setState({ showToast });
    const user = userEvent.setup();
    renderLobby();
    await publishWaitingRoom(true);
    await watchByCode(user, CODE);
    const lookup = await lookupSocket(LISTING_URL);
    expect(lookup.sentFrames().find((frame) => frame.type === "LookupJoinTarget")).toMatchObject({
      data: { game_code: CODE, password: null, reserve: false },
    });
    await reply(lookup, { type: "PasswordRequired", data: { game_code: CODE } });
    expect(await screen.findByText("Password Required")).toBeInTheDocument();
    expect(showToast).toHaveBeenCalledExactlyOnceWith("Password Required");
    expect(screen.queryByPlaceholderText("Enter password")).not.toBeInTheDocument();
    expect(FakeSocket.instances.some((socket) => socket.sentTypes().includes("SpectatorJoin"))).toBe(false);
  });

  it("keeps the Watch origin while a lobby source refresh replaces the room listing", async () => {
    const user = userEvent.setup();
    renderLobby();
    const lobby = await publishWaitingRoom();
    await addDirectoryServer();
    expect(findLobbyGameByCode(CODE, LISTING_URL)).toBeUndefined();
    expect(screen.getByText(CODE)).toBeInTheDocument();

    await watchByCode(user, CODE);
    const previous = await lookupSocket(LISTING_URL);
    await reply(lobby, { type: "LobbyUpdate", data: { games: [] } });
    expect(screen.queryByText(CODE)).not.toBeInTheDocument();

    await watchByCode(user, CODE);
    const lookup = await lookupSocket(LISTING_URL, CODE, previous);
    const probe = await resolveDraftLookup(lookup, LISTING_URL);
    await reply(probe, NO_DRAFT);
    const game = await socketWhere((socket) => socket.sentTypes().includes("SpectatorJoin"));
    expect(game.url).toBe(LISTING_URL);
    await startSpectatorGame(game, gameStateFactory.build({ format_config: FREEFORM }));
    expect(await screen.findByTestId("player-area-0")).toBeVisible();
  });

  it("keeps the remembered server when another server lists the removed game's code", async () => {
    const user = userEvent.setup();
    useMultiplayerStore.setState({ userLobbySources: [LISTING_SOURCE, userLobbySource(HOSTING_URL)!] });
    renderLobby();
    const listed = await publishWaitingRoom();
    await reply(listed, { type: "LobbyGameRemoved", data: { game_code: CODE } });
    expect(screen.queryByText(CODE)).not.toBeInTheDocument();
    const hosting = await socketWhere((socket) => socket.url === HOSTING_URL && socket.sentTypes().includes("SubscribeLobby"));
    await reply(hosting, { type: "LobbyUpdate", data: { games: [{ ...waitingGame(), room_name: "Other table" }] } });
    expect(await screen.findByText(CODE)).toBeInTheDocument();
    await watchByCode(user, CODE);
    await requestDraftLookup(LISTING_URL);
    expect(hosting.sentTypes()).not.toContain("LookupJoinTarget");
  });

  it("uses the same WebSocket override for the draft probe and game watch", async () => {
    const override = "wss://forced.example/ws";
    vi.stubEnv("VITE_WS_URL", override);
    const user = userEvent.setup();
    renderLobby();
    await watchByCode(user, CODE);
    const probe = await requestDraftLookup(HOSTING_URL, override);
    await reply(probe, NO_DRAFT);
    const game = await socketWhere((socket) => socket.sentTypes().includes("SpectatorJoin"));
    expect(game.url).toBe(override);
  });

  it("cancels the pending draft probe when the lobby server changes", async () => {
    const user = userEvent.setup();
    renderLobby();
    await watchByCode(user, CODE);
    const probe = await requestDraftLookup(HOSTING_URL);
    act(() => useMultiplayerStore.getState().setHostingServer(LISTING_URL));
    await waitFor(() => expect(probe.close).toHaveBeenCalledOnce());
    await reply(probe, DRAFT_VIEW);
    expect(screen.getByRole("button", { name: "Watch" })).toBeInTheDocument();
    expect(useDraftSpectatorStore.getState().session).toBeNull();
  });

  it("closes the draft question when the lobby unmounts", async () => {
    const user = userEvent.setup();
    const { unmount } = renderLobby();
    await watchByCode(user, CODE);
    const probe = await requestDraftLookup(HOSTING_URL);
    unmount();
    await reply(probe, DRAFT_VIEW);
    expect(probe.close).toHaveBeenCalledOnce();
    expect(FakeSocket.instances.some((socket) => socket.sentTypes().includes("SpectatorJoin"))).toBe(false);
    expect(useDraftSpectatorStore.getState().session).toBeNull();
  });

  it("cancels the older draft question when Watch is pressed again", async () => {
    const user = userEvent.setup();
    renderLobby();
    await watchByCode(user, `${CODE}@listed.example`);
    const firstLookup = await lookupSocket(LISTING_URL);
    const first = await resolveDraftLookup(firstLookup, LISTING_URL);
    await user.click(screen.getByRole("button", { name: "Watch" }));
    const secondLookup = await lookupSocket(LISTING_URL, CODE, firstLookup);
    const second = await resolveDraftLookup(secondLookup, LISTING_URL, first);
    expect(first.close).toHaveBeenCalledOnce();
    await reply(first, NO_DRAFT);
    await reply(second, DRAFT_VIEW);
    expect(await screen.findByRole("heading", { name: `Watching draft ${CODE}` })).toBeInTheDocument();
    expect(FakeSocket.instances.some((socket) => socket.sentTypes().includes("SpectatorJoin"))).toBe(false);
  });

  it("stays in the lobby if the draft socket drops during the question", async () => {
    const user = userEvent.setup();
    renderLobby();
    await watchByCode(user, CODE);
    const probe = await requestDraftLookup(HOSTING_URL);
    await act(async () => { probe.disconnect(); });
    expect(await screen.findByText("Could not connect as spectator")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Watch" })).toBeInTheDocument();
    expect(FakeSocket.instances.some((socket) => socket.sentTypes().includes("SpectatorJoin"))).toBe(false);
  });
});
