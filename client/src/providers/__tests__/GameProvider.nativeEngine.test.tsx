import { act, cleanup, render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { DECK_METADATA_KEY } from "../../constants/storage";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import type { PhaseSocketTransport } from "../../services/openPhaseSocket";
import { gameStateFactory } from "../../test/factories/gameStateFactory";
import { detectAndParseDeck } from "../../services/deckParser";
import type { ArtChainEntry, CardArtOverride } from "../../stores/preferencesStore";
import type { PrintingEntry } from "../../services/scryfall";
import type { ProfileSleeve } from "../../services/sleeves";
import type { SubmissionDeck } from "../../services/deckSubmission";
import type * as Scryfall from "../../services/scryfall";
import type { DraftMatchLaunch } from "../../network/draftProtocol";

const artIo = vi.hoisted(() => ({ face: vi.fn(), printings: vi.fn(), bounds: vi.fn(), activeDeck: vi.fn() }));
vi.mock("../../services/scryfall", async (original) => ({
  ...await original<typeof Scryfall>(),
  getCardPrintings: artIo.printings,
  getCanonicalFinishPrinting: async () => undefined,
}));

type NativeAdapterEvent =
  | { type: "reconnectFailed" }
  | { type: "error"; message: string }
  | { type: "operationFailed"; message: string }
  | { type: "reconnected"; inGame: boolean }
  | { type: "stateDelivery"; withheld: { revision: number; reason: string } | null }
  | { type: "stateChanged"; snapshot: unknown; events: unknown[] }
  | { type: "aiDriverFault"; id: number; revision: number; message: string }
  // Non-terminal: the server refused a fire-and-forget request. Listed here
  // alongside the two terminal events precisely because `handleNativeEvent`
  // must treat it differently from both.
  | { type: "requestRejected"; reason: string }
  // Terminal events from the native engine (mirrors WsAdapterEvent)
  | { type: "terminalDelivery"; delivery: { key: { game_code: string; generation: number }; terminalRevision: number; deliveryId: string; credential: string; display: { winner: number | null; reason: string }; finalView?: unknown } }
  | { type: "gameOver"; winner: number | null; reason: string }
  | { type: "terminalUnavailable"; message: string };

const {
  NativeEngineVersionMismatchError,
  WebSocketAdapter,
  WasmAdapter,
  clearActiveGame,
  clearGameStrict,
  loadGameStrict,
  ensureNativeEngine,
  fetchAvatarArtUrl,
  gameStoreState,
  getSharedAdapter,
  loadActiveGame,
  loadDraftRun,
  inspectActiveQuickDraftLifecycle,
  nativeAdapterInitialize,
  nativeAdapters,
  multiplayerDraftGetState,
  multiplayerGetState,
  multiplayerState,
  preferences,
  saveActiveGame,
  useGameStore,
  wasmAdapters,
} = vi.hoisted(() => {
  class NativeEngineVersionMismatchError extends Error {
    constructor() {
      super("Native engine version does not match this release");
      this.name = "NativeEngineVersionMismatchError";
    }
  }

  const nativeAdapterInitialize = vi.fn<() => Promise<void>>();
  const fetchAvatarArtUrl = vi.fn<() => Promise<string | null>>();
  const preferences = {
    defaultSleeve: null as ProfileSleeve,
    artChain: [] as ArtChainEntry[],
    artOverrides: {} as Record<string, CardArtOverride>,
    aiArchetypeFilter: "Any",
    aiBracketFilter: [] as CommanderBracket[],
    aiCoverageFloor: 0,
    aiSeats: [{ difficulty: "Medium", deckId: "Random" }],
    cedhMode: false,
    nativeEngineEnabled: true,
  };
  type NativePregameReconnect = {
    kind: string;
    gameCode: string;
    playerId: number;
    playerToken: string;
  };
  class WebSocketAdapter {
    private listener: ((event: NativeAdapterEvent) => void) | null = null;
    readonly nativeAiOptions:
      | {
          aiSeats: Array<{
            difficulty: string;
            deck: { main_deck: string[]; bracket_tier?: string | null; combo_declaration?: unknown };
          }>;
          formatConfig?: { starting_life: number };
        }
      | undefined;
    readonly nativePregameOptions: NativePregameReconnect | undefined;
    dispose = vi.fn();
    tryReconnect = vi.fn(() => true);
    readonly deck: unknown;
    onEvent = vi.fn((listener: (event: NativeAdapterEvent) => void) => {
      this.listener = listener;
      return () => {
        this.listener = null;
      };
    });

    constructor(
      _serverUrl: string,
      _mode: string,
      _deck: unknown,
      _joinGameCode?: string,
      _joinPassword?: string,
      _reservationToken?: string,
      _displayName?: string,
      options?: {
        nativeAi?: {
          aiSeats: Array<{
            difficulty: string;
            deck: { main_deck: string[]; bracket_tier?: string | null; combo_declaration?: unknown };
          }>;
          formatConfig?: { starting_life: number };
        };
        nativePregame?: NativePregameReconnect;
      },
    ) {
      this.deck = _deck;
      this.nativeAiOptions = options?.nativeAi;
      this.nativePregameOptions = options?.nativePregame;
      nativeAdapters.push(this);
    }

    initialize(): Promise<void> {
      return nativeAdapterInitialize();
    }

    // Reconnect adapters echo their supplied creds; a fresh game gets a stable
    // server-issued session so the resume pointer can be persisted.
    get nativeSession(): { gameCode: string; playerId: number; playerToken: string } {
      return this.nativePregameOptions
        ? {
            gameCode: this.nativePregameOptions.gameCode,
            playerId: this.nativePregameOptions.playerId,
            playerToken: this.nativePregameOptions.playerToken,
          }
        : { gameCode: "NATIVE-SESSION", playerId: 0, playerToken: "native-token" };
    }

    emit(event: NativeAdapterEvent): void {
      this.listener?.(event);
    }
  }
  const nativeAdapters: WebSocketAdapter[] = [];

  class WasmAdapter {
    cardDbLoaded = true;
    initialize = vi.fn(async () => {});
    resetGameState = vi.fn(async () => {});
    getCardFaceData = artIo.face;
    checkDeckPrintingsBounds = artIo.bounds;
  }
  const wasmAdapters: InstanceType<typeof WasmAdapter>[] = [];
  const getSharedAdapter = vi.fn(() => (wasmAdapters[0] ??= new WasmAdapter()));

  const gameStoreState = {
    adapter: null as unknown,
    gameId: null as string | null,
    gameState: null,
    waitingFor: null as unknown,
    initGame: vi.fn(async (gameId: string, adapter: { initialize: () => Promise<void> }, ..._payload: unknown[]) => {
      gameStoreState.gameId = gameId;
      gameStoreState.adapter = adapter;
      await adapter.initialize();
      return "installed";
    }),
    resumeGame: vi.fn(),
    resumeP2PHost: vi.fn(),
    resumeNativeSolo: vi.fn(async (gameId: string, adapter: { initialize: () => Promise<void> }) => {
      gameStoreState.gameId = gameId;
      gameStoreState.adapter = adapter;
      await adapter.initialize();
    }),
    reset: vi.fn(),
    setEngineMode: vi.fn(),
    setGameMode: vi.fn(),
  };
  const useGameStore = Object.assign(
    vi.fn((selector: (state: typeof gameStoreState) => unknown) => selector(gameStoreState)),
    {
      getState: () => gameStoreState,
      setState: (partial: Record<string, unknown>) => Object.assign(gameStoreState, partial),
      subscribe: vi.fn<(listener: (state: typeof gameStoreState) => void) => () => void>(
        () => () => {},
      ),
    },
  );
  const multiplayerState = {
    displayName: "Player",
    setActionPending: vi.fn(),
    setActivePlayerId: vi.fn(),
    setConnectionStatus: vi.fn(),
    setIsSpectator: vi.fn(),
    setLatency: vi.fn(),
    setSpectators: vi.fn(),
    setStateWithheld: vi.fn(),
    showToast: vi.fn(),
  };
  const multiplayerGetState = vi.fn(() => multiplayerState);
  const multiplayerDraftGetState = vi.fn<() => { matchPairing: DraftMatchLaunch | null }>(() => ({ matchPairing: null }));

  return {
    NativeEngineVersionMismatchError,
    WebSocketAdapter,
    WasmAdapter,
    clearActiveGame: vi.fn(),
    clearGameStrict: vi.fn(async () => undefined),
    loadGameStrict: vi.fn<(_gameId: string) => Promise<unknown>>(async () => null),
    ensureNativeEngine: vi.fn(),
    fetchAvatarArtUrl,
    gameStoreState,
    getSharedAdapter,
    loadActiveGame: vi.fn<() => Record<string, unknown> | null>(() => null),
    loadDraftRun: vi.fn<() => Promise<Record<string, unknown> | null>>(async () => null),
    inspectActiveQuickDraftLifecycle: vi.fn(async () => null as {
      id: string; setCode: string; phase?: string; currentGameId?: string;
    } | null),
    nativeAdapterInitialize,
    nativeAdapters,
    multiplayerDraftGetState,
    multiplayerGetState,
    multiplayerState,
    preferences,
    saveActiveGame: vi.fn(),
    useGameStore,
    wasmAdapters,
  };
});

vi.mock("../../adapter/ws-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../adapter/ws-adapter")>(),
  NativeEngineVersionMismatchError,
  WebSocketAdapter,
}));

vi.mock("../../adapter/wasm-adapter", () => ({
  WasmAdapter,
  getSharedAdapter,
}));

vi.mock("../../services/nativeEngine", () => ({
  canAttemptNativeEngine: (enabled: boolean) => enabled,
  ensureNativeEngine,
  nativeEngineKeyForCurrentOrigin: () => ({ release: { version: "0.0.0-test" } }),
}));

vi.mock("../../services/nativeEngineSocket", () => ({
  NativeEngineSocket: class {},
}));

vi.mock("../../stores/gameStore", () => ({
  clearActiveGame,
  clearGame: vi.fn(),
  clearP2PHostSession: vi.fn(),
  loadActiveGame,
  hasLocalInstallation: vi.fn(() => false),
  retireLocalInstallation: vi.fn(),
  loadP2PHostSession: vi.fn(),
  nextGameSessionGeneration: vi.fn(() => 1),
  saveActiveGame,
  useGameStore,
}));

vi.mock("../../services/gamePersistence", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/gamePersistence")>(),
  clearGameStrict,
  loadGameStrict,
  // `localAiSeatPlan` reads the seat snapshot from this module directly.
  loadActiveGame,
}));

vi.mock("../../constants/storage", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../constants/storage")>(),
  ACTIVE_DECK_KEY: "active-deck",
  isRandomDeckSelection: () => false,
  loadActiveDeck: () => artIo.activeDeck(),
  loadSavedDeckBracket: () => null,
}));

vi.mock("../../services/aiDeckCatalog", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/aiDeckCatalog")>(),
  buildLegalAiDeckCatalog: vi.fn(async () => ({
    candidates: [{ id: "ai-deck", deck: { main: [{ count: 1, name: "Mountain" }], sideboard: [] }, bracket: null }],
  })),
}));

vi.mock("../../services/randomDeckSelection", () => ({
  pickRandomDeckCandidate: (candidates: unknown[]) => candidates[0],
}));

vi.mock("../../stores/preferencesStore", () => {
  return {
    AI_DECK_RANDOM: "Random",
    usePreferencesStore: Object.assign(vi.fn(), { getState: () => preferences }),
  };
});

vi.mock("../../game/controllers/gameLoopController", () => ({
  createGameLoopController: vi.fn(() => ({ start: vi.fn(), dispose: vi.fn(), stop: vi.fn() })),
}));

vi.mock("../../game/dispatch", () => ({
  dispatchAction: vi.fn(),
  processRemoteUpdate: vi.fn(),
}));

vi.mock("../../game/sessionCleanup", () => ({
  clearPromptOverlayState: vi.fn(),
}));

vi.mock("../../hooks/useGameplayPreferencesSync", () => ({
  useGameplayPreferencesSync: vi.fn(),
}));

vi.mock("../../audio/AudioManager", () => ({
  audioManager: { setContext: vi.fn() },
}));

vi.mock("../../stores/multiplayerStore", () => ({
  useMultiplayerStore: Object.assign(vi.fn(), { getState: multiplayerGetState, setState: vi.fn() }),
}));

vi.mock("../../stores/multiplayerDraftStore", () => ({
  useMultiplayerDraftStore: { getState: multiplayerDraftGetState },
}));

vi.mock("../../services/playerAvatars", () => ({
  assignRandomAvatars: vi.fn(() => [
    { name: "Jace", cardName: "Jace, the Mind Sculptor" },
    { name: "Liliana", cardName: "Liliana of the Veil" },
  ]),
  avatarCardNameForName: vi.fn(),
  fetchAvatarArtUrl,
}));

vi.mock("../../services/multiplayerSession", () => ({
  clearWsSession: vi.fn(),
  loadWsSession: vi.fn(() => null),
  saveWsSession: vi.fn(),
}));

vi.mock("../../services/quickDraftPersistence", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/quickDraftPersistence")>(),
  loadDraftRun,
  inspectActiveQuickDraftLifecycle,
}));

// Routing tests resume a live seat. The terminal recovery a resume runs first
// is exercised end to end in GameProvider.nativeTerminalRecovery.test.tsx.
vi.mock("../../services/fullTerminalRecovery", () => ({
  recoverFullTerminal: vi.fn(async () => "reconnect"),
}));

vi.mock("../../services/serverDetection", () => ({
  detectServerUrl: vi.fn(async () => "ws://test-server"),
}));

import type { FormatConfig } from "../../adapter/types";
import { GameProvider } from "../GameProvider";
import type { CommanderBracket } from "../../types/bracket";
import type { AiDeckCandidate } from "../../services/aiDeckCatalog";
import { buildLegalAiDeckCatalog } from "../../services/aiDeckCatalog";
import { AdapterError, AdapterErrorCode } from "../../adapter/types";
import { clearPromptOverlayState } from "../../game/sessionCleanup";
import { createGameLoopController } from "../../game/controllers/gameLoopController";
import { announcedSince, arrivedNow } from "../../animation/announcedEvents";
import { processRemoteUpdate } from "../../game/dispatch";

const UNAVAILABLE = "This draft run is unavailable. End Run to draft again.";

const ART_CATALOG: PrintingEntry[] = ["aaa", "bbb", "ccc"].map((set, index) => ({
  id: set, set, set_name: set, collector_number: `00${index + 1}`, released_at: `200${index}-01-01`,
  border_color: "black", frame_effects: [], full_art: false, faces: [],
}));
function artPin(set: string): CardArtOverride {
  return { scryfallId: set, setCode: set, collectorNumber: "ignored" };
}
function artRow(name: string, set: string, count = 1) {
  return { section: "main_deck", name, count, printing: {
    set_code: set, collector_number: `00${["aaa", "bbb", "ccc"].indexOf(set) + 1}`,
  } };
}
type ArtPayload = { player: SubmissionDeck; opponent: SubmissionDeck; ai_decks: SubmissionDeck[]; ai_difficulties?: string[] };
function submittedLocal(call = 0): ArtPayload {
  return gameStoreState.initGame.mock.calls[call][2] as ArtPayload;
}
function holdArt() {
  // This checkout targets ES2021, before Promise.withResolvers.
  let release!: () => void;
  const pending = new Promise<void>((resolve) => { release = resolve; });
  artIo.printings.mockImplementation(async () => { await pending; return ART_CATALOG; });
  return release;
}

function aiCandidate(id: string, main: string[], bracket: CommanderBracket | null): AiDeckCandidate {
  return {
    id,
    name: id,
    source: { type: "saved" },
    deck: { main: main.map((name) => ({ count: 1, name })), sideboard: [] },
    coveragePct: 100,
    archetype: null,
    bracket,
    declaredBracket: bracket,
    comboDeclaration: { kind: "undeclared" },
  };
}

const COMMANDER_FORMAT_CONFIG: FormatConfig = {
  format: "Commander",
  starting_life: 40,
  min_players: 2,
  max_players: 4,
  deck_size: { type: "Exactly", data: 100 },
  singleton: true,
  command_zone: true,
  commander_damage_threshold: 21,
  poison_counter_threshold: 10,
  range_of_influence: null,
  team_based: false,
  sideboard_policy: { type: "Forbidden" },
  default_deck_copy_limit: { type: "UpTo", data: 1 },
  uses_commander: true,
  allow_debug_actions: false,
};

function publishedPayload(
  playerDeck = ["Player"], opponentDeck = ["Opponent"], pool?: string[] | null, companion?: string[],
) {
  return {
    player: {
      main_deck: playerDeck, sideboard: [], commander: [],
      ...(companion === undefined ? {} : { companion }),
    },
    opponent: { main_deck: opponentDeck, sideboard: [], commander: [] },
    ai_decks: [],
    ...(pool === undefined ? {} : { booster_pack_pool: pool }),
  };
}

function seedSoloRun(draftId: string, gameId: string, options: {
  playerDeck?: string[]; opponentDeck?: string[]; pool?: string[] | null;
  setCode?: string; phase?: string; currentGameId?: string; companion?: string;
} = {}) {
  const playerDeck = options.playerDeck ?? ["Player"];
  const opponentDeck = options.opponentDeck ?? ["Opponent"];
  const run = {
    format: "run", results: [], usedBotSeats: [1], playerDeck, opponentDeck,
    ...(options.companion === undefined ? {} : { companion: options.companion }),
    ...(options.pool === undefined ? {} : { booster_pack_pool: options.pool }),
    activeMatch: { draftId, gameId, format: "run", resultCountAtLaunch: 0, botSeat: 1, opponentDeck },
  };
  inspectActiveQuickDraftLifecycle.mockResolvedValue({
    id: draftId, setCode: options.setCode ?? "TST",
    phase: options.phase ?? "playing", currentGameId: options.currentGameId ?? gameId,
  });
  loadDraftRun.mockResolvedValue(run);
  return run;
}

describe("GameProvider native AI routing", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    preferences.artChain = [];
    preferences.defaultSleeve = null;
    preferences.artOverrides = {};
    preferences.nativeEngineEnabled = true;
    artIo.face.mockReset().mockImplementation(async (name: string) => ({ scryfall_oracle_id: name }));
    artIo.printings.mockReset().mockResolvedValue(ART_CATALOG);
    artIo.bounds.mockReset().mockResolvedValue(undefined);
    artIo.activeDeck.mockReset().mockReturnValue(detectAndParseDeck("1 Island"));
    clearGameStrict.mockResolvedValue(undefined);
    loadGameStrict.mockReset();
    loadGameStrict.mockResolvedValue(null);
    gameStoreState.resumeGame.mockReset().mockResolvedValue("installed");
    sessionStorage.clear();
    loadDraftRun.mockReset();
    loadDraftRun.mockResolvedValue(null);
    inspectActiveQuickDraftLifecycle.mockResolvedValue(null);
    useGameStore.subscribe.mockReset();
    useGameStore.subscribe.mockImplementation(() => () => {});
    clearActiveGame.mockReset();
    ensureNativeEngine.mockReset();
    fetchAvatarArtUrl.mockReset();
    nativeAdapterInitialize.mockReset();
    saveActiveGame.mockReset();
    loadActiveGame.mockReset();
    loadActiveGame.mockReturnValue(null);
    gameStoreState.resumeNativeSolo.mockClear();
    gameStoreState.initGame.mockClear();
    gameStoreState.waitingFor = null;
    nativeAdapters.splice(0);
    wasmAdapters.splice(0);
    multiplayerDraftGetState.mockReset();
    multiplayerDraftGetState.mockReturnValue({ matchPairing: null });
    multiplayerGetState.mockReset();
    multiplayerGetState.mockReturnValue(multiplayerState);
    preferences.aiSeats = [{ difficulty: "Medium", deckId: "Random" }];
    preferences.cedhMode = false;
    preferences.aiBracketFilter = [];
    vi.mocked(buildLegalAiDeckCatalog).mockReset();
    vi.mocked(buildLegalAiDeckCatalog).mockResolvedValue({
      candidates: [aiCandidate("ai-deck", ["Mountain"], null)],
      allCandidates: [aiCandidate("ai-deck", ["Mountain"], null)],
    });
    gameStoreState.adapter = null;
    gameStoreState.gameId = null;
    gameStoreState.gameState = null;
    ensureNativeEngine.mockResolvedValue({ port: 9375 });
    fetchAvatarArtUrl.mockResolvedValue(null);
    nativeAdapterInitialize.mockResolvedValue(undefined);
  });

  afterEach(() => {
    cleanup();
    gameStoreState.adapter = null;
    gameStoreState.gameId = null;
    gameStoreState.gameState = null;
  });

  it.each(["local", "native", "fallback"] as const)("V4 %s binds imported player and configured AI once", async (route) => {
    preferences.nativeEngineEnabled = route !== "local";
    artIo.activeDeck.mockReturnValue(detectAndParseDeck("2 Island (AAA) 001"));
    const candidate = { ...aiCandidate("ai-deck", ["Mountain"], 3), deck: detectAndParseDeck("1 Mountain (BBB) 002") };
    vi.mocked(buildLegalAiDeckCatalog).mockResolvedValue({ candidates: [candidate], allCandidates: [candidate] });
    preferences.aiSeats = [{ difficulty: "Hard", deckId: "ai-deck" }, { difficulty: "Easy", deckId: "ai-deck" }];
    preferences.artOverrides = { Mountain: artPin("ccc") };
    const release = holdArt();
    if (route === "fallback") nativeAdapterInitialize.mockImplementationOnce(async () => {
      preferences.artOverrides = { Island: artPin("bbb"), Mountain: artPin("bbb") };
      throw new Error("native unavailable after preparation");
    });
    render(<GameProvider gameId="art-batch" mode="ai" playerCount={3}><div /></GameProvider>);
    await waitFor(() => expect(artIo.printings).toHaveBeenCalledTimes(3));
    preferences.artOverrides = { Island: artPin("bbb"), Mountain: artPin("bbb") };
    await act(async () => { release(); });
    await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledTimes(route === "fallback" ? 2 : 1));
    const payload = route === "local" ? submittedLocal() : {
      player: nativeAdapters[0].deck as SubmissionDeck,
      opponent: nativeAdapters[0].nativeAiOptions!.aiSeats[0].deck as SubmissionDeck,
      ai_decks: [nativeAdapters[0].nativeAiOptions!.aiSeats[1].deck as SubmissionDeck],
    };
    expect(payload.player.printings).toEqual([artRow("Island", "aaa", 2)]);
    expect(payload.opponent.printings).toEqual([artRow("Mountain", "ccc")]);
    expect(payload.ai_decks[0].printings).toEqual([artRow("Mountain", "ccc")]);
    expect(payload.opponent).toMatchObject({ bracket_tier: "upgraded" });
    if (route === "local") expect(submittedLocal().ai_difficulties).toEqual(["Hard", "Easy"]);
    else expect(nativeAdapters[0].nativeAiOptions!.aiSeats.map((seat) => seat.difficulty)).toEqual(["Hard", "Easy"]);
    if (route === "fallback") {
      expect(submittedLocal(1).player).toBe(payload.player);
      expect(submittedLocal(1).opponent).toBe(payload.opponent);
      expect(submittedLocal(1).ai_decks[0]).toBe(payload.ai_decks[0]);
      expect(buildLegalAiDeckCatalog).toHaveBeenCalledOnce();
      expect(artIo.printings).toHaveBeenCalledTimes(3);
    }
  });

  it("V4 WS fresh join binds its import before held preferences change", async () => {
    artIo.activeDeck.mockReturnValue(detectAndParseDeck("2 Island (AAA) 001"));
    const release = holdArt();
    render(<GameProvider gameId="ws-art" mode="online" joinCode="ABC"><div /></GameProvider>);
    await waitFor(() => expect(artIo.printings).toHaveBeenCalledOnce());
    preferences.artOverrides = { Island: artPin("bbb") };
    await act(async () => { release(); });
    await waitFor(() => expect(nativeAdapters).toHaveLength(1));
    expect((nativeAdapters[0].deck as SubmissionDeck).printings).toEqual([artRow("Island", "aaa", 2)]);
  });

  it("F3 WS keeps names, printing and bracket from one active deck", async () => {
    artIo.activeDeck.mockReturnValue(detectAndParseDeck("2 Island (AAA) 001"));
    localStorage.setItem("phase-deck:A", JSON.stringify({ bracket: 2 }));
    localStorage.setItem("phase-deck:B", JSON.stringify({ bracket: 4 }));
    localStorage.setItem("phase-active-deck", "A");
    const release = holdArt();
    const first = render(<GameProvider gameId="ws-bracket-A" mode="online" joinCode="ABC"><div /></GameProvider>);
    await waitFor(() => expect(artIo.printings).toHaveBeenCalledOnce());
    artIo.activeDeck.mockReturnValue(detectAndParseDeck("1 Mountain (BBB) 002"));
    localStorage.setItem("phase-active-deck", "B");
    await act(async () => { release(); });
    await waitFor(() => expect(nativeAdapters).toHaveLength(1));
    expect(nativeAdapters[0].deck).toMatchObject({
      main_deck: ["Island", "Island"], bracket_tier: "core", printings: [artRow("Island", "aaa", 2)],
    });
    first.unmount();
    render(<GameProvider gameId="ws-bracket-B" mode="online" joinCode="ABC"><div /></GameProvider>);
    await waitFor(() => expect(nativeAdapters).toHaveLength(2));
    expect(nativeAdapters[1].deck).toMatchObject({
      main_deck: ["Mountain"], bracket_tier: "optimized", printings: [artRow("Mountain", "bbb")],
    });
    localStorage.removeItem("phase-active-deck");
    localStorage.removeItem("phase-deck:A");
    localStorage.removeItem("phase-deck:B");
  });

  it.each(["supplied", "spectator"] as const)("V4 WS %s carries no owner selection", async (route) => {
    artIo.activeDeck.mockReturnValue(detectAndParseDeck("2 Island (AAA) 001"));
    render(<GameProvider gameId="ws-empty" mode={route === "spectator" ? "spectate" : "online"} joinCode="ABC"
      formatConfig={route === "supplied" ? { ...COMMANDER_FORMAT_CONFIG, format: "Dandan" } : undefined}><div /></GameProvider>);
    await waitFor(() => expect(nativeAdapters).toHaveLength(1));
    expect(nativeAdapters[0].deck).toMatchObject({ main_deck: [], sideboard: [] });
    expect(artIo.face).not.toHaveBeenCalled();
  });

  it.each(["ordinary", "native", "WS", "quick-session", "exact-stage"] as const)(
    "V4b %s preparation has a live handover and an unmount fence", async (family) => {
      preferences.nativeEngineEnabled = family === "native";
      preferences.artChain = [{ type: "oldest" }];
      const mount = () => {
        if (family === "quick-session" || family === "exact-stage") {
          seedSoloRun("run", "art-fence");
          if (family === "quick-session") sessionStorage.setItem("phase:draft-deck:art-fence", JSON.stringify(publishedPayload()));
        }
        return render(<GameProvider gameId="art-fence" mode={family === "WS" ? "online" : "ai"}
          joinCode={family === "WS" ? "ABC" : undefined}
          source={family === "quick-session" || family === "exact-stage" ? "draft" : undefined}
          draftId={family === "quick-session" || family === "exact-stage" ? "run" : undefined}><div /></GameProvider>);
      };
      for (const cancel of [false, true]) {
        gameStoreState.initGame.mockClear();
        nativeAdapters.splice(0);
        artIo.printings.mockClear();
        let release = holdArt();
        if (family === "native") {
          artIo.printings.mockResolvedValue(ART_CATALOG);
          ensureNativeEngine.mockClear();
          ensureNativeEngine.mockImplementationOnce(() => new Promise((resolve) => {
            release = () => resolve({ port: 9375 });
          }));
        }
        const mounted = mount();
        await waitFor(() => expect(family === "native" ? ensureNativeEngine : artIo.printings).toHaveBeenCalled());
        if (cancel) mounted.unmount();
        await act(async () => { release(); });
        if (cancel) {
          expect(gameStoreState.initGame).not.toHaveBeenCalled();
          expect(nativeAdapters).toHaveLength(0);
        } else {
          await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledOnce());
          mounted.unmount();
        }
        gameStoreState.adapter = null;
        gameStoreState.gameId = null;
      }
    },
  );

  it.each(["quick-session", "exact-stage", "Commander"] as const)(
    "V5 %s decorates only consumed memory and retries with a fresh snapshot", async (family) => {
      preferences.artChain = [{ type: "oldest" }];
      preferences.defaultSleeve = { pattern: "Panel", color: "#171e2a" };
      const payload = { ...publishedPayload(), ai_decks: family === "Commander" ? Array.from({ length: 5 }, () => ({ main_deck: ["Extra"], sideboard: [], commander: [] })) : [],
        ...(family === "Commander" ? { draft_set_codes: ["TST"], booster_pack_pool: ["Cube", "Cube"] } : {}) };
      const raw = JSON.stringify(payload);
      const run = seedSoloRun("run", "art-handoff");
      const runBefore = JSON.stringify(run);
      multiplayerDraftGetState.mockReturnValue({ matchPairing: {
        type: "Bot", matchId: "art-handoff", round: 1, localSeat: 0, botSeat: 1, botName: "Opponent",
        deckPayload: structuredClone(payload), matchConfig: { match_type: "Bo1" },
        binding: { podId: "pod", matchId: "art-handoff", round: 1, sessionKey: "session",
          lease: "lease", nonce: "nonce", revision: 1, matchAuthoritySeat: 0 },
      } });
      const pairingBefore = JSON.stringify(multiplayerDraftGetState());
      const key = "phase:draft-deck:art-handoff";
      if (family !== "exact-stage") sessionStorage.setItem(key, raw);
      preferences.artChain = [{ type: "set", setCode: "bbb", label: "B" }];
      const release = holdArt();
      gameStoreState.initGame.mockRejectedValueOnce(new Error("retry handoff"));
      const mount = () => render(<GameProvider gameId="art-handoff" mode="ai"
        source={family === "Commander" ? "multiplayer" : "draft"}
        draftId={family === "Commander" ? undefined : "run"} playerCount={family === "Commander" ? 7 : 2}><div /></GameProvider>);
      const first = mount();
      await waitFor(() => expect(artIo.printings).toHaveBeenCalled());
      preferences.artChain = [{ type: "set", setCode: "ccc", label: "C" }];
      preferences.defaultSleeve = { pattern: "Panel", color: "#213626" };
      await act(async () => { release(); });
      await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledOnce());
      expect(submittedLocal().player.printings).toEqual([artRow("Player", "bbb")]);
      expect(submittedLocal().player.sleeve).toEqual({ type: "Pattern", pattern: "Panel", color: "#171e2a" });
      expect(submittedLocal().opponent.sleeve).toBeUndefined();
      expect(submittedLocal().ai_decks.every((deck) => !deck.sleeve)).toBe(true);
      expect(submittedLocal().opponent.printings).toEqual([artRow("Opponent", "bbb")]);
      for (const deck of submittedLocal().ai_decks) expect(deck.printings).toEqual([artRow("Extra", "bbb")]);
      expect(submittedLocal().ai_decks).toHaveLength(family === "Commander" ? 5 : 0);
      expect(sessionStorage.getItem(key)).toBe(family === "exact-stage" ? null : raw);
      expect(JSON.stringify(run)).toBe(runBefore);
      expect(JSON.stringify(multiplayerDraftGetState())).toBe(pairingBefore);
      first.unmount();
      gameStoreState.adapter = null;
      gameStoreState.gameId = null;
      mount();
      await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledTimes(2));
      expect(submittedLocal(1).player.printings).toEqual([artRow("Player", "ccc")]);
      expect(submittedLocal(1).player.sleeve).toEqual({ type: "Pattern", pattern: "Panel", color: "#213626" });
      expect(submittedLocal(1).opponent.printings).toEqual([artRow("Opponent", "ccc")]);
      for (const deck of submittedLocal(1).ai_decks) expect(deck.printings).toEqual([artRow("Extra", "ccc")]);
      if (family === "Commander") expect(submittedLocal(1)).toMatchObject({ draft_set_codes: ["TST"], booster_pack_pool: ["Cube", "Cube"] });
      expect(gameStoreState.initGame.mock.calls[1][7]).toBe(family === "Commander" ? "best-effort" : "strict");
    },
  );

  it("V5 rejects invalid publication before art, restores without selection, and admits its valid sibling", async () => {
    preferences.artChain = [{ type: "oldest" }];
    seedSoloRun("run", "art-authority");
    const key = "phase:draft-deck:art-authority";
    sessionStorage.setItem(key, JSON.stringify({ ...publishedPayload(), printings: [] }));
    const onNoDeck = vi.fn();
    const mount = () => render(<GameProvider gameId="art-authority" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    const invalid = mount();
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith(UNAVAILABLE));
    expect(artIo.face).not.toHaveBeenCalled();
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    invalid.unmount();
    loadGameStrict.mockResolvedValueOnce({ players: [{}, {}] } as never);
    const restored = mount();
    await waitFor(() => expect(gameStoreState.resumeGame).toHaveBeenCalledOnce());
    expect(artIo.face).not.toHaveBeenCalled();
    restored.unmount();
    sessionStorage.setItem(key, JSON.stringify(publishedPayload()));
    mount();
    await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledOnce());
    expect(submittedLocal().player.printings).toEqual([artRow("Player", "aaa")]);
  });

  it.each([
    ["original", ["Cube A", "Cube A", "Undealt sentinel"]],
    ["upgraded legacy Cube", []],
    ["ordinary legacy run", undefined],
  ])("recovers the %s durable booster source after the handoff is gone", async (_label, pool) => {
    const playerDeck = ["Drafted player card"];
    const opponentDeck = ["Drafted opponent card"];
    loadDraftRun.mockResolvedValue({
      format: "run", results: [], usedBotSeats: [1], playerDeck, opponentDeck,
      booster_pack_pool: pool,
      activeMatch: {
        draftId: "cube-run", gameId: "recovered-cube", format: "run",
        resultCountAtLaunch: 0, botSeat: 1, opponentDeck,
      },
    });
    inspectActiveQuickDraftLifecycle.mockResolvedValue({ id: "cube-run", setCode: pool === undefined ? "TST" : "custom-cube" });
    render(<GameProvider gameId="recovered-cube" mode="ai" source="draft" draftId="cube-run"><div /></GameProvider>);
    await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledOnce());
    expect(getSharedAdapter).toHaveBeenCalled();
    expect(gameStoreState.initGame.mock.calls[0][2]).toMatchObject({
      player: { main_deck: playerDeck }, opponent: { main_deck: opponentDeck },
      booster_pack_pool: pool,
    });
    expect(loadDraftRun).toHaveBeenCalledWith("cube-run");
    expect(ensureNativeEngine).not.toHaveBeenCalled();
  });

  it("retains exact solo handoff bytes and engine reason until a playable retry", async () => {
    const key = "phase:draft-deck:ante-game";
    seedSoloRun("ante-run", "ante-game", { playerDeck: ["Contract from Below"] });
    const raw = '{ "player": {"main_deck":["Contract from Below"],"sideboard":[],"commander":[]}, "opponent": {"main_deck":["Opponent"],"sideboard":[],"commander":[]}, "ai_decks":[] }';
    sessionStorage.setItem(key, raw);
    const reason = "Contract from Below is not legal without ante";
    gameStoreState.initGame.mockRejectedValueOnce(new Error(reason));
    const onNoDeck = vi.fn();
    const first = render(<GameProvider gameId="ante-game" mode="ai" source="draft" draftId="ante-run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith(reason));
    expect(gameStoreState.initGame).toHaveBeenCalledOnce();
    expect(sessionStorage.getItem(key)).toBe(raw);
    first.unmount();

    render(<GameProvider gameId="ante-game" mode="ai" source="draft" draftId="ante-run"><div /></GameProvider>);
    await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(sessionStorage.getItem(key)).toBeNull());
    const controllers = vi.mocked(createGameLoopController).mock.results;
    expect(controllers[controllers.length - 1]?.value.start).toHaveBeenCalled();
  });

  it("waits for initial durability before starting and consuming a raw draft handoff", async () => {
    const key = "phase:draft-deck:durable-raw";
    seedSoloRun("run", "durable-raw");
    const raw = JSON.stringify(publishedPayload());
    sessionStorage.setItem(key, raw);
    let finish!: () => void;
    gameStoreState.initGame.mockImplementationOnce(() => new Promise<string>((resolve) => { finish = () => resolve("installed"); }));
    render(<GameProvider gameId="durable-raw" mode="ai" source="draft" draftId="run"><div /></GameProvider>);
    await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledOnce());
    expect(gameStoreState.initGame.mock.calls[0][7]).toBe("strict");
    expect(createGameLoopController).not.toHaveBeenCalled();
    expect(sessionStorage.getItem(key)).toBe(raw);
    finish();
    await waitFor(() => expect(sessionStorage.getItem(key)).toBeNull());
    const controllers = vi.mocked(createGameLoopController).mock.results;
    expect(controllers[controllers.length - 1]?.value.start).toHaveBeenCalled();
  });

  it("reports initial write failure, keeps raw handoff, and retries the same game", async () => {
    const key = "phase:draft-deck:write-retry";
    seedSoloRun("run", "write-retry");
    const raw = JSON.stringify(publishedPayload());
    sessionStorage.setItem(key, raw);
    const reason = "IndexedDB initial write failed";
    gameStoreState.initGame.mockRejectedValueOnce(new Error(reason));
    const onNoDeck = vi.fn();
    const first = render(<GameProvider gameId="write-retry" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith(reason));
    expect(gameStoreState.initGame.mock.calls[0][7]).toBe("strict");
    expect(createGameLoopController).not.toHaveBeenCalled();
    expect(sessionStorage.getItem(key)).toBe(raw);
    first.unmount();
    render(<GameProvider gameId="write-retry" mode="ai" source="draft" draftId="run"><div /></GameProvider>);
    await waitFor(() => expect(sessionStorage.getItem(key)).toBeNull());
    expect(gameStoreState.initGame).toHaveBeenCalledTimes(2);
    expect(gameStoreState.initGame.mock.calls[1][7]).toBe("strict");
  });

  it("waits for strict durability in the run-only fallback and retries a failed write", async () => {
    seedSoloRun("run", "stage-write");
    let rejectWrite!: (error: Error) => void;
    gameStoreState.initGame.mockImplementationOnce(() => new Promise<string>((_resolve, reject) => { rejectWrite = reject; }));
    const onNoDeck = vi.fn();
    const first = render(<GameProvider gameId="stage-write" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledOnce());
    expect(gameStoreState.initGame.mock.calls[0][7]).toBe("strict");
    expect(createGameLoopController).not.toHaveBeenCalled();
    rejectWrite(new Error("IndexedDB stage write failed"));
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith("IndexedDB stage write failed"));
    expect(createGameLoopController).not.toHaveBeenCalled();
    first.unmount();
    render(<GameProvider gameId="stage-write" mode="ai" source="draft" draftId="run"><div /></GameProvider>);
    await waitFor(() => expect(createGameLoopController).toHaveBeenCalledOnce());
    expect(gameStoreState.initGame).toHaveBeenCalledTimes(2);
    expect(gameStoreState.initGame.mock.calls[1][7]).toBe("strict");
  });

  it("does not replay a retained raw handoff after End Run removes its authority", async () => {
    const key = "phase:draft-deck:ended-game";
    const raw = JSON.stringify(publishedPayload());
    seedSoloRun("ended-run", "ended-game");
    sessionStorage.setItem(key, raw);
    gameStoreState.initGame.mockRejectedValueOnce(new Error("exact engine error"));
    const firstError = vi.fn();
    const first = render(<GameProvider gameId="ended-game" mode="ai" source="draft" draftId="ended-run" onNoDeck={firstError}><div /></GameProvider>);
    await waitFor(() => expect(firstError).toHaveBeenCalledWith("exact engine error"));
    expect(gameStoreState.initGame).toHaveBeenCalledOnce();
    expect(sessionStorage.getItem(key)).toBe(raw);
    first.unmount();

    inspectActiveQuickDraftLifecycle.mockResolvedValue(null);
    loadDraftRun.mockResolvedValue(null);
    const afterEndRun = vi.fn();
    render(<GameProvider gameId="ended-game" mode="ai" source="draft" draftId="ended-run" onNoDeck={afterEndRun}><div /></GameProvider>);
    await waitFor(() => expect(afterEndRun).toHaveBeenCalledWith(UNAVAILABLE));
    expect(gameStoreState.initGame).toHaveBeenCalledOnce();
    expect(vi.mocked(createGameLoopController)).not.toHaveBeenCalled();
    expect(sessionStorage.getItem(key)).toBe(raw);
  });

  it.each([false, true])("restores a progressed solo snapshot with raw handoff=%s", async (withRaw) => {
    const savedState = { players: [{}, {}], turn: 7 } as never;
    const key = "phase:draft-deck:progressed";
    seedSoloRun("run", "progressed", { phase: "launching", currentGameId: "old-game" });
    if (withRaw) sessionStorage.setItem(key, JSON.stringify(publishedPayload()));
    loadGameStrict.mockResolvedValue(savedState);
    const first = render(<GameProvider gameId="progressed" mode="ai" source="draft" draftId="run"><div /></GameProvider>);
    await waitFor(() => expect(gameStoreState.resumeGame).toHaveBeenCalledWith("progressed", expect.anything(), savedState, expect.anything()));
    const controllers = vi.mocked(createGameLoopController).mock.results;
    expect(controllers[controllers.length - 1]?.value.start).toHaveBeenCalled();
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    expect(sessionStorage.getItem(key)).toBeNull();
    first.unmount();
    render(<GameProvider gameId="progressed" mode="ai" source="draft" draftId="run"><div /></GameProvider>);
    await waitFor(() => expect(gameStoreState.resumeGame).toHaveBeenCalledTimes(2));
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
  });

  it.each([false, true])("requires a live run before solo saved restore with raw handoff=%s", async (withRaw) => {
    const savedState = { players: [{}, {}], turn: 7 } as never;
    const key = "phase:draft-deck:ended-saved";
    if (withRaw) sessionStorage.setItem(key, JSON.stringify(publishedPayload()));
    loadGameStrict.mockResolvedValueOnce(savedState);
    const onNoDeck = vi.fn();
    render(<GameProvider gameId="ended-saved" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith(UNAVAILABLE));
    expect(loadGameStrict).toHaveBeenCalledWith("ended-saved");
    expect(gameStoreState.resumeGame).not.toHaveBeenCalled();
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    expect(clearGameStrict).not.toHaveBeenCalled();
    expect(sessionStorage.getItem(key)).toBe(withRaw ? JSON.stringify(publishedPayload()) : null);
  });

  it.each([false, true].flatMap((withRaw) =>
    ["metadata ID", "draft ID", "game ID", "resolved stage", "Cube source"].map((change) => [withRaw, change] as const),
  ))("rejects mismatched solo saved authority with raw handoff=%s and %s", async (withRaw, change) => {
    const run = seedSoloRun("run", "saved-authority");
    if (change === "metadata ID") inspectActiveQuickDraftLifecycle.mockResolvedValue({ id: "other", setCode: "TST" });
    if (change === "draft ID") loadDraftRun.mockResolvedValue({ ...run, activeMatch: { ...run.activeMatch, draftId: "other" } });
    if (change === "game ID") loadDraftRun.mockResolvedValue({ ...run, activeMatch: { ...run.activeMatch, gameId: "different" } });
    if (change === "resolved stage") loadDraftRun.mockResolvedValue({ ...run, results: [{ gameId: "saved-authority", result: "win" }] });
    if (change === "Cube source") inspectActiveQuickDraftLifecycle.mockResolvedValue({ id: "run", setCode: "custom-cube" });
    const raw = JSON.stringify(publishedPayload());
    if (withRaw) sessionStorage.setItem("phase:draft-deck:saved-authority", raw);
    loadGameStrict.mockResolvedValueOnce({ players: [{}, {}] } as never);
    const onNoDeck = vi.fn();
    render(<GameProvider gameId="saved-authority" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith(UNAVAILABLE));
    expect(loadGameStrict).toHaveBeenCalledWith("saved-authority");
    expect(gameStoreState.resumeGame).not.toHaveBeenCalled();
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    expect(clearGameStrict).not.toHaveBeenCalled();
    expect(sessionStorage.getItem("phase:draft-deck:saved-authority")).toBe(withRaw ? raw : null);
  });

  it('uses exact raw handoff and engine error when snapshot is missing', async () => {
    seedSoloRun("run", "raw-retry");
    const raw = JSON.stringify(publishedPayload());
    sessionStorage.setItem("phase:draft-deck:raw-retry", raw);
    const reason = "Exact engine ante error";
    gameStoreState.initGame.mockRejectedValueOnce(new Error(reason));
    const onNoDeck = vi.fn();
    render(<GameProvider gameId="raw-retry" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith(reason));
    expect(gameStoreState.initGame.mock.calls[0][2]).toEqual(publishedPayload());
    expect(sessionStorage.getItem("phase:draft-deck:raw-retry")).toBe(raw);
  });

  it.each([false, true])("stops solo startup on a strict read error with raw handoff=%s", async (withRaw) => {
    const gameId = withRaw ? "raw-read-error" : "staged-read-error";
    seedSoloRun("run", gameId);
    const raw = JSON.stringify(publishedPayload());
    if (withRaw) sessionStorage.setItem(`phase:draft-deck:${gameId}`, raw);
    const readError = new Error("saved game read failed");
    loadGameStrict.mockRejectedValueOnce(readError);
    const onNoDeck = vi.fn();
    const first = render(<GameProvider gameId={gameId} mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith(readError.message));
    expect(loadGameStrict).toHaveBeenCalledWith(gameId);
    expect(loadDraftRun).not.toHaveBeenCalled();
    expect(gameStoreState.resumeGame).not.toHaveBeenCalled();
    expect(clearGameStrict).not.toHaveBeenCalled();
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    expect(createGameLoopController).not.toHaveBeenCalled();
    expect(sessionStorage.getItem(`phase:draft-deck:${gameId}`)).toBe(withRaw ? raw : null);
    first.unmount();

    const savedState = { players: [{}, {}], turn: 12 } as never;
    loadGameStrict.mockResolvedValueOnce(savedState);
    const restored = render(<GameProvider gameId={gameId} mode="ai" source="draft" draftId="run"><div /></GameProvider>);
    await waitFor(() => expect(gameStoreState.resumeGame).toHaveBeenCalledWith(gameId, expect.anything(), savedState, expect.anything()));
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    restored.unmount();

    loadGameStrict.mockResolvedValueOnce(null);
    render(<GameProvider gameId={gameId} mode="ai" source="draft" draftId="run"><div /></GameProvider>);
    await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledOnce());
    expect(gameStoreState.initGame.mock.calls[0][2]).toMatchObject(publishedPayload());
  });

  it("does not report a deferred strict read rejection after unmount", async () => {
    seedSoloRun("run", "late-read-error");
    let rejectRead!: (error: Error) => void;
    loadGameStrict.mockReturnValueOnce(new Promise((_resolve, reject) => { rejectRead = reject; }));
    const onNoDeck = vi.fn();
    const mounted = render(<GameProvider gameId="late-read-error" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(loadGameStrict).toHaveBeenCalledWith("late-read-error"));
    mounted.unmount();
    await act(async () => { rejectRead(new Error("read failed after unmount")); });
    expect(onNoDeck).not.toHaveBeenCalled();
    expect(loadDraftRun).not.toHaveBeenCalled();
    expect(gameStoreState.resumeGame).not.toHaveBeenCalled();
    expect(clearGameStrict).not.toHaveBeenCalled();
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
  });

  it("does not restore after a deferred saved run authority read resolves post-unmount", async () => {
    const run = seedSoloRun("run", "authority-delayed");
    loadGameStrict.mockResolvedValueOnce({ players: [{}, {}] } as never);
    let resolveRun!: (value: typeof run) => void;
    loadDraftRun.mockReturnValueOnce(new Promise((resolve) => { resolveRun = resolve; }));
    const onNoDeck = vi.fn();
    const mounted = render(<GameProvider gameId="authority-delayed" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(loadDraftRun).toHaveBeenCalledWith("run"));
    mounted.unmount();
    await act(async () => { resolveRun(run); });
    expect(gameStoreState.resumeGame).not.toHaveBeenCalled();
    expect(createGameLoopController).not.toHaveBeenCalled();
    expect(onNoDeck).not.toHaveBeenCalled();
  });

  it("restores a saved snapshot again when raw handoff removal fails", async () => {
    seedSoloRun("run", "retry-removal");
    const key = "phase:draft-deck:retry-removal";
    const raw = JSON.stringify(publishedPayload());
    sessionStorage.setItem(key, raw);
    const savedState = { players: [{}, {}], turn: 11 } as never;
    loadGameStrict.mockResolvedValue(savedState);
    const originalRemove = sessionStorage.removeItem.bind(sessionStorage);
    const removal = vi.spyOn(sessionStorage, "removeItem").mockImplementation((item) => {
      if (item === key) throw new Error("storage removal failed");
      return originalRemove(item);
    });
    const onNoDeck = vi.fn();
    try {
      const first = render(<GameProvider gameId="retry-removal" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
      await waitFor(() => expect(gameStoreState.resumeGame).toHaveBeenCalledOnce());
      expect(sessionStorage.getItem(key)).toBe(raw);
      expect(onNoDeck).not.toHaveBeenCalled();
      first.unmount();
      removal.mockRestore();
      render(<GameProvider gameId="retry-removal" mode="ai" source="draft" draftId="run"><div /></GameProvider>);
      await waitFor(() => expect(gameStoreState.resumeGame).toHaveBeenCalledTimes(2));
      expect(gameStoreState.initGame).not.toHaveBeenCalled();
    } finally {
      removal.mockRestore();
    }
  });

  it("keeps replacement handoff bytes written while a saved solo game restores", async () => {
    seedSoloRun("run", "saved-replaced");
    const key = "phase:draft-deck:saved-replaced";
    const oldRaw = JSON.stringify(publishedPayload(["Old"]));
    const replacement = JSON.stringify(publishedPayload(["Replacement"]));
    sessionStorage.setItem(key, oldRaw);
    loadGameStrict.mockResolvedValueOnce({ players: [{}, {}] } as never);
    let finishRestore!: () => void;
    gameStoreState.resumeGame.mockImplementationOnce(() => new Promise<"installed">((resolve) => {
      finishRestore = () => resolve("installed");
    }));
    render(<GameProvider gameId="saved-replaced" mode="ai" source="draft" draftId="run"><div /></GameProvider>);
    await waitFor(() => expect(gameStoreState.resumeGame).toHaveBeenCalledOnce());
    expect(sessionStorage.getItem(key)).toBe(oldRaw);
    sessionStorage.setItem(key, replacement);
    finishRestore();
    await waitFor(() => expect(createGameLoopController).toHaveBeenCalledOnce());
    expect(sessionStorage.getItem(key)).toBe(replacement);
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
  });

  it("does not restore after a deferred solo saved load resolves post-unmount", async () => {
    seedSoloRun("run", "delayed");
    let resolveLoad!: (state: never) => void;
    loadGameStrict.mockReturnValueOnce(new Promise((resolve) => { resolveLoad = resolve; }));
    const onNoDeck = vi.fn();
    const mounted = render(<GameProvider gameId="delayed" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(loadGameStrict).toHaveBeenCalledWith("delayed"));
    mounted.unmount();
    await act(async () => { resolveLoad({ players: [{}, {}] } as never); });
    expect(loadDraftRun).not.toHaveBeenCalled();
    expect(gameStoreState.resumeGame).not.toHaveBeenCalled();
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    expect(onNoDeck).not.toHaveBeenCalled();
  });

  it("does not initialize a staged fallback after its run read resolves post-unmount", async () => {
    const run = seedSoloRun("run", "staged-delayed");
    let resolveRun!: (value: typeof run) => void;
    loadDraftRun.mockReturnValueOnce(new Promise((resolve) => { resolveRun = resolve; }));
    const onNoDeck = vi.fn();
    const mounted = render(<GameProvider gameId="staged-delayed" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(loadDraftRun).toHaveBeenCalledWith("run"));
    mounted.unmount();
    await act(async () => { resolveRun(run); });
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    expect(createGameLoopController).not.toHaveBeenCalled();
    expect(onNoDeck).not.toHaveBeenCalled();
  });

  it.each(["raw", "durable"])("uses the unresolved run despite stale metadata on the %s path", async (path) => {
    seedSoloRun("stale-run", "current-game", { phase: "launching", currentGameId: "prior-game" });
    if (path === "raw") sessionStorage.setItem("phase:draft-deck:current-game", JSON.stringify(publishedPayload()));
    render(<GameProvider gameId="current-game" mode="ai" source="draft" draftId="stale-run"><div /></GameProvider>);
    await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledOnce());
    expect(gameStoreState.initGame.mock.calls[0][2]).toMatchObject(publishedPayload());
  });

  it("rejects a wrong active draft ID even when the run and payload match", async () => {
    seedSoloRun("run", "game");
    inspectActiveQuickDraftLifecycle.mockResolvedValue({ id: "other-run", setCode: "TST" });
    const raw = JSON.stringify(publishedPayload());
    sessionStorage.setItem("phase:draft-deck:game", raw);
    const onNoDeck = vi.fn();
    render(<GameProvider gameId="game" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith(UNAVAILABLE));
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    expect(sessionStorage.getItem("phase:draft-deck:game")).toBe(raw);
  });

  it.each(["draft ID", "game ID", "resolved stage"])("rejects raw handoff with wrong %s authority", async (change) => {
    const run = seedSoloRun("run", "game");
    if (change === "draft ID") loadDraftRun.mockResolvedValue({ ...run, activeMatch: { ...run.activeMatch, draftId: "other" } });
    if (change === "game ID") loadDraftRun.mockResolvedValue({ ...run, activeMatch: { ...run.activeMatch, gameId: "other" } });
    if (change === "resolved stage") loadDraftRun.mockResolvedValue({ ...run, results: [{ gameId: "game", result: "win" }] });
    const raw = JSON.stringify(publishedPayload());
    sessionStorage.setItem("phase:draft-deck:game", raw);
    const onNoDeck = vi.fn();
    render(<GameProvider gameId="game" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith(UNAVAILABLE));
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    expect(sessionStorage.getItem("phase:draft-deck:game")).toBe(raw);
  });

  it("requires a Cube source array for a raw handoff and preserves duplicate order", async () => {
    seedSoloRun("cube", "cube-game", { setCode: "custom-cube" });
    const key = "phase:draft-deck:cube-game";
    const raw = JSON.stringify(publishedPayload());
    sessionStorage.setItem(key, raw);
    const onNoDeck = vi.fn();
    const first = render(<GameProvider gameId="cube-game" mode="ai" source="draft" draftId="cube" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith(UNAVAILABLE));
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    expect(sessionStorage.getItem(key)).toBe(raw);
    first.unmount();

    const pool = ["Cube A", "Cube A", "Cube B"];
    seedSoloRun("cube", "cube-game", { setCode: "custom-cube", pool });
    sessionStorage.setItem(key, JSON.stringify(publishedPayload(["Player"], ["Opponent"], pool)));
    render(<GameProvider gameId="cube-game" mode="ai" source="draft" draftId="cube"><div /></GameProvider>);
    await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledOnce());
    expect(gameStoreState.initGame.mock.calls[0][2]).toMatchObject({ booster_pack_pool: pool });
  });

  it("rejects a raw Cube source whose duplicates or order differ from the run", async () => {
    const pool = ["Cube A", "Cube A", "Cube B"];
    seedSoloRun("cube", "cube-game", { setCode: "custom-cube", pool });
    const key = "phase:draft-deck:cube-game";
    const raw = JSON.stringify(publishedPayload(["Player"], ["Opponent"], ["Cube A", "Cube B", "Cube A"]));
    sessionStorage.setItem(key, raw);
    const onNoDeck = vi.fn();
    render(<GameProvider gameId="cube-game" mode="ai" source="draft" draftId="cube" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith(UNAVAILABLE));
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    expect(sessionStorage.getItem(key)).toBe(raw);
  });

  // CR 702.139a: the Quick Draft publisher always writes the seat's companion
  // key (empty when none); the exact-run consumer must accept it, check it
  // against the stored run, and carry it through reconstruction.
  it.each([
    ["no companion", undefined],
    ["a companion", "Gyruda, Doom of Depths"],
  ])("launches the real published Quick Draft payload with %s", async (_label, companion) => {
    const run = seedSoloRun("run", "game", { companion });
    const { matchPayload } = await import("../../stores/draftStore");
    sessionStorage.setItem("phase:draft-deck:game", JSON.stringify(matchPayload(run as never)));
    const onNoDeck = vi.fn();
    render(<GameProvider gameId="game" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledOnce());
    expect(onNoDeck).not.toHaveBeenCalled();
    expect((gameStoreState.initGame.mock.calls[0][2] as { player: { companion?: string[] } }).player.companion)
      .toEqual(companion ? [companion] : []);
  });

  it.each([
    ["a missing key for a stored companion", ["Gyruda, Doom of Depths"], undefined, "Gyruda, Doom of Depths"],
    ["a different companion", ["Gyruda, Doom of Depths"], ["Lurrus of the Dream-Den"], undefined],
    ["a companion the run never designated", ["Gyruda, Doom of Depths"], ["Gyruda, Doom of Depths"], undefined],
  ] as const)("rejects a published payload with %s", async (_label, _stored, published, stored) => {
    seedSoloRun("run", "game", { companion: stored });
    sessionStorage.setItem(
      "phase:draft-deck:game",
      JSON.stringify(publishedPayload(["Player"], ["Opponent"], undefined, published as string[] | undefined)),
    );
    const onNoDeck = vi.fn();
    render(<GameProvider gameId="game" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith(UNAVAILABLE));
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
  });

  it.each([undefined, "Gyruda, Doom of Depths"])(
    "carries the stored companion (%s) through reconstruction when the handoff key is absent", async (companion) => {
      seedSoloRun("run", "game", { companion });
      render(<GameProvider gameId="game" mode="ai" source="draft" draftId="run"><div /></GameProvider>);
      await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledOnce());
      expect((gameStoreState.initGame.mock.calls[0][2] as { player: { companion?: string[] } }).player.companion)
        .toEqual(companion ? [companion] : []);
    });

  it("accepts a published null booster source on an ordinary run", async () => {
    seedSoloRun("run", "game", { pool: null });
    sessionStorage.setItem("phase:draft-deck:game", JSON.stringify(publishedPayload(["Player"], ["Opponent"], null)));
    render(<GameProvider gameId="game" mode="ai" source="draft" draftId="run"><div /></GameProvider>);
    await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledOnce());
    expect(gameStoreState.initGame.mock.calls[0][2]).toMatchObject({ booster_pack_pool: null });
  });

  const invalidPayloads: Array<[string, (payload: ReturnType<typeof publishedPayload>) => unknown]> = [
    ["player main deck", (p) => ({ ...p, player: { ...p.player, main_deck: ["Other"] } })],
    ["opponent main deck", (p) => ({ ...p, opponent: { ...p.opponent, main_deck: ["Other"] } })],
    ["player sideboard", (p) => ({ ...p, player: { ...p.player, sideboard: ["Other"] } })],
    ["opponent sideboard", (p) => ({ ...p, opponent: { ...p.opponent, sideboard: ["Other"] } })],
    ["player commander", (p) => ({ ...p, player: { ...p.player, commander: ["Other"] } })],
    ["opponent commander", (p) => ({ ...p, opponent: { ...p.opponent, commander: ["Other"] } })],
    ["AI decks", (p) => ({ ...p, ai_decks: [{ main_deck: ["Other"] }] })],
    ["missing player", (p) => ({ opponent: p.opponent, ai_decks: [] })],
    ["non-array AI decks", (p) => ({ ...p, ai_decks: {} })],
    ["top-level engine field", (p) => ({ ...p, draft_set_codes: ["TST"] })],
    ["nested engine field", (p) => ({ ...p, player: { ...p.player, companion: ["Other"] } })],
    ["extra booster source", (p) => ({ ...p, booster_pack_pool: ["Other"] })],
  ];
  it.each(invalidPayloads)("rejects a raw handoff with mismatched %s", async (_label, mutate) => {
    seedSoloRun("run", "game");
    const raw = JSON.stringify(mutate(publishedPayload()));
    sessionStorage.setItem("phase:draft-deck:game", raw);
    const onNoDeck = vi.fn();
    render(<GameProvider gameId="game" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith(UNAVAILABLE));
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    expect(sessionStorage.getItem("phase:draft-deck:game")).toBe(raw);
  });

  it.each(["lifecycle", "run"].flatMap((read) =>
    ["raw", "fallback", "saved"].map((entry) => ({ read, entry })),
  ))("preserves $read authority read errors through $entry and retries the same game", async ({ read, entry }) => {
    seedSoloRun("run", "game");
    const key = "phase:draft-deck:game";
    const raw = JSON.stringify(publishedPayload());
    if (entry !== "fallback") sessionStorage.setItem(key, raw);
    const savedState = { players: [{}, {}], turn: 7 } as never;
    if (entry === "saved") loadGameStrict.mockResolvedValue(savedState);
    const reader = read === "run" ? loadDraftRun : inspectActiveQuickDraftLifecycle;
    reader.mockRejectedValueOnce(new Error(`${read} read unavailable`));
    const onNoDeck = vi.fn();
    const first = render(<GameProvider gameId="game" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith(`${read} read unavailable`));
    expect(reader).toHaveBeenCalledWith(read === "run" ? "run" : "inspect");
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    expect(gameStoreState.resumeGame).not.toHaveBeenCalled();
    expect(clearGameStrict).not.toHaveBeenCalled();
    expect(sessionStorage.getItem(key)).toBe(entry === "fallback" ? null : raw);
    first.unmount();

    render(<GameProvider gameId="game" mode="ai" source="draft" draftId="run"><div /></GameProvider>);
    if (entry === "saved") {
      await waitFor(() => expect(gameStoreState.resumeGame).toHaveBeenCalledWith("game", expect.anything(), savedState, expect.anything()));
    } else {
      await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledOnce());
    }
    await waitFor(() => expect(sessionStorage.getItem(key)).toBeNull());
    const controllers = vi.mocked(createGameLoopController).mock.results;
    expect(controllers[controllers.length - 1]?.value.start).toHaveBeenCalled();
  });

  it.each([
    { lastOpponentSeat: 4 }, { lastOpponentSeat: null },
    { draft_set_codes: null }, { draft_set_codes: "TST" }, { draft_set_codes: [7] },
  ])("rejects malformed durable authority %j and accepts its coherent sibling", async (fields) => {
    const run = seedSoloRun("run", "game");
    loadDraftRun.mockResolvedValue({ ...run, usedBotSeats: [1, 4], ...fields });
    const onNoDeck = vi.fn();
    const first = render(<GameProvider gameId="game" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith(UNAVAILABLE));
    expect(loadDraftRun).toHaveBeenCalledWith("run");
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    first.unmount();
    loadDraftRun.mockResolvedValue({ ...run, lastOpponentSeat: 1, draft_set_codes: [] });
    render(<GameProvider gameId="game" mode="ai" source="draft" draftId="run"><div /></GameProvider>);
    await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledOnce());
  });

  it("refuses malformed solo handoff without consuming it or loading an unrelated deck", async () => {
    const key = "phase:draft-deck:bad-json";
    sessionStorage.setItem(key, "{broken");
    const onNoDeck = vi.fn();
    render(<GameProvider gameId="bad-json" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith(expect.stringContaining("JSON")));
    expect(sessionStorage.getItem(key)).toBe("{broken");
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
  });

  it("reports a failed handoff read without starting an unrelated deck", async () => {
    const originalGetItem = sessionStorage.getItem.bind(sessionStorage);
    const read = vi.spyOn(sessionStorage, "getItem").mockImplementation((key) => {
      if (key === "phase:draft-deck:unreadable") throw new Error("session read failed");
      return originalGetItem(key);
    });
    const onNoDeck = vi.fn();
    render(<GameProvider gameId="unreadable" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith("session read failed"));
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    read.mockRestore();
  });

  it("restores a saved solo draft when reading its optional handoff throws", async () => {
    seedSoloRun("run", "saved-unreadable");
    const savedState = { players: [{}, {}], turn: 12 } as never;
    loadGameStrict.mockResolvedValueOnce(savedState);
    const key = "phase:draft-deck:saved-unreadable";
    const originalGetItem = sessionStorage.getItem.bind(sessionStorage);
    const read = vi.spyOn(sessionStorage, "getItem").mockImplementation((item) => {
      if (item === key) throw new Error("session read failed");
      return originalGetItem(item);
    });
    const onNoDeck = vi.fn();
    try {
      render(<GameProvider gameId="saved-unreadable" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
      await waitFor(() => expect(gameStoreState.resumeGame).toHaveBeenCalledWith("saved-unreadable", expect.anything(), savedState, expect.anything()));
      await waitFor(() => expect(createGameLoopController).toHaveBeenCalledOnce());
      expect(vi.mocked(createGameLoopController).mock.results[0]?.value.start).toHaveBeenCalled();
      expect(loadGameStrict).toHaveBeenCalledWith("saved-unreadable");
      expect(read).toHaveBeenCalledWith(key);
      expect(gameStoreState.initGame).not.toHaveBeenCalled();
      expect(clearGameStrict).not.toHaveBeenCalled();
      expect(onNoDeck).not.toHaveBeenCalled();
    } finally {
      read.mockRestore();
    }
  });

  it("retains a handoff when controller start throws", async () => {
    const key = "phase:draft-deck:controller-failure";
    seedSoloRun("run", "controller-failure");
    const raw = JSON.stringify(publishedPayload());
    sessionStorage.setItem(key, raw);
    vi.mocked(createGameLoopController).mockImplementationOnce(() => ({
      start: vi.fn(() => { throw new Error("controller failed"); }),
      stop: vi.fn(), dispose: vi.fn(),
    } as unknown as ReturnType<typeof createGameLoopController>));
    const onNoDeck = vi.fn();
    render(<GameProvider gameId="controller-failure" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith("controller failed"));
    expect(gameStoreState.initGame).toHaveBeenCalledOnce();
    expect(sessionStorage.getItem(key)).toBe(raw);
  });

  it.each(["consume read", "consume removal"])("keeps a playable draft started when the %s throws", async (failure) => {
    const key = `phase:draft-deck:${failure}`;
    seedSoloRun("run", failure);
    const raw = JSON.stringify(publishedPayload());
    sessionStorage.setItem(key, raw);
    const originalGetItem = sessionStorage.getItem.bind(sessionStorage);
    const read = vi.spyOn(sessionStorage, "getItem").mockImplementation((item) => {
      if (failure === "consume read" && item === key && gameStoreState.initGame.mock.calls.length > 0) {
        throw new Error("consume read failed");
      }
      return originalGetItem(item);
    });
    const removal = vi.spyOn(sessionStorage, "removeItem").mockImplementation(() => {
      if (failure === "consume removal") throw new Error("consume removal failed");
    });
    const onNoDeck = vi.fn();
    render(<GameProvider gameId={failure} mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => {
      const controllers = vi.mocked(createGameLoopController).mock.results;
      expect(controllers[controllers.length - 1]?.value.start).toHaveBeenCalled();
    });
    expect(gameStoreState.initGame).toHaveBeenCalledOnce();
    expect(onNoDeck).not.toHaveBeenCalled();
    expect(originalGetItem(key)).toBe(raw);
    read.mockRestore();
    removal.mockRestore();
  });

  it.each([
    { label: "ordinary local", source: undefined, mode: "local" as const },
    { label: "Commander", source: "multiplayer" as const, mode: "ai" as const },
  ])("restores a saved $label game when handoff storage cannot be read", async ({ source, mode }) => {
    const savedState = { players: [{}, {}] } as never;
    loadGameStrict.mockResolvedValueOnce(savedState);
    const read = vi.spyOn(sessionStorage, "getItem").mockImplementation(() => {
      throw new Error("session read failed");
    });
    const onNoDeck = vi.fn();
    render(<GameProvider gameId="saved-local" mode={mode} source={source} onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(gameStoreState.resumeGame).toHaveBeenCalledWith("saved-local", expect.anything(), savedState, expect.anything()));
    const controllers = vi.mocked(createGameLoopController).mock.results;
    expect(controllers[controllers.length - 1]?.value.start).toHaveBeenCalled();
    expect(onNoDeck).not.toHaveBeenCalled();
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    expect(read).not.toHaveBeenCalled();
    read.mockRestore();
  });

  it("keeps new handoff bytes written while the old initialization waits", async () => {
    const key = "phase:draft-deck:in-flight";
    seedSoloRun("run", "in-flight", { playerDeck: ["Old"] });
    const oldRaw = JSON.stringify(publishedPayload(["Old"]));
    const newRaw = JSON.stringify(publishedPayload(["New"]));
    sessionStorage.setItem(key, oldRaw);
    let finish!: () => void;
    const pending = new Promise<void>((resolve) => { finish = resolve; });
    gameStoreState.initGame.mockImplementationOnce(async () => { await pending; return "installed"; });
    render(<GameProvider gameId="in-flight" mode="ai" source="draft" draftId="run"><div /></GameProvider>);
    await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledOnce());
    sessionStorage.setItem(key, newRaw);
    finish();
    await waitFor(() => expect(vi.mocked(createGameLoopController)).toHaveBeenCalled());
    expect(sessionStorage.getItem(key)).toBe(newRaw);
  });

  it("keeps the solo handoff when its in-flight initialization is cancelled", async () => {
    const key = "phase:draft-deck:cancelled";
    seedSoloRun("run", "cancelled");
    const raw = JSON.stringify(publishedPayload());
    sessionStorage.setItem(key, raw);
    let finish!: () => void;
    const pending = new Promise<void>((resolve) => { finish = resolve; });
    gameStoreState.initGame.mockImplementationOnce(async () => { await pending; return "installed"; });
    const onNoDeck = vi.fn();
    const mounted = render(<GameProvider gameId="cancelled" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledOnce());
    mounted.unmount();
    finish();
    await Promise.resolve();
    expect(sessionStorage.getItem(key)).toBe(raw);
    expect(onNoDeck).not.toHaveBeenCalled();
  });

  it("does not initialize after an unresolved draft authority read is cancelled", async () => {
    const key = "phase:draft-deck:cancelled-read";
    const run = seedSoloRun("run", "cancelled-read");
    const authority = await import("../../stores/draftStore");
    const checkAuthority = vi.spyOn(authority, "isCoherentUnresolvedDraftStage");
    const raw = JSON.stringify(publishedPayload());
    sessionStorage.setItem(key, raw);
    let finish!: (value: typeof run) => void;
    const pending = new Promise<typeof run>((resolve) => { finish = resolve; });
    loadDraftRun.mockReturnValueOnce(pending);
    const onNoDeck = vi.fn();
    try {
      const mounted = render(<GameProvider gameId="cancelled-read" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
      await waitFor(() => expect(loadDraftRun).toHaveBeenCalledWith("run"));
      mounted.unmount();
      await act(async () => { finish(run); });
      await waitFor(() => expect(checkAuthority).toHaveBeenCalled());
      expect(gameStoreState.initGame).not.toHaveBeenCalled();
      expect(vi.mocked(createGameLoopController)).not.toHaveBeenCalled();
      expect(onNoDeck).not.toHaveBeenCalled();
      expect(sessionStorage.getItem(key)).toBe(raw);
    } finally {
      checkAuthority.mockRestore();
    }
  });

  it("refuses a wrong game ID in an otherwise durable solo run", async () => {
    inspectActiveQuickDraftLifecycle.mockResolvedValue({ id: "run", setCode: "TST" });
    loadDraftRun.mockResolvedValue({ format: "run", results: [], playerDeck: ["Player"],
      opponentDeck: ["Opponent"], usedBotSeats: [1],
      activeMatch: { draftId: "run", gameId: "different-game", format: "run",
        resultCountAtLaunch: 0, botSeat: 1, opponentDeck: ["Opponent"] } });
    const onNoDeck = vi.fn();
    render(<GameProvider gameId="requested-game" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith(UNAVAILABLE));
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
  });

  it("refuses a resolved stage without starting an unrelated deck", async () => {
    inspectActiveQuickDraftLifecycle.mockResolvedValue({ id: "run", setCode: "TST" });
    loadDraftRun.mockResolvedValue({ format: "run", results: [{ gameId: "finished-game", result: "win" }],
      playerDeck: ["Player"], opponentDeck: ["Opponent"], usedBotSeats: [1],
      activeMatch: { draftId: "run", gameId: "finished-game", format: "run",
        resultCountAtLaunch: 0, botSeat: 1, opponentDeck: ["Opponent"] } });
    const onNoDeck = vi.fn();
    render(<GameProvider gameId="finished-game" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith(UNAVAILABLE));
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
  });

  it.each([
    ["card database unavailable", false],
    ["card database unavailable", true],
    ["incompatible snapshot", false],
    ["incompatible snapshot", true],
  ])("preserves a progressed solo save after %s with raw handoff=%s and retries it", async (message, withRaw) => {
    const gameId = `restore-retry-${message.replace(/ /g, "-")}-${withRaw}`;
    const key = `phase:draft-deck:${gameId}`;
    const raw = JSON.stringify(publishedPayload());
    if (withRaw) sessionStorage.setItem(key, raw);
    seedSoloRun("run", gameId);
    const savedState = { players: [{}, {}], turn: 13 } as never;
    loadGameStrict.mockResolvedValue(savedState);
    gameStoreState.resumeGame.mockRejectedValueOnce(new Error(message));
    const onNoDeck = vi.fn();
    const first = render(<GameProvider gameId={gameId} mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith(message));
    expect(loadGameStrict).toHaveBeenCalledWith(gameId);
    expect(gameStoreState.resumeGame).toHaveBeenCalledOnce();
    expect(gameStoreState.resumeGame).toHaveBeenCalledWith(gameId, expect.anything(), savedState, expect.anything());
    expect(clearGameStrict).not.toHaveBeenCalled();
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    expect(createGameLoopController).not.toHaveBeenCalled();
    expect(sessionStorage.getItem(key)).toBe(withRaw ? raw : null);
    first.unmount();

    const second = render(<GameProvider gameId={gameId} mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(createGameLoopController).toHaveBeenCalledOnce());
    expect(loadGameStrict).toHaveBeenCalledTimes(2);
    expect(gameStoreState.resumeGame).toHaveBeenCalledTimes(2);
    expect(gameStoreState.resumeGame).toHaveBeenNthCalledWith(2, gameId, expect.anything(), savedState, expect.anything());
    expect(vi.mocked(createGameLoopController).mock.results[0]?.value.start).toHaveBeenCalledOnce();
    expect(onNoDeck).toHaveBeenCalledTimes(1);
    expect(clearGameStrict).not.toHaveBeenCalled();
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    await waitFor(() => expect(sessionStorage.getItem(key)).toBeNull());
    second.unmount();
  });

  it("reports a saved solo restore failure even when its optional handoff cannot be read", async () => {
    const gameId = "unreadable-restore";
    seedSoloRun("run", gameId);
    const savedState = { players: [{}, {}], turn: 8 } as never;
    loadGameStrict.mockResolvedValueOnce(savedState);
    const error = new Error("card database unavailable");
    gameStoreState.resumeGame.mockRejectedValueOnce(error);
    const originalGet = sessionStorage.getItem.bind(sessionStorage);
    const read = vi.spyOn(sessionStorage, "getItem").mockImplementation((key) => {
      if (key === `phase:draft-deck:${gameId}`) throw new Error("handoff read failed");
      return originalGet(key);
    });
    const onNoDeck = vi.fn();
    try {
      render(<GameProvider gameId={gameId} mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
      await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith(error.message));
      expect(gameStoreState.resumeGame).toHaveBeenCalledWith(gameId, expect.anything(), savedState, expect.anything());
      expect(clearGameStrict).not.toHaveBeenCalled();
      expect(gameStoreState.initGame).not.toHaveBeenCalled();
      expect(createGameLoopController).not.toHaveBeenCalled();
    } finally {
      read.mockRestore();
    }
  });

  it.each([false, true])("does not reset a solo saved game when restore rejects after unmount with raw handoff=%s", async (withRaw) => {
    seedSoloRun("run", "late-reject");
    const raw = JSON.stringify(publishedPayload());
    if (withRaw) sessionStorage.setItem("phase:draft-deck:late-reject", raw);
    loadGameStrict.mockResolvedValueOnce({ players: [{}, {}] } as never);
    let rejectResume!: (error: Error) => void;
    gameStoreState.resumeGame.mockReturnValueOnce(new Promise((_resolve, reject) => { rejectResume = reject; }));
    const onNoDeck = vi.fn();
    const mounted = render(<GameProvider gameId="late-reject" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(gameStoreState.resumeGame).toHaveBeenCalledOnce());
    mounted.unmount();
    await act(async () => { rejectResume(new Error("late incompatibility")); });
    expect(clearGameStrict).not.toHaveBeenCalled();
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    expect(onNoDeck).not.toHaveBeenCalled();
    expect(sessionStorage.getItem("phase:draft-deck:late-reject")).toBe(withRaw ? raw : null);
  });

  it.each([false, true])("retains solo snapshot when restored controller fails with raw handoff=%s", async (withRaw) => {
    seedSoloRun("run", "controller-restore");
    const raw = JSON.stringify(publishedPayload());
    if (withRaw) sessionStorage.setItem("phase:draft-deck:controller-restore", raw);
    const savedState = { players: [{}, {}], turn: 9 } as never;
    loadGameStrict.mockResolvedValue(savedState);
    vi.mocked(createGameLoopController).mockReturnValueOnce({
      start: vi.fn(() => { throw new Error("controller startup failed"); }),
      stop: vi.fn(), dispose: vi.fn(),
    } as never);
    const onNoDeck = vi.fn();
    const first = render(<GameProvider gameId="controller-restore" mode="ai" source="draft" draftId="run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith("controller startup failed"));
    expect(clearGameStrict).not.toHaveBeenCalled();
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    expect(sessionStorage.getItem("phase:draft-deck:controller-restore")).toBe(withRaw ? raw : null);
    first.unmount();
    render(<GameProvider gameId="controller-restore" mode="ai" source="draft" draftId="run"><div /></GameProvider>);
    await waitFor(() => expect(gameStoreState.resumeGame).toHaveBeenCalledTimes(2));
    expect(gameStoreState.resumeGame).toHaveBeenLastCalledWith("controller-restore", expect.anything(), savedState, expect.anything());
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
  });

  it("refuses a Cube fallback with no original booster source", async () => {
    inspectActiveQuickDraftLifecycle.mockResolvedValue({ id: "cube-run", setCode: "custom-cube" });
    loadDraftRun.mockResolvedValue({ format: "run", results: [], playerDeck: ["Player"],
      opponentDeck: ["Opponent"], usedBotSeats: [1],
      activeMatch: { draftId: "cube-run", gameId: "cube-game", format: "run",
        resultCountAtLaunch: 0, botSeat: 1, opponentDeck: ["Opponent"] } });
    const onNoDeck = vi.fn();
    render(<GameProvider gameId="cube-game" mode="ai" source="draft" draftId="cube-run" onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(onNoDeck).toHaveBeenCalledWith(UNAVAILABLE));
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
  });

  it.each([7, 8])("consumes all %i Commander seats and cube metadata on the desktop local route", async (playerCount) => {
    const deck = (seat: number) => ({ main_deck: [`Draft seat ${seat}`], sideboard: [], commander: [`Legend ${seat}`] });
    const payload = {
      player: deck(0), opponent: deck(1),
      ai_decks: Array.from({ length: playerCount - 2 }, (_, i) => deck(i + 2)),
      booster_pack_pool: ["Cube A", "Cube A", "Undealt sentinel"],
    };
    const key = `phase:draft-deck:commander-${playerCount}`;
    sessionStorage.setItem(key, JSON.stringify(payload));
    gameStoreState.initGame.mockImplementationOnce((...args: unknown[]) => {
      if (args[7] === "strict") return Promise.reject(new Error("strict write rejected"));
      return Promise.resolve("installed");
    });
    render(<GameProvider gameId={`commander-${playerCount}`} mode="ai" source="multiplayer" playerCount={playerCount}><div /></GameProvider>);
    await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledOnce());
    expect(getSharedAdapter).toHaveBeenCalled();
    expect(gameStoreState.initGame.mock.calls[0][2]).toEqual(payload);
    expect(gameStoreState.initGame.mock.calls[0][4]).toBe(playerCount);
    expect(gameStoreState.initGame.mock.calls[0][7]).toBe("best-effort");
    expect(sessionStorage.getItem(key)).toBeNull();
    expect(createGameLoopController).toHaveBeenCalledOnce();
    expect(nativeAdapterInitialize).not.toHaveBeenCalled();
    expect(ensureNativeEngine).not.toHaveBeenCalled();
    expect(loadDraftRun).not.toHaveBeenCalled();
  });

  it("keeps live WASM progress on a broker change and consumes fresh intent once", async () => {
    preferences.nativeEngineEnabled = false;
    const game = (broker: boolean, difficulty: string) => (
      <GameProvider gameId="started" mode="ai" freshAiLaunch useBroker={broker} difficulty={difficulty}><div /></GameProvider>
    );
    const view = render(game(false, "Medium"));
    await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledOnce());
    const saved = gameStateFactory.withPlayers(0, 1).build({ turn_number: 7 });
    Object.assign(gameStoreState, { gameState: saved });
    loadGameStrict.mockResolvedValue(saved);
    await act(async () => view.rerender(game(true, "Medium")));
    expect(gameStoreState.gameState).toBe(saved);
    expect(gameStoreState.initGame).toHaveBeenCalledOnce();
    expect(loadGameStrict).not.toHaveBeenCalled();
    expect(gameStoreState.resumeGame).not.toHaveBeenCalled();

    // A genuine setup change on the same PUSH must now consult persistence.
    view.rerender(game(true, "Hard"));
    await waitFor(() => expect(gameStoreState.resumeGame).toHaveBeenCalledWith(
      "started", expect.anything(), saved, expect.anything(),
    ));
    expect(gameStoreState.initGame).toHaveBeenCalledOnce();
  });

  it.each([undefined, "multiplayer"] as const)("initializes a fresh WASM launch from %s despite a refused checkpoint lock", async (source) => {
    preferences.nativeEngineEnabled = false;
    const refused = new DOMException("Lock refused", "SecurityError");
    loadGameStrict.mockRejectedValue(refused);
    const onNoDeck = vi.fn();
    render(<GameProvider gameId="fresh-rematch" mode="ai" source={source} freshAiLaunch onNoDeck={onNoDeck}><div /></GameProvider>);
    await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledOnce());
    expect(gameStoreState.adapter).toBe(wasmAdapters[0]);
    expect(onNoDeck).not.toHaveBeenCalled();
    expect(loadGameStrict).not.toHaveBeenCalled();
  });

  it("row 2: a fresh local launch reads no save, and a later setup change reports its resume failure", async () => {
    preferences.nativeEngineEnabled = false;
    loadGameStrict.mockRejectedValue(new Error("database unavailable"));
    const onNoDeck = vi.fn();
    const onResumeFailed = vi.fn();
    const game = (difficulty: string) => (
      <GameProvider
        gameId="fresh-local-rematch"
        mode="local"
        difficulty={difficulty}
        freshAiLaunch
        onNoDeck={onNoDeck}
        onResumeFailed={onResumeFailed}
      >
        <div />
      </GameProvider>
    );
    const view = render(game("Medium"));
    await waitFor(() => expect(gameStoreState.initGame).toHaveBeenCalledOnce());
    expect(loadGameStrict).not.toHaveBeenCalled();
    expect(onNoDeck).not.toHaveBeenCalled();
    expect(onResumeFailed).not.toHaveBeenCalled();

    await act(async () => { view.rerender(game("Hard")); });
    await waitFor(() => expect(onResumeFailed).toHaveBeenCalledExactlyOnceWith("The saved game could not be read."));
    expect(onNoDeck).not.toHaveBeenCalled();
    expect(loadGameStrict).toHaveBeenCalledExactlyOnceWith("fresh-local-rematch");
    expect(gameStoreState.initGame).toHaveBeenCalledOnce();
  });

  it("still refuses an arbitrary local saved address when its strict read fails", async () => {
    preferences.nativeEngineEnabled = false;
    loadGameStrict.mockRejectedValue(new Error("database unavailable"));
    const onNoDeck = vi.fn();
    const onResumeFailed = vi.fn();
    render(
      <GameProvider gameId="plain-local-address" mode="local" onNoDeck={onNoDeck} onResumeFailed={onResumeFailed}>
        <div />
      </GameProvider>,
    );
    await waitFor(() => expect(onResumeFailed).toHaveBeenCalledExactlyOnceWith("The saved game could not be read."));
    expect(onNoDeck).not.toHaveBeenCalled();
    expect(loadGameStrict).toHaveBeenCalledExactlyOnceWith("plain-local-address");
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
  });

  it.each(["missing", "saved", "unreadable"] as const)("routes the %s result after a refused native checkpoint probe", async (route) => {
    const refused = new DOMException("Checkpoint lock refused", "SecurityError");
    const saved = gameStateFactory.withPlayers(0, 1).build();
    const probe = vi.fn<typeof loadGameStrict>().mockRejectedValueOnce(refused);
    if (route === "unreadable") probe.mockRejectedValue(refused);
    else probe.mockResolvedValue(route === "saved" ? saved : null);
    loadGameStrict.mockImplementation(probe);
    const onNoDeck = vi.fn();
    const onResumeFailed = vi.fn();
    render(<GameProvider gameId="refused-probe" mode="ai" onNoDeck={onNoDeck} onResumeFailed={onResumeFailed}><div /></GameProvider>);
    if (route === "missing") {
      await waitFor(() => expect(saveActiveGame).toHaveBeenCalledWith(expect.objectContaining({
        id: "refused-probe", nativeSession: expect.objectContaining({ gameCode: "NATIVE-SESSION" }),
      })));
      expect(saveActiveGame).toHaveBeenCalledOnce();
      expect(ensureNativeEngine).toHaveBeenCalledOnce();
      expect(gameStoreState.setEngineMode).toHaveBeenCalledWith("native");
      // Deck preparation can consult the shared card database even on native.
      expect(nativeAdapters).toHaveLength(1);
      expect(gameStoreState.initGame).toHaveBeenCalledOnce();
      expect(gameStoreState.adapter).toBe(nativeAdapters[0]);
    } else {
      if (route === "saved") {
        await waitFor(() => expect(gameStoreState.resumeGame).toHaveBeenCalledWith(
          "refused-probe", expect.anything(), saved, expect.anything(),
        ));
      } else {
        await waitFor(() => expect(onResumeFailed).toHaveBeenCalledExactlyOnceWith("The saved game could not be read."));
        expect(onNoDeck).not.toHaveBeenCalled();
        expect(gameStoreState.resumeGame).not.toHaveBeenCalled();
      }
      expect(gameStoreState.initGame).not.toHaveBeenCalled();
      expect(ensureNativeEngine).not.toHaveBeenCalled();
      expect(saveActiveGame).not.toHaveBeenCalled();
      expect(clearActiveGame).not.toHaveBeenCalled();
    }
    expect(loadGameStrict).toHaveBeenCalledTimes(2);
    expect(onNoDeck).not.toHaveBeenCalled();
    if (route !== "unreadable") expect(onResumeFailed).not.toHaveBeenCalled();
    expect(multiplayerState.showToast).not.toHaveBeenCalled();
  });

  it("abandons a pending native checkpoint retry on unmount", async () => {
    const refusal = new DOMException("Checkpoint lock refused", "SecurityError");
    let finish!: () => void;
    loadGameStrict.mockRejectedValueOnce(refusal).mockReturnValueOnce(new Promise((resolve) => {
      finish = () => resolve(null);
    }));
    const view = render(<GameProvider gameId="retry-unmount" mode="ai"><div /></GameProvider>);
    await waitFor(() => expect(loadGameStrict).toHaveBeenCalledTimes(2));
    view.unmount();
    await act(async () => { finish(); });
    expect(ensureNativeEngine).not.toHaveBeenCalled();
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    expect(saveActiveGame).not.toHaveBeenCalled();
    expect(multiplayerState.showToast).not.toHaveBeenCalled();
  });

  it("falls back to WASM when release parity rejects the native engine", async () => {
    nativeAdapterInitialize.mockRejectedValue(new NativeEngineVersionMismatchError());

    render(
      <GameProvider gameId="native-parity" mode="ai" pile="Pile A">
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(gameStoreState.setEngineMode).toHaveBeenCalledWith(
        "wasm",
        "server_version_mismatch",
      );
    });
    expect(ensureNativeEngine).toHaveBeenCalledWith({ release: { version: "0.0.0-test" } });
    expect(saveActiveGame).toHaveBeenCalledWith(
      expect.objectContaining({ id: "native-parity", mode: "ai", pile: "Pile A" }),
    );
    expect(wasmAdapters).toHaveLength(1);
    expect(gameStoreState.adapter).toBe(wasmAdapters[0]);
    // The fallback is otherwise silent, and a version mismatch is a different
    // user problem than an engine that could not start at all.
    expect(multiplayerState.showToast).toHaveBeenCalledWith(
      "Native engine version mismatch — this game is running in-browser.",
    );
  });

  it("keeps the game's seat snapshot when the native fallback rewrites the resume pointer", async () => {
    preferences.aiSeats = [{ difficulty: "Easy", deckId: "Random" }];
    const hostSeats = [{ difficulty: "VeryHard", deckId: "saved:Host Deck" }];
    loadActiveGame.mockReturnValue({
      id: "native-fallback-seats",
      mode: "ai",
      difficulty: "VeryHard",
      aiSeats: hostSeats,
    });
    nativeAdapterInitialize.mockRejectedValue(new NativeEngineVersionMismatchError());

    render(
      <GameProvider gameId="native-fallback-seats" mode="ai" pile="Pile A">
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(gameStoreState.setEngineMode).toHaveBeenCalledWith(
        "wasm",
        "server_version_mismatch",
      );
    });
    expect(saveActiveGame).toHaveBeenCalledWith(
      expect.objectContaining({
        id: "native-fallback-seats",
        difficulty: "VeryHard",
        aiSeats: hostSeats,
        pile: "Pile A",
      }),
    );
  });

  it("uses the launch's seats after a native fallback when the game's pointer was not stored", async () => {
    preferences.aiSeats = [{ difficulty: "VeryEasy", deckId: "Random" }, { difficulty: "VeryEasy", deckId: "Random" }];
    const launchAiSeats = [{ difficulty: "Hard", deckId: "saved:One" }, { difficulty: "Easy", deckId: null }];
    nativeAdapterInitialize.mockRejectedValue(new NativeEngineVersionMismatchError());

    render(
      <GameProvider gameId="unstored-seats" mode="ai" difficulty="Hard" playerCount={3} launchAiSeats={launchAiSeats}>
        <div />
      </GameProvider>,
    );

    await waitFor(() => expect(createGameLoopController).toHaveBeenCalledOnce());
    expect(createGameLoopController).toHaveBeenCalledWith(expect.objectContaining({
      aiSeats: [{ playerId: 1, difficulty: "Hard" }, { playerId: 2, difficulty: "Easy" }],
    }));
    expect(saveActiveGame).toHaveBeenCalledWith(
      expect.objectContaining({ id: "unstored-seats", difficulty: "Hard", aiSeats: launchAiSeats }),
    );
  });

  it("writes a native resume pointer and suspends (no concede) on exit", async () => {
    const view = render(
      <GameProvider gameId="native-resume-write" mode="ai" pile="Pile A">
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(gameStoreState.setEngineMode).toHaveBeenCalledWith("native");
    });
    const nativeEngineModeCall = gameStoreState.setEngineMode.mock.calls.findIndex(
      ([mode]) => mode === "native",
    );
    expect(nativeEngineModeCall).toBeGreaterThanOrEqual(0);
    expect(gameStoreState.setEngineMode.mock.invocationCallOrder[nativeEngineModeCall]).toBeLessThan(
      gameStoreState.initGame.mock.invocationCallOrder[0],
    );

    // A live native game persists a server-authoritative resume pointer carrying
    // the reconnect credentials — the old no-resume contract cleared it instead.
    await waitFor(() => {
      expect(saveActiveGame).toHaveBeenCalledWith(
        expect.objectContaining({
          id: "native-resume-write",
          mode: "ai",
          pile: "Pile A",
          nativeSession: expect.objectContaining({
            gameCode: "NATIVE-SESSION",
            playerToken: "native-token",
          }),
        }),
      );
    });
    expect(clearActiveGame).not.toHaveBeenCalled();

    view.unmount();
    expect(nativeAdapters).toHaveLength(1);
    // Suspend, not concede: leaving keeps the server session resumable. Only an
    // explicit Concede (useConcedeHandler) ends the game.
    expect(nativeAdapters[0].dispose).toHaveBeenCalledWith();
  });

  it("reconnects to a suspended native game via its resume pointer", async () => {
    loadActiveGame.mockReturnValue({
      id: "native-resume-read",
      mode: "ai",
      difficulty: "Medium",
      nativeSession: { gameCode: "GAME-XYZ", playerId: 0, playerToken: "tok-xyz", fullKey: { game_code: "GAME-XYZ", generation: 1 } },
    });

    render(
      <GameProvider gameId="native-resume-read" mode="ai">
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(gameStoreState.resumeNativeSolo).toHaveBeenCalled();
    });

    // The adapter is built with a reconnect pregame frame carrying the persisted
    // credentials, and the fresh-game `initGame` path is never taken.
    expect(nativeAdapters).toHaveLength(1);
    expect(nativeAdapters[0].nativePregameOptions).toEqual(
      expect.objectContaining({
        kind: "reconnect",
        gameCode: "GAME-XYZ",
        playerId: 0,
        playerToken: "tok-xyz",
      }),
    );
    expect(gameStoreState.resumeNativeSolo).toHaveBeenCalledWith(
      "native-resume-read",
      nativeAdapters[0],
    );
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
  });

  it("surfaces a terminal error when a native resume fails, without a WASM fallback", async () => {
    loadActiveGame.mockReturnValue({
      id: "native-resume-fail",
      mode: "ai",
      difficulty: "Medium",
      nativeSession: { gameCode: "GONE", playerId: 0, playerToken: "tok", fullKey: { game_code: "GONE", generation: 1 } },
    });
    // The reconnect handshake fails (e.g. the server no longer holds the game).
    nativeAdapterInitialize.mockRejectedValue(new Error("Reconnect grace period expired"));
    const onWsEvent = vi.fn();

    render(
      <GameProvider gameId="native-resume-fail" mode="ai" onWsEvent={onWsEvent}>
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(onWsEvent).toHaveBeenCalledWith(
        expect.objectContaining({ type: "error", message: "Reconnect grace period expired" }),
      );
    });
    // A resume has no local snapshot, so it must NOT silently fall back to a
    // fresh WASM game (which would look like the suspended game vanished).
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    expect(wasmAdapters).toHaveLength(0);
    // The pointer is kept so the player can retry once the engine is back.
    expect(clearActiveGame).not.toHaveBeenCalled();
  });

  it("uses each commander's name for native AI opponents", async () => {
    gameStoreState.gameId = "native-commander-names";
    gameStoreState.gameState = {
      command_zone: [1, 2],
      objects: {
        1: { name: "Aesi, Tyrant of Gyre Strait", owner: 0, is_commander: true },
        2: { name: "Muldrotha, the Gravetide", owner: 1, is_commander: true },
      },
    } as never;

    render(
      <GameProvider gameId="native-commander-names" mode="ai">
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(useMultiplayerStore.setState).toHaveBeenCalledWith(
        expect.objectContaining({
          playerNames: new Map([[0, "Aesi"], [1, "Muldrotha"]]),
        }),
      );
    });
  });

  it("waits for the new AI game state before assigning commander names", async () => {
    let gameStateListener: ((state: typeof gameStoreState) => void) | undefined;
    useGameStore.subscribe.mockImplementation((listener) => {
      gameStateListener = listener;
      return () => {};
    });
    gameStoreState.gameId = "previous-ai-game";
    gameStoreState.gameState = {
      command_zone: [1, 2],
      objects: {
        1: { name: "Aesi, Tyrant of Gyre Strait", owner: 0, is_commander: true },
        2: { name: "Muldrotha, the Gravetide", owner: 1, is_commander: true },
      },
    } as never;

    render(
      <GameProvider gameId="next-ai-game" mode="ai">
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(gameStoreState.initGame.mock.calls.some(([id]) => id === "next-ai-game")).toBe(true);
    });
    expect(useMultiplayerStore.setState).not.toHaveBeenCalled();

    gameStoreState.gameId = "next-ai-game";
    gameStoreState.gameState = {
      command_zone: [3, 4],
      objects: {
        3: { name: "Tatyova, Benthic Druid", owner: 0, is_commander: true },
        4: { name: "Krenko, Mob Boss", owner: 1, is_commander: true },
      },
    } as never;
    expect(gameStateListener).toBeDefined();
    gameStateListener!(gameStoreState);

    await waitFor(() => {
      expect(useMultiplayerStore.setState).toHaveBeenCalledWith(
        expect.objectContaining({
          playerNames: new Map([[0, "Tatyova"], [1, "Krenko"]]),
        }),
      );
    });
  });

  it("preserves every exact server AI difficulty label from buildLocalAiDeckList", async () => {
    preferences.aiSeats = [
      { difficulty: "VeryEasy", deckId: "Random" },
      { difficulty: "Easy", deckId: "Random" },
      { difficulty: "Medium", deckId: "Random" },
      { difficulty: "Hard", deckId: "Random" },
      { difficulty: "VeryHard", deckId: "Random" },
      { difficulty: "CEDH", deckId: "Random" },
    ];

    render(
      <GameProvider gameId="native-difficulties" mode="ai" playerCount={7}>
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(gameStoreState.setEngineMode).toHaveBeenCalledWith("native");
      expect(nativeAdapters).toHaveLength(1);
    });

    expect(nativeAdapters[0]!.nativeAiOptions?.aiSeats.map((seat) => seat.difficulty)).toEqual([
      "VeryEasy",
      "Easy",
      "Medium",
      "Hard",
      "VeryHard",
      "CEDH",
    ]);
  });

  it("submits a pinned saved deck sleeve and leaves a random seat on the default back", async () => {
    const saved = { ...aiCandidate("saved:Pick", ["Forest"], null), name: "Pick" };
    const previous = localStorage.getItem(DECK_METADATA_KEY);
    localStorage.setItem(DECK_METADATA_KEY, JSON.stringify({
      Pick: { addedAt: 1, sleeve: { choice: { gallery: "coral" }, updatedAt: 1 } },
    }));
    preferences.defaultSleeve = { pattern: "Panel", color: "#171e2a" };
    preferences.aiSeats = [
      { difficulty: "Medium", deckId: saved.id },
      { difficulty: "Medium", deckId: "Random" },
    ];
    vi.mocked(buildLegalAiDeckCatalog).mockResolvedValue({ candidates: [saved], allCandidates: [saved] });

    try {
      render(<GameProvider gameId="native-ai-sleeves" mode="ai" playerCount={3}><div /></GameProvider>);
      await waitFor(() => expect(nativeAdapters).toHaveLength(1));
      const adapter = nativeAdapters[0]!;
      expect(adapter.deck).toHaveProperty("sleeve", { type: "Pattern", pattern: "Panel", color: "#171e2a" });
      const seats = adapter.nativeAiOptions!.aiSeats;
      expect(seats[0].deck).toMatchObject({
        main_deck: ["Forest"], sleeve: { type: "Pattern", pattern: "Slash", color: "#763137" },
      });
      expect(seats[1].deck.main_deck).toEqual(["Forest"]);
      expect(seats[1].deck).not.toHaveProperty("sleeve");
    } finally {
      if (previous === null) localStorage.removeItem(DECK_METADATA_KEY);
      else localStorage.setItem(DECK_METADATA_KEY, previous);
    }
  });

  it("restricts AI random draws to the selected brackets at game start", async () => {
    preferences.aiSeats = [{ difficulty: "Medium", deckId: "Random" }];
    preferences.aiBracketFilter = [2];
    vi.mocked(buildLegalAiDeckCatalog).mockResolvedValue({
      candidates: [
        aiCandidate("saved:B4 Deck", ["B4-Card"], 4),
        aiCandidate("saved:B2 Deck", ["B2-Card"], 2),
      ],
      allCandidates: [
        aiCandidate("saved:B4 Deck", ["B4-Card"], 4),
        aiCandidate("saved:B2 Deck", ["B2-Card"], 2),
      ],
    });

    render(
      <GameProvider gameId="bracket-restricted-draw" mode="ai" formatConfig={COMMANDER_FORMAT_CONFIG}>
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(gameStoreState.setEngineMode).toHaveBeenCalledWith("native");
      expect(nativeAdapters).toHaveLength(1);
    });

    // pickRandomDeckCandidate is mocked to take the first candidate, so an
    // unfiltered draw would hand the AI the bracket-4 deck listed first.
    expect(nativeAdapters[0]!.nativeAiOptions?.aiSeats[0]?.deck.main_deck).toEqual(["B2-Card"]);
  });

  it.each([
    ["an untagged deck the pool filtered on its estimate", null, null],
    ["a declared deck", 4, "optimized"],
  ] as const)("sends %s to the engine as its declaration only", async (_label, declaredBracket, sentTier) => {
    preferences.aiSeats = [{ difficulty: "Medium", deckId: "Random" }];
    // `bracket` is the value the pool filters on; for an untagged deck it is the estimate.
    const pick = { ...aiCandidate("saved:Pick", ["Pick-Card"], 3), declaredBracket };
    vi.mocked(buildLegalAiDeckCatalog).mockResolvedValue({ candidates: [pick], allCandidates: [pick] });

    render(
      <GameProvider gameId={`declared-tier-${sentTier}`} mode="ai" formatConfig={COMMANDER_FORMAT_CONFIG}>
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(nativeAdapters).toHaveLength(1);
    });
    expect(nativeAdapters[0]!.nativeAiOptions?.aiSeats[0]?.deck.main_deck).toEqual(["Pick-Card"]);
    expect(nativeAdapters[0]!.nativeAiOptions?.aiSeats[0]?.deck.bracket_tier).toBe(sentTier);
  });

  it("sends each AI seat its own combo answer on the native path", async () => {
    const early = { kind: "intended", window: "early_game" } as const;
    preferences.aiSeats = [
      { difficulty: "Medium", deckId: "saved:Early" },
      { difficulty: "Medium", deckId: "saved:Plain" },
    ];
    const picks = [
      { ...aiCandidate("saved:Early", ["Early-Card"], null), comboDeclaration: early },
      aiCandidate("saved:Plain", ["Plain-Card"], null),
    ];
    vi.mocked(buildLegalAiDeckCatalog).mockResolvedValue({ candidates: picks, allCandidates: picks });

    render(
      <GameProvider gameId="native-combo-answers" mode="ai" playerCount={3} formatConfig={COMMANDER_FORMAT_CONFIG}>
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(nativeAdapters).toHaveLength(1);
    });
    expect(nativeAdapters[0]!.nativeAiOptions?.aiSeats.map((seat) => seat.deck.combo_declaration)).toEqual([
      early,
      { kind: "undeclared" },
    ]);
  });

  it("starts each AI seat from the game's seat snapshot instead of single-player preferences", async () => {
    // Host Game's all-AI start writes this snapshot before navigating.
    preferences.aiSeats = [
      { difficulty: "Easy", deckId: "Random" },
      { difficulty: "Easy", deckId: "Random" },
    ];
    loadActiveGame.mockReturnValue({
      id: "host-form-seats",
      mode: "ai",
      difficulty: "Hard",
      aiSeats: [
        { difficulty: "Hard", deckId: "saved:B2 Deck" },
        { difficulty: "VeryHard", deckId: null },
      ],
    });
    vi.mocked(buildLegalAiDeckCatalog).mockResolvedValue({
      candidates: [
        aiCandidate("saved:B4 Deck", ["B4-Card"], 4),
        aiCandidate("saved:B2 Deck", ["B2-Card"], 2),
      ],
      allCandidates: [
        aiCandidate("saved:B4 Deck", ["B4-Card"], 4),
        aiCandidate("saved:B2 Deck", ["B2-Card"], 2),
      ],
    });

    render(
      <GameProvider gameId="host-form-seats" mode="ai" playerCount={3}>
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(gameStoreState.setEngineMode).toHaveBeenCalledWith("native");
      expect(nativeAdapters).toHaveLength(1);
    });

    const seats = nativeAdapters[0]!.nativeAiOptions?.aiSeats;
    expect(seats?.map((seat) => seat.difficulty)).toEqual(["Hard", "VeryHard"]);
    // Seat 1 is pinned by the snapshot; seat 2 (null = Random) avoids that deck.
    expect(seats?.[0]?.deck.main_deck).toEqual(["B2-Card"]);
    expect(seats?.[1]?.deck.main_deck).toEqual(["B4-Card"]);
  });

  it("restricts AI random draws to bracket 5 in cEDH mode at game start", async () => {
    preferences.aiSeats = [{ difficulty: "Medium", deckId: "Random" }];
    preferences.cedhMode = true;
    preferences.aiBracketFilter = [];
    vi.mocked(buildLegalAiDeckCatalog).mockResolvedValue({
      candidates: [
        aiCandidate("saved:B4 Deck", ["B4-Card"], 4),
        aiCandidate("saved:cEDH Deck", ["B5-Card"], 5),
      ],
      allCandidates: [
        aiCandidate("saved:B4 Deck", ["B4-Card"], 4),
        aiCandidate("saved:cEDH Deck", ["B5-Card"], 5),
      ],
    });

    render(
      <GameProvider gameId="cedh-restricted-draw" mode="ai" formatConfig={COMMANDER_FORMAT_CONFIG}>
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(gameStoreState.setEngineMode).toHaveBeenCalledWith("native");
      expect(nativeAdapters).toHaveLength(1);
    });

    expect(nativeAdapters[0]!.nativeAiOptions?.aiSeats[0]?.deck.main_deck).toEqual(["B5-Card"]);
  });

  it("falls back to the full catalog when the bracket filter matches nothing", async () => {
    // Soft gate: the setup page warns about the empty pool but Start stays
    // enabled, so game start draws from all legal decks rather than failing.
    preferences.aiSeats = [{ difficulty: "Medium", deckId: "Random" }];
    preferences.aiBracketFilter = [1];
    vi.mocked(buildLegalAiDeckCatalog).mockResolvedValue({
      candidates: [aiCandidate("saved:B4 Deck", ["B4-Card"], 4)],
      allCandidates: [aiCandidate("saved:B4 Deck", ["B4-Card"], 4)],
    });
    const onNoDeck = vi.fn();

    render(
      <GameProvider
        gameId="bracket-empty-pool"
        mode="ai"
        formatConfig={COMMANDER_FORMAT_CONFIG}
        onNoDeck={onNoDeck}
      >
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(gameStoreState.setEngineMode).toHaveBeenCalledWith("native");
      expect(nativeAdapters).toHaveLength(1);
    });

    expect(nativeAdapters[0]!.nativeAiOptions?.aiSeats[0]?.deck.main_deck).toEqual(["B4-Card"]);
    expect(onNoDeck).not.toHaveBeenCalled();
  });

  it("fails game start when cEDH mode has no bracket-5 decks to draw", async () => {
    // Unlike the manual filter, cEDH has no legal fallback: the engine
    // rejects any non-bracket-5 deck at init (validate_cedh_bracket), so a
    // Random seat with an empty B5 pool must fail here, not draw elsewhere.
    preferences.aiSeats = [{ difficulty: "Medium", deckId: "Random" }];
    preferences.cedhMode = true;
    preferences.aiBracketFilter = [];
    vi.mocked(buildLegalAiDeckCatalog).mockResolvedValue({
      candidates: [aiCandidate("saved:B4 Deck", ["B4-Card"], 4)],
      allCandidates: [aiCandidate("saved:B4 Deck", ["B4-Card"], 4)],
    });
    const onNoDeck = vi.fn();

    render(
      <GameProvider
        gameId="cedh-empty-pool"
        mode="ai"
        formatConfig={COMMANDER_FORMAT_CONFIG}
        onNoDeck={onNoDeck}
      >
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(onNoDeck).toHaveBeenCalledTimes(1);
    });
    expect(nativeAdapters).toHaveLength(0);
    expect(gameStoreState.initGame).not.toHaveBeenCalled();
    expect(ensureNativeEngine).not.toHaveBeenCalled();
    expect(multiplayerState.showToast).not.toHaveBeenCalled();
    expect(saveActiveGame).not.toHaveBeenCalled();
  });

  it("lets pinned seats bypass an empty cEDH pool", async () => {
    preferences.aiSeats = [{ difficulty: "Medium", deckId: "saved:B4 Deck" }];
    preferences.cedhMode = true;
    preferences.aiBracketFilter = [];
    vi.mocked(buildLegalAiDeckCatalog).mockResolvedValue({
      candidates: [aiCandidate("saved:B4 Deck", ["B4-Card"], 4)],
      allCandidates: [aiCandidate("saved:B4 Deck", ["B4-Card"], 4)],
    });
    const onNoDeck = vi.fn();

    render(
      <GameProvider
        gameId="cedh-pinned-bypass"
        mode="ai"
        formatConfig={COMMANDER_FORMAT_CONFIG}
        onNoDeck={onNoDeck}
      >
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(gameStoreState.setEngineMode).toHaveBeenCalledWith("native");
      expect(nativeAdapters).toHaveLength(1);
    });

    // The pinned deck plays as-is; whether a non-B5 pin survives cEDH
    // engine validation is the engine's call at init, as with the human seat.
    expect(nativeAdapters[0]!.nativeAiOptions?.aiSeats[0]?.deck.main_deck).toEqual(["B4-Card"]);
    expect(onNoDeck).not.toHaveBeenCalled();
  });

  it("lets pinned seats bypass an empty bracket pool", async () => {
    preferences.aiSeats = [{ difficulty: "Medium", deckId: "saved:B4 Deck" }];
    preferences.aiBracketFilter = [1];
    vi.mocked(buildLegalAiDeckCatalog).mockResolvedValue({
      candidates: [aiCandidate("saved:B4 Deck", ["B4-Card"], 4)],
      allCandidates: [aiCandidate("saved:B4 Deck", ["B4-Card"], 4)],
    });
    const onNoDeck = vi.fn();

    render(
      <GameProvider
        gameId="bracket-pinned-bypass"
        mode="ai"
        formatConfig={COMMANDER_FORMAT_CONFIG}
        onNoDeck={onNoDeck}
      >
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(gameStoreState.setEngineMode).toHaveBeenCalledWith("native");
      expect(nativeAdapters).toHaveLength(1);
    });

    expect(nativeAdapters[0]!.nativeAiOptions?.aiSeats[0]?.deck.main_deck).toEqual(["B4-Card"]);
    expect(onNoDeck).not.toHaveBeenCalled();
  });

  // The Tauri solo route writes no resume pointer, so `GameSetupPage` hands its
  // edited config over on the navigation and `GamePage` reads it back out of
  // router state. This pins the last hop of that hand-over: whatever config the
  // route resolved must reach the native adapter, or the sidecar starts the
  // game on the format's default life instead of the user's.
  it("passes the route's starting life to the native engine", async () => {
    // Spelled out rather than spread from `FORMAT_DEFAULTS`: the store is
    // mocked in this file, so the real registry is not reachable here.
    const formatConfig: FormatConfig = {
      format: "Commander",
      starting_life: 25,
      min_players: 2,
      max_players: 4,
      deck_size: { type: "Exactly", data: 100 },
      singleton: true,
      command_zone: true,
      commander_damage_threshold: 21,
      poison_counter_threshold: 10,
      range_of_influence: null,
      team_based: false,
      sideboard_policy: { type: "Forbidden" },
      default_deck_copy_limit: { type: "UpTo", data: 1 },
      uses_commander: true,
      allow_debug_actions: false,
    };

    render(
      <GameProvider gameId="native-starting-life" mode="ai" formatConfig={formatConfig}>
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(gameStoreState.setEngineMode).toHaveBeenCalledWith("native");
      expect(nativeAdapters).toHaveLength(1);
    });

    expect(nativeAdapters[0]!.nativeAiOptions?.formatConfig?.starting_life).toBe(25);
  });

  async function connectedWireAdapter() {
    const { WebSocketAdapter: WireAdapter, PROTOCOL_VERSION } =
      await vi.importActual<typeof import("../../adapter/ws-adapter")>("../../adapter/ws-adapter");
    const socket: PhaseSocketTransport = {
      readyState: 1, onopen: null, onmessage: null, onerror: null, onclose: null,
      addEventListener: vi.fn(), removeEventListener: vi.fn(), send: vi.fn(), close: vi.fn(),
    };
    const adapter = new WireAdapter(
      "native-engine", "join", { main_deck: [], sideboard: [] }, "GAME01",
      undefined, undefined, "Player",
      { nativeAi: { socketFactory: () => socket, playerCount: 2, aiSeats: [] } },
    );
    const initialized = adapter.initialize();
    await Promise.resolve();
    socket.onmessage?.(new MessageEvent("message", { data: JSON.stringify({
      type: "ServerHello", data: {
        server_version: "test", build_commit: "test", protocol_version: PROTOCOL_VERSION, mode: "Full",
      },
    }) }));
    await Promise.resolve();
    await Promise.resolve();
    socket.onmessage?.(new MessageEvent("message", { data: JSON.stringify({
      type: "GameStarted", data: {
        state: gameStateFactory.withPlayers(0, 1).priority(0).build(), your_player: 0,
        state_revision: 1, player_token: "native-session-token", full_key: { game_code: "GAME01", generation: 1 },
      },
    }) }));
    await initialized;
    return { adapter, socket };
  }

  it.each(["ai", "online"] as const)("keeps %s connected after an unsolicited wire ActionFailed", async (mode) => {
    let connectionStatus = "connected";
    multiplayerState.setConnectionStatus.mockImplementation((status: string) => { connectionStatus = status; });
    const onWsEvent = vi.fn();
    render(<GameProvider gameId="operation-survives" mode={mode} joinCode={mode === "online" ? "GAME01" : undefined} onWsEvent={onWsEvent}><div /></GameProvider>);
    await waitFor(() => {
      expect(nativeAdapters).toHaveLength(1);
      expect(gameStoreState.adapter).toBe(nativeAdapters[0]);
      expect(gameStoreState.setGameMode).toHaveBeenCalledWith(mode === "ai" ? "native-ai" : "online");
    });
    const nativeAdapter = nativeAdapters[0]!;
    const wire = await connectedWireAdapter();
    wire.adapter.onEvent((event) => nativeAdapter.emit(event as NativeAdapterEvent));
    try {
      act(() => wire.socket.onmessage?.(new MessageEvent("message", { data: JSON.stringify({
        type: "ActionFailed", data: { message: "Operation declined" },
      }) })));
      expect(connectionStatus).toBe("connected");
      expect(nativeAdapter.dispose).not.toHaveBeenCalled();
      expect(gameStoreState.adapter).toBe(nativeAdapter);
      expect(onWsEvent).toHaveBeenCalledWith({ type: "operationFailed", message: "Operation declined" });
    } finally {
      wire.adapter.dispose();
      multiplayerState.setConnectionStatus.mockReset();
    }
  });

  it.each(["ai", "online"] as const)("treats a wire AiDriverFault as terminal for %s", async (mode) => {
    const onWsEvent = vi.fn();
    render(<GameProvider gameId="ai-fault-terminal" mode={mode} joinCode={mode === "online" ? "GAME01" : undefined} onWsEvent={onWsEvent}><div /></GameProvider>);
    await waitFor(() => {
      expect(nativeAdapters).toHaveLength(1);
      expect(gameStoreState.adapter).toBe(nativeAdapters[0]);
    });
    const nativeAdapter = nativeAdapters[0]!;
    const wire = await connectedWireAdapter();
    wire.adapter.onEvent((event) => nativeAdapter.emit(event as NativeAdapterEvent));
    try {
      act(() => wire.socket.onmessage?.(new MessageEvent("message", { data: JSON.stringify({
        type: "AiDriverFault", data: { fault: { id: 7, after_state_revision: 3, cause: "ActionSafetyCapReached" } },
      }) })));
      expect(onWsEvent).toHaveBeenCalledWith({
        type: "error",
        message: "Native AI driver stopped; this game can no longer advance.",
      });
      if (mode === "ai") {
        // The native session is torn down so GamePage's terminal banner owns the screen.
        expect(nativeAdapter.dispose).toHaveBeenCalledOnce();
        expect(gameStoreState.adapter).toBeNull();
      }
    } finally {
      wire.adapter.dispose();
    }
  });

  it("switches to battlefield audio only when a reconnect resumes into a game", async () => {
    const { audioManager } = await import("../../audio/AudioManager");
    render(<GameProvider gameId="reconnect-audio" mode="online" joinCode="GAME01"><div /></GameProvider>);
    await waitFor(() => {
      expect(nativeAdapters).toHaveLength(1);
      expect(gameStoreState.adapter).toBe(nativeAdapters[0]);
    });
    const setContext = vi.mocked(audioManager.setContext);
    setContext.mockClear();
    act(() => nativeAdapters[0]!.emit({ type: "reconnected", inGame: false }));
    expect(setContext).not.toHaveBeenCalledWith("battlefield");
    act(() => nativeAdapters[0]!.emit({ type: "reconnected", inGame: true }));
    expect(setContext).toHaveBeenCalledWith("battlefield");
  });

  it("overtakes failures waiting for their board when an error ends a native game", async () => {
    render(<GameProvider gameId="native-error" mode="ai"><div /></GameProvider>);
    await waitFor(() => {
      expect(nativeAdapters).toHaveLength(1);
      expect(gameStoreState.adapter).toBe(nativeAdapters[0]);
    });
    const waiting = arrivedNow([{ type: "StackResolved", data: { object_id: 7, outcome: "AllTargetsIllegal" } }]);
    expect(announcedSince(waiting)).toHaveLength(1);
    act(() => nativeAdapters[0]!.emit({ type: "error", message: "the engine stopped" }));
    expect(announcedSince(waiting)).toEqual([]);
  });

  it.each(["ai", "online"] as const)("copies the adapter's withheld status into the store for %s", async (mode) => {
    vi.mocked(processRemoteUpdate).mockResolvedValue(undefined);
    multiplayerState.setStateWithheld.mockClear();
    const view = render(
      <GameProvider gameId="state-withheld" mode={mode} joinCode={mode === "online" ? "GAME01" : undefined}>
        <div />
      </GameProvider>,
    );
    await waitFor(() => {
      expect(nativeAdapters).toHaveLength(1);
      expect(gameStoreState.adapter).toBe(nativeAdapters[0]);
    });
    const nativeAdapter = nativeAdapters[0]!;
    const notice = { revision: 6, reason: "too large to send" };
    act(() => nativeAdapter.emit({ type: "stateDelivery", withheld: notice }));
    expect(multiplayerState.setStateWithheld).toHaveBeenLastCalledWith(notice);
    act(() => nativeAdapter.emit({
      type: "stateChanged", snapshot: { state: { waiting_for: { type: "Priority" } } }, events: [],
    }));
    expect(processRemoteUpdate).toHaveBeenCalled();
    expect(multiplayerState.setStateWithheld).toHaveBeenCalledTimes(1);
    act(() => nativeAdapter.emit({ type: "stateDelivery", withheld: null }));
    expect(multiplayerState.setStateWithheld).toHaveBeenLastCalledWith(null);

    act(() => nativeAdapter.emit({ type: "stateDelivery", withheld: notice }));
    view.unmount();
    expect(multiplayerState.setStateWithheld).toHaveBeenLastCalledWith(null);
    vi.mocked(processRemoteUpdate).mockReset();
  });

  async function expectNativeTerminalEvent(event: NativeAdapterEvent) {
    const onWsEvent = vi.fn();
    render(
      <GameProvider gameId="native-terminal" mode="ai" onWsEvent={onWsEvent}>
        <div />
      </GameProvider>,
    );

    // `native-ai` is set immediately before the game loop starts, so it is the
    // signal that the session is live — the point from which a terminal socket
    // event is a real lost connection rather than a setup failure.
    await waitFor(() => {
      expect(gameStoreState.setGameMode).toHaveBeenCalledWith("native-ai");
      expect(nativeAdapters).toHaveLength(1);
    });

    const nativeAdapter = nativeAdapters[0]!;
    nativeAdapter.emit(event);

    expect(nativeAdapter.dispose).toHaveBeenCalledOnce();
    expect(gameStoreState.adapter).toBeNull();
    expect(onWsEvent).toHaveBeenCalledWith(event);
  }

  it("disposes a native game and surfaces reconnect failure as terminal", async () => {
    await expectNativeTerminalEvent({ type: "reconnectFailed" });
  });

  // `requestRejected` needs its OWN forwarding branch, not a place in an
  // existing group: `stateChanged` and `gameOver` are handled inline and are
  // never forwarded, so before this change the only `onWsEvent` call in
  // `handleNativeEvent` was the terminal one. Adding the event to that branch
  // would have forwarded it AND destroyed the session — the opposite of the
  // point.
  it("forwards a refused request without disposing the native session", async () => {
    const onWsEvent = vi.fn();
    render(
      <GameProvider gameId="native-request-rejected" mode="ai" onWsEvent={onWsEvent}>
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(gameStoreState.setGameMode).toHaveBeenCalledWith("native-ai");
      expect(nativeAdapters).toHaveLength(1);
    });

    const nativeAdapter = nativeAdapters[0]!;
    const event = {
      type: "requestRejected" as const,
      reason: "There is no previous action of yours to take back",
    };
    nativeAdapter.emit(event);

    // Forwarded, so GamePage can toast it. This is the assertion that fails
    // if the new branch is omitted, and it is what the GamePage-level test
    // (which mocks GameProvider) cannot cover.
    expect(onWsEvent).toHaveBeenCalledWith(event);
    // …and the session survives. `expectNativeTerminalEvent` above asserts
    // the exact opposite of these two for `error`/`reconnectFailed` against
    // the same fixture, which is what makes them a real discrimination
    // rather than a property the harness has anyway.
    expect(nativeAdapter.dispose).not.toHaveBeenCalled();
    expect(gameStoreState.adapter).not.toBeNull();
  });

  it("disposes a native game and surfaces bridge errors as terminal", async () => {
    await expectNativeTerminalEvent({ type: "error", message: "WebSocket connection failed" });
  });

  it("forwards terminalDelivery, updates waitingFor to GameOver, and disposes the controller", async () => {
    const onWsEvent = vi.fn();
    render(
      <GameProvider gameId="native-terminal-delivery" mode="ai" onWsEvent={onWsEvent}>
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(gameStoreState.setGameMode).toHaveBeenCalledWith("native-ai");
      expect(nativeAdapters).toHaveLength(1);
    });

    const nativeAdapter = nativeAdapters[0]!;
    const delivery = {
      key: { game_code: "GAME01", generation: 1 },
      terminalRevision: 5,
      deliveryId: "del-1",
      credential: "cred-1",
      display: { winner: 0, reason: "Victory" },
    };
    const event = { type: "terminalDelivery" as const, delivery };
    const controllers = vi.mocked(createGameLoopController).mock.results;
    const latestController = controllers[controllers.length - 1]?.value;

    act(() => {
      nativeAdapter.emit(event);
    });

    expect(onWsEvent).toHaveBeenCalledWith(event);
    expect(gameStoreState.waitingFor).toEqual({
      type: "GameOver",
      data: { winner: 0 },
    });
    expect(latestController?.dispose).toHaveBeenCalled();
    expect(nativeAdapter.dispose).not.toHaveBeenCalled();
  });

  it("forwards gameOver, updates waitingFor to GameOver, and disposes the controller", async () => {
    const onWsEvent = vi.fn();
    render(
      <GameProvider gameId="native-game-over" mode="ai" onWsEvent={onWsEvent}>
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(gameStoreState.setGameMode).toHaveBeenCalledWith("native-ai");
      expect(nativeAdapters).toHaveLength(1);
    });

    const nativeAdapter = nativeAdapters[0]!;
    const event = { type: "gameOver" as const, winner: 1, reason: "opponentConceded" };
    const controllers = vi.mocked(createGameLoopController).mock.results;
    const latestController = controllers[controllers.length - 1]?.value;

    act(() => {
      nativeAdapter.emit(event);
    });

    expect(onWsEvent).toHaveBeenCalledWith(event);
    expect(gameStoreState.waitingFor).toEqual({
      type: "GameOver",
      data: { winner: 1 },
    });
    expect(latestController?.dispose).toHaveBeenCalled();
    expect(nativeAdapter.dispose).not.toHaveBeenCalled();
  });

  it("forwards terminalUnavailable without disposing the native session", async () => {
    const onWsEvent = vi.fn();
    render(
      <GameProvider gameId="native-terminal-unavailable" mode="ai" onWsEvent={onWsEvent}>
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(gameStoreState.setGameMode).toHaveBeenCalledWith("native-ai");
      expect(nativeAdapters).toHaveLength(1);
    });

    const nativeAdapter = nativeAdapters[0]!;
    const event = { type: "terminalUnavailable" as const, message: "Storage error" };

    act(() => {
      nativeAdapter.emit(event);
    });

    expect(onWsEvent).toHaveBeenCalledWith(event);
    expect(nativeAdapter.dispose).not.toHaveBeenCalled();
  });

  it("keeps a native setup failure off the terminal connection surface", async () => {
    // The socket dying during the native handshake emits a terminal event and
    // then rejects initialization. The rejection is handled by falling back to
    // WASM, so forwarding the event would leave GamePage's connection-lost
    // banner pinned over the local game that took over.
    const onWsEvent = vi.fn();
    nativeAdapterInitialize.mockImplementation(async () => {
      nativeAdapters[0]!.emit({ type: "reconnectFailed" });
      throw new Error("Connection closed before game started");
    });

    render(
      <GameProvider gameId="native-setup-failure" mode="ai" onWsEvent={onWsEvent}>
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(gameStoreState.setEngineMode).toHaveBeenCalledWith("wasm", expect.anything());
    });
    expect(wasmAdapters).toHaveLength(1);
    expect(gameStoreState.adapter).toBe(wasmAdapters[0]);
    expect(onWsEvent).not.toHaveBeenCalled();
    // Silent to the banner, but not silent to the player.
    expect(multiplayerState.showToast).toHaveBeenCalledWith(
      "Native engine unavailable — this game is running in-browser.",
    );
  });

  it("clears prompt overlays when a draft match unmounts", () => {
    gameStoreState.gameId = "draft-match";
    gameStoreState.adapter = {} as never;
    gameStoreState.gameState = {} as never;

    const view = render(
      <GameProvider gameId="draft-match" mode="draft-match">
        <div />
      </GameProvider>,
    );

    vi.mocked(clearPromptOverlayState).mockClear();
    view.unmount();

    expect(clearPromptOverlayState).toHaveBeenCalledOnce();
  });

  // `activePlayerId` is written only from a wire and had no clear, so it
  // outlived the game that assigned it and the NEXT wire-assigned game read the
  // previous game's seat until its own assignment landed. `SeatSource` does not
  // cover this: it is keyed on mode, not on session.
  it("drops the wire-assigned seat when a draft match unmounts", () => {
    gameStoreState.gameId = "draft-match";
    gameStoreState.adapter = {} as never;
    gameStoreState.gameState = {} as never;

    const view = render(
      <GameProvider gameId="draft-match" mode="draft-match">
        <div />
      </GameProvider>,
    );

    multiplayerState.setActivePlayerId.mockClear();
    view.unmount();

    expect(multiplayerState.setActivePlayerId).toHaveBeenCalledWith(null);
  });
});

describe("GameProvider online deck rejection", () => {
  it("surfaces only typed deck rejections from online initialization", async () => {
    const onWsEvent = vi.fn();
    nativeAdapterInitialize.mockRejectedValue(
      new AdapterError(AdapterErrorCode.DECK_REJECTED, "Invalid deck contents", false),
    );

    render(
      <GameProvider gameId="online-deck-rejected" mode="online" joinCode="ABC123" onWsEvent={onWsEvent}>
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(onWsEvent).toHaveBeenCalledWith({
        type: "deckRejected",
        reason: "Invalid deck contents",
      });
    });

    cleanup();
    onWsEvent.mockClear();
    const connectionStatusCallCount = multiplayerState.setConnectionStatus.mock.calls.length;
    nativeAdapterInitialize.mockRejectedValue(
      new AdapterError(
        AdapterErrorCode.ACTION_REJECTED,
        "Deck not legal for this format",
        true,
      ),
    );

    render(
      <GameProvider gameId="online-action-rejected" mode="online" joinCode="ABC123" onWsEvent={onWsEvent}>
        <div />
      </GameProvider>,
    );

    await waitFor(() => {
      expect(
        multiplayerState.setConnectionStatus.mock.calls.slice(connectionStatusCallCount),
      ).toContainEqual(["disconnected"]);
    });
    expect(onWsEvent).not.toHaveBeenCalledWith(expect.objectContaining({ type: "deckRejected" }));
  });
});
