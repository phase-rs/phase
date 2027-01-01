import { createElement, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { BrowserRouter, Route, Routes, useNavigate } from "react-router";
import "../../i18n";
import "../../index.css";
import { P2PGuestAdapter, P2PHostAdapter } from "../../adapter/p2p-adapter";
import { persistedGameStateView, type GameAction, type GameEvent, type PersistedGameState, type PhaseStop, type SubmitResult } from "../../adapter/types";
import { createHostSessionOwner, getHostAdapter, getSharedAdapter, WasmAdapter } from "../../adapter/wasm-adapter";
import type { AcceptedLimitedRegistrations } from "../../adapter/engine-worker-client";
import type { GameState } from "../../adapter/types";
import { formatMetadata } from "../../data/formatRegistry";
import { FakeDataConnection } from "../../network/__tests__/fakeDataConnection";
import type { PeerSession } from "../../network/peer";
import { decodeWireMessage, type P2PMessage } from "../../network/protocol";
import type { TransportConnection, TransportPeer } from "../../network/transport";
import { installPeerTransportSelector } from "../../network/transport";
import { useMultiplayerDraftStore, type DraftSessionOpenOutcome } from "../../stores/multiplayerDraftStore";
import type { PoolInput } from "../../adapter/draft-adapter";
import { TURN_CREDENTIALS_URL } from "../../network/connection";
import { getPlayerId } from "../../hooks/usePlayerId";
import { dispatchActionWithOutcome } from "../../game/dispatch";
import { PlayerHand } from "../../components/hand/PlayerHand";
import { CardFoilClockProvider } from "../../components/animation/cardVfx/CardFoilOverlay";
import { AppShell } from "../../components/chrome/AppShell";
import {
  ACTIVE_DECK_KEY, GAME_CHECKPOINTS_PREFIX, GAME_KEY_PREFIX, STORAGE_KEY_PREFIX,
  loadActiveDeck, loadSavedDeckFormat,
} from "../../constants/storage";
import { GamePage } from "../../pages/GamePage";
import { GameSetupPage } from "../../pages/GameSetupPage";
import { MenuPage } from "../../pages/MenuPage";
import { loadP2PTerminalResult, p2pFinalStateCommitment, type P2PTerminalResult } from "../../services/p2pTerminalResult";
import { GameProvider } from "../../providers/GameProvider";
import {
  loadCheckpoints, loadGame, loadGameStrict, saveCheckpoints, saveResumableGameStrict,
} from "../../services/gamePersistence";
import { loadActiveGame, useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";

interface Gate {
  promise: Promise<void>;
  resolve: () => void;
}

function gate(): Gate {
  let resolve!: () => void;
  const promise = new Promise<void>((done) => { resolve = done; });
  return { promise, resolve };
}

async function nextTurn(): Promise<void> {
  const turn = gate();
  setTimeout(turn.resolve, 0);
  await turn.promise;
}

function requirePremise(value: unknown, message: string): asserts value {
  if (!value) throw new Error(`Settlement proof premise: ${message}`);
}

async function until(predicate: () => boolean): Promise<void> {
  const deadline = performance.now() + 15_000;
  while (!predicate()) {
    if (performance.now() >= deadline) throw new Error("Settlement proof timed out waiting for its barrier");
    await new Promise((resolve) => setTimeout(resolve, 0));
  }
}

/** Only channel delivery is controlled. Host and guest run in separate browser
 * contexts, with independent IndexedDB, production PeerSession FIFOs and the
 * real WASM worker. Closing an endpoint does not notify its partner, allowing
 * inspection of bytes published after the old guest's terminal teardown. */
class BinaryConnection extends FakeDataConnection {
  get peer() { return this.remotePeer; }
  dropNextTerminal = false;
  droppedTerminals = 0;
  dropNextCompletion = false;
  readonly droppedCompletions: Array<{ requestId: number | undefined; revision: number | undefined }> = [];
  readonly relayedFrames: Array<{ type: P2PMessage["type"]; envelope: number }> = [];
  holdCompletionAcks = false;
  readonly heldCompletionAcks: Array<{ bytes: number[]; revision: number; completedRequestId: number }> = [];
  private forwardQueue: Promise<void> = Promise.resolve();
  private readonly openHandlers = new Set<() => void>();

  constructor(readonly remotePeer = "settlement-proof", private readonly relayName = "relaySettlementBytes") {
    super();
  }

  override on(event: string, handler: (...args: unknown[]) => void): this {
    if (event === "open") this.openHandlers.add(handler);
    return super.on(event, handler);
  }

  simulateOpen(): void {
    this.open = true;
    for (const handler of this.openHandlers) handler();
    this.openHandlers.clear();
  }

  async forwarded(): Promise<void> {
    await this.forwardQueue;
  }

  override send(data: unknown): void {
    requirePremise(data instanceof Uint8Array, "the production peer sends binary envelopes");
    super.send(data);
    const relay = Reflect.get(globalThis, this.relayName) as (bytes: number[]) => Promise<void>;
    // Inspect in wire order: a raw farewell must not overtake a gzipped receipt.
    // Await only decode/relay invocation here, not the remote game handler;
    // production state ACKs must remain free to bypass pending game work.
    this.forwardQueue = this.forwardQueue.then(async () => {
      const message = await decodeWireMessage(data);
      if (this.holdCompletionAcks && message.type === "state_ack" && message.completedRequestId !== undefined) {
        this.heldCompletionAcks.push({
          bytes: Array.from(data), revision: message.revision, completedRequestId: message.completedRequestId,
        });
        return;
      }
      if (this.dropNextCompletion && message.type === "state_update"
        && (message.requestId !== undefined || message.completedRequestId !== undefined)) {
        this.dropNextCompletion = false;
        this.droppedCompletions.push({
          requestId: message.completedRequestId ?? message.requestId,
          revision: message.revision,
        });
        // Channel acceptance succeeds, but the production guest decoder cannot
        // deliver this reply. An authenticated session must remain recoverable.
        this.pendingDecodes.push(relay([255]));
        return;
      }
      if (this.dropNextTerminal && message.type === "terminal_result") {
        this.dropNextTerminal = false;
        this.droppedTerminals += 1;
        return;
      }
      this.relayedFrames.push({ type: message.type, envelope: data[0] });
      this.pendingDecodes.push(relay(Array.from(data)));
    });
    this.pendingDecodes.push(this.forwardQueue);
  }
}

async function draftWorkerInitializersKeepTheSelectedFinish(): Promise<void> {
  const rats = "Typhoid Rats";
  const main_deck = [rats, ...Array<string>(39).fill("Forest")];
  const registration: AcceptedLimitedRegistrations = [{
    main_slots: [
      { kind: "physical", name: rats, printing: {
        set_code: "isd", collector_number: "120", finish: { foil: "standard" },
      } },
      ...Array.from({ length: 39 }, () => ({ kind: "virtual" as const })),
    ],
    sideboard: [{ name: rats, printing: { set_code: "isd", collector_number: "120", finish: "nonfoil" } }],
  }, null];
  const payload = {
    player: { main_deck, sideboard: [rats] },
    opponent: { main_deck: Array<string>(40).fill("Forest") },
  };
  const config = formatMetadata("Limited")!.default_config;
  for (const host of [false, true]) {
    const wasm = new WasmAdapter();
    try {
      await wasm.initialize();
      requirePremise(wasm.getEngineClient(), "draft proof is using the real worker");
      if (host) {
        await wasm.initializeMultiplayerHostGame(payload, config, 2, undefined, 0, undefined, undefined, registration);
      } else {
        await wasm.initializeGame(payload, config, 2, undefined, 0, undefined, registration);
      }
      const { state } = JSON.parse(await wasm.exportPersistenceState()) as { state: GameState };
      const copies = Object.values(state.objects).filter((object) =>
        object.owner === 0 && object.name === rats && (object.zone === "Library" || object.zone === "Hand"));
      requirePremise(copies.length === 1, "the selected Rat is in the live starting deck");
      const printing = copies[0].printing;
      requirePremise(
        printing?.set_code === "isd" && printing.collector_number === "120"
          && typeof printing.resolved_finish === "object" && printing.resolved_finish.foil === "standard",
        `the ${host ? "host" : "local"} worker retains the selected Rat's printing and foil finish`,
      );
    } finally {
      wasm.dispose();
    }
  }
}

Reflect.set(globalThis, "draftWorkerInitializersKeepTheSelectedFinish", draftWorkerInitializersKeepTheSelectedFinish);

const channel = new BinaryConnection();
const peer = { id: "settlement-proof", destroy() {} } as unknown as TransportPeer;
const deck = { player: { main_deck: Array<string>(40).fill("Mountain"), sideboard: [] } };
let farewellBytesReceived = false;
Reflect.set(globalThis, "receiveSettlementBytes", async (bytes: number[]) => {
  const payload = new Uint8Array(bytes);
  const delivery = channel.simulateData(payload);
  if (payload[0] === 0 && (await decodeWireMessage(payload)).type === "host_left") farewellBytesReceived = true;
  await delivery;
});

type GuestReport = {
  outcome: { status: string; error: string; events: GameEvent[] };
  order: string[];
  requestId?: number;
  acceptedTerminals: P2PTerminalResult[];
  receipts: P2PTerminalResult[];
  completions: number;
  stateAcks: Array<{ revision: number; completedRequestId?: number }>;
  terminalWireOrder: Array<{ type: string; envelope: number }>;
  roomClosures: string[];
  reconnectAttempts: number[];
  terminated: boolean;
};

function callGuest<T = void>(method: string, args: unknown[] = []): Promise<T> {
  const call = Reflect.get(globalThis, "callSettlementGuest") as (method: string, args: unknown[]) => Promise<T>;
  return call(method, args);
}

type GuestPreferencePoint = "guest-queued-preference" | "guest-queued-preference-lost-reply" | "guest-persist-preference" | "guest-persist-preference-lost-terminal";
type HostExitPoint = "completion-ack-host-exit" | "completion-ack-host-exit-before-ack" | "completion-ack-host-terminate" | "completion-ack-host-exit-timeout"
  | "completion-ack-host-terminate-timeout" | "completion-ack-host-exit-local-restore" | "completion-ack-host-exit-local-busy";

const localSaveGameId = "settlement-local-save";
const localResumeProofDeckName = "Local Resume Proof Deck";
const localResumeProofFormat = "Standard";
const localResumeProofFreshGameId = "fresh-launch-control";

interface LocalResumeProofState {
  gameId: string | null;
  life: number | undefined;
  newGames: number;
  boardPublished: boolean;
  historyLength: number;
  turnCheckpoints: number;
}

let localResumeProofRoot: Root | null = null;
let localResumeTargetUrl: string | null = null;
function unmountLocalResumeProof(): void {
  localResumeProofRoot?.unmount();
  localResumeProofRoot = null;
}

/** Home stand-in. A refused local save is retried by reopening its URL, or by
 *  Home once it offers Resume. */
function ResumeHome() {
  const navigate = useNavigate();
  return createElement("div", null,
    createElement("h1", null, "Home"),
    createElement("button", {
      type: "button",
      onClick: () => {
        if (localResumeTargetUrl) navigate(localResumeTargetUrl);
      },
    }, "Resume saved game"),
  );
}

function installLaunchableLocalDeck(): void {
  localStorage.setItem(STORAGE_KEY_PREFIX + localResumeProofDeckName, JSON.stringify({
    main: [{ name: "Mountain", count: 60 }], sideboard: [], format: localResumeProofFormat,
  }));
  localStorage.setItem(ACTIVE_DECK_KEY, localResumeProofDeckName);
  const deck = loadActiveDeck();
  requirePremise(deck?.main.length === 1 && deck.main[0]?.name === "Mountain" && deck.main[0]?.count === 60,
    "the active local deck loads through product storage");
  requirePremise(loadSavedDeckFormat(localResumeProofDeckName) === localResumeProofFormat,
    "the active local deck carries the direct setup format");
}

const newGameCounters = new WeakMap<WasmAdapter, { count: number }>();
function newGameCounter(wasm: WasmAdapter) {
  const existing = newGameCounters.get(wasm);
  if (existing) return existing;
  const counter = { count: 0 };
  newGameCounters.set(wasm, counter);
  const initialize = wasm.initializeGame.bind(wasm);
  wasm.initializeGame = (...args) => {
    counter.count += 1;
    return initialize(...args);
  };
  return counter;
}

function mountLocalResumeProof(wasm: WasmAdapter, home: ComponentType = ResumeHome) {
  const counter = newGameCounter(wasm);
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  localResumeProofRoot = root;
  root.render(createElement(BrowserRouter, { useTransitions: false },
    createElement(CardFoilClockProvider, null,
      createElement(Routes, null,
        createElement(Route, { element: createElement(AppShell) },
          createElement(Route, { path: "/setup", element: createElement(GameSetupPage) }),
          createElement(Route, { path: "/", element: createElement(home) }),
        ),
        createElement(Route, { path: "/game/:id", element: createElement(GamePage) }),
      ),
    ),
  ));

  const inspect = (): LocalResumeProofState => {
    const state = useGameStore.getState();
    return {
      gameId: state.gameId,
      life: state.gameState?.players[0].life,
      newGames: counter.count,
      boardPublished: state.gameState !== null,
      historyLength: state.stateHistory.length,
      turnCheckpoints: state.turnCheckpoints.length,
    };
  };
  Reflect.set(globalThis, "inspectLocalResumeProof", inspect);
  return inspect;
}

Reflect.set(globalThis, "openLocalResumeProof", async (
  failure: "engine" | "storage" | "card-data" | "continuation",
  invalidAbilityKey: string,
) => {
  let wasm = getSharedAdapter();
  const gameId = localSaveGameId;
  const { saved, checkpoints } = failure === "continuation"
    ? await seedContinuationRefusalSave(wasm, gameId)
    : await seedLocalSave(wasm);
  if (failure === "card-data") {
    wasm.dispose();
    wasm = getSharedAdapter();
    usePreferencesStore.getState().setLanguage("ja");
  }
  if (failure === "storage" || failure === "continuation") installLaunchableLocalDeck();
  const otherGameId = "other-local-save";
  await saveResumableGameStrict(otherGameId, checkpoints[0]);
  usePreferencesStore.setState(failure === "continuation"
    ? { priorityPassingMode: "Standard", phaseStops: [] }
    : { priorityPassingMode: "FullControl" });

  let expectedSave = saved;
  const read = IDBObjectStore.prototype.get;
  Reflect.set(globalThis, "restoreLocalResumeReads", () => { IDBObjectStore.prototype.get = read; });
  const failReads = () => {
    IDBObjectStore.prototype.get = function (this: IDBObjectStore, key) {
      if (key === GAME_KEY_PREFIX + gameId) throw new Error("Saved game temporarily unavailable");
      return read.call(this, key);
    };
  };
  Reflect.set(globalThis, "failLocalResumeReads", failReads);
  if (failure === "engine") {
    expectedSave = structuredClone(saved);
    Reflect.set(persistedGameStateView(expectedSave), "activated_abilities_this_turn", { [invalidAbilityKey]: 1 });
    await saveResumableGameStrict(gameId, expectedSave);
  } else if (failure === "storage") {
    failReads();
  }

  const gameUrl = failure === "continuation"
    ? `/game/${gameId}?mode=local&format=${localResumeProofFormat}`
    : `/game/${gameId}?mode=local`;
  localResumeTargetUrl = gameUrl;
  history.replaceState(null, "", "/");
  const inspect = mountLocalResumeProof(wasm);
  Reflect.set(globalThis, "retainedLocalResumeProof", async () => {
    const failedRead = IDBObjectStore.prototype.get;
    IDBObjectStore.prototype.get = read;
    try {
      return {
        save: JSON.stringify(await loadGameStrict(gameId)) === JSON.stringify(expectedSave),
        checkpoints: JSON.stringify(await loadCheckpoints(gameId)) === JSON.stringify(checkpoints),
        otherSave: JSON.stringify(await loadGameStrict(otherGameId)) === JSON.stringify(checkpoints[0]),
        ...inspect(),
      };
    } finally {
      IDBObjectStore.prototype.get = failedRead;
    }
  });
});

Reflect.set(globalThis, "openHomeImportProof", async () => {
  const wasm = getSharedAdapter();
  const { saved } = await seedLocalSave(wasm);
  await wasm.resetGameState();
  installLaunchableLocalDeck();
  const read = IDBObjectStore.prototype.get;
  // The write succeeds on Home; only the game route's read of it fails.
  IDBObjectStore.prototype.get = function (this: IDBObjectStore, key) {
    if (typeof key === "string" && key.startsWith(GAME_KEY_PREFIX) && location.pathname !== "/") {
      throw new Error("Saved game temporarily unavailable");
    }
    return read.call(this, key);
  };
  history.replaceState(null, "", "/");
  mountLocalResumeProof(wasm, MenuPage);
  Reflect.set(globalThis, "importedSaveSurvives", async () => {
    IDBObjectStore.prototype.get = read;
    const id = loadActiveGame()?.id;
    return id !== undefined && JSON.stringify(await loadGameStrict(id)) === JSON.stringify(saved);
  });
  return JSON.stringify(saved);
});

function hostFormatConfig() {
  return { ...formatMetadata("Limited")!.default_config, allow_debug_actions: true };
}

async function cleanHostPersistence(): Promise<PersistedGameState> {
  const seed = new WasmAdapter();
  try {
    await seed.initialize();
    await seed.initializeMultiplayerHostGame(
      { player: deck.player, opponent: deck.player }, hostFormatConfig(), 2, undefined, 0,
    );
    return JSON.parse(await seed.exportPersistenceState()) as PersistedGameState;
  } finally {
    seed.dispose();
  }
}

interface ContinuationHostReport {
  kind: "start" | "resume";
  sharedAdapter: boolean;
  sharedWorker: boolean;
  installed: boolean;
  waitingFor: string;
  error: string;
}

/** Start or resume a P2P host through the shared worker the refused local
 *  resume left installed. Failures are returned for the spec to assert on. */
async function hostAfterContinuationRefusal(kind: "start" | "resume"): Promise<ContinuationHostReport> {
  const hostAdapter = getHostAdapter();
  const shared = getSharedAdapter();
  const report: ContinuationHostReport = {
    kind,
    sharedAdapter: hostAdapter === shared,
    sharedWorker: shared.getEngineClient() !== null,
    installed: false,
    waitingFor: "",
    error: "",
  };
  const owner = createHostSessionOwner();
  let claimed = false;
  try {
    if (kind === "start") {
      await hostAdapter.initializeMultiplayerHostGame(
        { player: deck.player, opponent: deck.player }, hostFormatConfig(), 2, undefined, 0, owner,
      );
    } else {
      const saved = await cleanHostPersistence();
      await hostAdapter.resumeMultiplayerHostState(saved, owner);
    }
    claimed = true;
    report.installed = true;
    report.waitingFor = (await hostAdapter.getState()).waiting_for.type;
  } catch (error) {
    report.error = error instanceof Error ? error.message : String(error);
  } finally {
    if (claimed) {
      try {
        await hostAdapter.releaseHostSession(true, owner);
      } catch {
        // Teardown is not the subject; the install assertion above is.
      }
    }
  }
  return report;
}

Reflect.set(globalThis, "startHostAfterContinuationRefusal", () => hostAfterContinuationRefusal("start"));
Reflect.set(globalThis, "resumeHostAfterContinuationRefusal", () => hostAfterContinuationRefusal("resume"));

Reflect.set(globalThis, "openFreshLaunchControl", async () => {
  unmountLocalResumeProof();
  await nextTurn();
  installLaunchableLocalDeck();
  history.replaceState(null, "",
    `/game/${localResumeProofFreshGameId}?mode=local&format=${localResumeProofFormat}`);
  const inspect = mountLocalResumeProof(getSharedAdapter());
  await until(() => {
    const state = useGameStore.getState();
    return state.gameId === localResumeProofFreshGameId && state.gameState !== null;
  });
  return inspect();
});

Reflect.set(globalThis, "openLocalRematchReadProof", async () => {
  unmountLocalResumeProof();
  await nextTurn();
  const wasm = getSharedAdapter();
  installLaunchableLocalDeck();
  usePreferencesStore.setState({ priorityPassingMode: "FullControl" });
  const sourceId = "local-rematch-source";
  const search = `?format=${localResumeProofFormat}&difficulty=Medium&first=play`;
  requirePremise(!new URLSearchParams(search).has("mode"), "the rematch source is inferred local without a raw mode");
  history.replaceState(null, "", `/game/${sourceId}${search}`);
  mountLocalResumeProof(wasm);
  await until(() => useGameStore.getState().gameId === sourceId && useGameStore.getState().gameState !== null);

  const conceded = await dispatchActionWithOutcome({ type: "Concede", data: { player_id: 1 } }, 1);
  requirePremise(conceded.status === "applied", `the rematch source ends normally (${conceded.status})`);
  const rematchButton = () => Array.from(document.querySelectorAll("button"))
    .find((button) => button.textContent?.trim() === "Rematch");
  await until(() => Boolean(rematchButton()));
  const button = rematchButton();
  requirePremise(button, "the local game-over screen offers Rematch");

  const read = IDBObjectStore.prototype.get;
  let gameReads = 0;
  let checkpointReads = 0;
  const faultingRead = function (this: IDBObjectStore, key: IDBValidKey | IDBKeyRange) {
    if (typeof key === "string") {
      if (key.startsWith(GAME_KEY_PREFIX)) {
        gameReads += 1;
        throw new Error("Saved game temporarily unavailable");
      }
      if (key.startsWith(GAME_CHECKPOINTS_PREFIX)) {
        checkpointReads += 1;
        throw new Error("Checkpoint history temporarily unavailable");
      }
    }
    return read.call(this, key);
  };
  IDBObjectStore.prototype.get = faultingRead;
  const gamesBeforeRematch = newGameCounters.get(wasm)?.count ?? 0;
  button.click();
  await until(() => {
    const state = useGameStore.getState();
    return (state.gameId !== null && state.gameId !== sourceId && state.gameState !== null) ||
      location.pathname === "/setup";
  });
  const rematchState = useGameStore.getState();
  const rematchId = location.pathname === "/setup" ? null : rematchState.gameId;
  const historyState = history.state as { usr?: { freshAiGameId?: string } } | null;
  const report = {
    rematchId,
    rematchUrl: location.pathname + location.search,
    rematchNewGames: (newGameCounters.get(wasm)?.count ?? 0) - gamesBeforeRematch,
    rematchGameReads: gameReads,
    rematchCheckpointReads: checkpointReads,
    rematchRefused: location.pathname === "/setup",
    rematchMarker: historyState?.usr?.freshAiGameId ?? null,
    rematchSearchHasMode: new URLSearchParams(location.search).has("mode"),
    rematchLife: rematchId ? rematchState.gameState?.players[0].life ?? null : null,
  };
  if (!rematchId || report.rematchRefused) return report;

  Reflect.set(globalThis, "revisitLocalRematchProof", async () => {
    IDBObjectStore.prototype.get = read;
    await nextTurn();
    const saved = JSON.parse(await wasm.exportPersistenceState());
    await saveResumableGameStrict(rematchId, saved);
    await saveCheckpoints(rematchId, [JSON.parse(JSON.stringify(saved))]);
    const markerBeforeUnmount = (history.state as { usr?: { freshAiGameId?: string } } | null)?.usr?.freshAiGameId;
    const urlBeforeUnmount = location.pathname + location.search;
    unmountLocalResumeProof();
    await nextTurn();
    requirePremise(location.pathname + location.search === urlBeforeUnmount,
      "unmount leaves the rematch URL untouched");
    const expectedSaveJson = JSON.stringify(await loadGameStrict(rematchId));
    const expectedCheckpointsJson = JSON.stringify(await loadCheckpoints(rematchId));
    requirePremise(expectedSaveJson !== "null" && expectedCheckpointsJson !== "[]",
      "the rematch save and checkpoint are stored before the revisit");
    const markerAtRevisit = (history.state as { usr?: { freshAiGameId?: string } } | null)?.usr?.freshAiGameId;
    let revisitGameReads = 0;
    let revisitCheckpointReads = 0;
    const revisitFault = function (this: IDBObjectStore, key: IDBValidKey | IDBKeyRange) {
      if (typeof key === "string") {
        if (key.startsWith(GAME_KEY_PREFIX)) {
          revisitGameReads += 1;
          throw new Error("Saved game temporarily unavailable");
        }
        if (key.startsWith(GAME_CHECKPOINTS_PREFIX)) {
          revisitCheckpointReads += 1;
          throw new Error("Checkpoint history temporarily unavailable");
        }
      }
      return read.call(this, key);
    };
    IDBObjectStore.prototype.get = revisitFault;
    const gamesBeforeRevisit = newGameCounters.get(wasm)?.count ?? 0;
    mountLocalResumeProof(wasm);
    await until(() => location.pathname === "/setup" ||
      (useGameStore.getState().gameId === rematchId && useGameStore.getState().gameState !== null));
    const revisitState = useGameStore.getState();
    const revisitHistoryState = history.state as { usr?: { setupError?: string } } | null;
    const revisitReport = {
      revisitMarker: markerAtRevisit,
      markerBeforeUnmount,
      revisitGameReads,
      revisitCheckpointReads,
      revisitRefused: location.pathname === "/setup",
      revisitNewGames: (newGameCounters.get(wasm)?.count ?? 0) - gamesBeforeRevisit,
      revisitGameId: revisitState.gameId,
      revisitLife: revisitState.gameState?.players[0].life ?? null,
      revisitBoardPublished: revisitState.gameState !== null,
      revisitTurnCheckpoints: revisitState.turnCheckpoints.length,
      revisitHistoryLength: revisitState.stateHistory.length,
      revisitSetupPath: location.pathname,
      revisitSetupError: revisitHistoryState?.usr?.setupError ?? null,
      revisitSaveUnchanged: false,
      revisitCheckpointsUnchanged: false,
    };
    IDBObjectStore.prototype.get = read;
    try {
      revisitReport.revisitSaveUnchanged = JSON.stringify(await loadGameStrict(rematchId)) === expectedSaveJson;
      revisitReport.revisitCheckpointsUnchanged = JSON.stringify(await loadCheckpoints(rematchId)) === expectedCheckpointsJson;
    } finally {
      IDBObjectStore.prototype.get = revisitFault;
    }
    return revisitReport;
  });
  return report;
});

async function initializeLocalDebugGame(wasm: WasmAdapter) {
  await wasm.initialize();
  const worker = wasm.getEngineClient();
  requirePremise(worker, "the shared-worker path is active, not main-thread fallback");
  const config = { ...formatMetadata("Limited")!.default_config, allow_debug_actions: true };
  await wasm.initializeGame({ player: deck.player, opponent: deck.player }, config, 2, undefined, 0);
  for (let step = 0; step < 8; step++) {
    const waiting = (await wasm.getState()).waiting_for;
    if (waiting.type === "Priority") break;
    if (waiting.type === "MulliganDecision") {
      const player = waiting.data.pending.find((candidate) =>
        !waiting.data.declared?.some((declared) => declared.player === candidate.player));
      requirePremise(player, "a local mulligan seat is undeclared");
      await wasm.submitAction({ type: "MulliganDecision", data: { choice: { type: "Keep" } } }, player.player);
    } else if (waiting.type === "ChooseStartingPlayer") {
      await wasm.submitAction({ type: "ChooseStartingPlayer", data: { player: 0 } }, waiting.data.player);
    } else throw new Error(`Unexpected local opening decision: ${waiting.type}`);
  }
  requirePremise((await wasm.getState()).waiting_for.type === "Priority", "the local save is a live priority decision");
  return worker;
}

async function seedLocalSave(wasm: WasmAdapter) {
  const gameId = localSaveGameId;
  const worker = await initializeLocalDebugGame(wasm);
  const checkpoint = JSON.parse(await wasm.exportPersistenceState());
  await wasm.submitAction({ type: "Debug", data: { type: "SetLife", data: { player_id: 0, life: 17 } } }, 0);
  const saved = JSON.parse(await wasm.exportPersistenceState());
  await saveResumableGameStrict(gameId, saved);
  await saveCheckpoints(gameId, [checkpoint]);
  const checkpoints = await loadCheckpoints(gameId);
  requirePremise(checkpoints.length === 1 && await loadGame(gameId), "save and undo checkpoint exist in IndexedDB before hosting");
  await wasm.resetGameState();
  return { saved, checkpoints, worker };
}

async function seedContinuationRefusalSave(wasm: WasmAdapter, gameId: string) {
  const worker = await initializeLocalDebugGame(wasm);
  await wasm.submitAction({ type: "SetPriorityPassingMode", data: { mode: "FullControl" } }, 0);
  await wasm.submitAction({ type: "Debug", data: { type: "CreateCard", data: {
    card_name: "Tune the Narrative", owner: 0, zone: "Hand", run_etb: false, nonlegendary: false, creation_kind: "Card", count: 1,
  } } }, 0);
  const created = await wasm.getState();
  const spell = Object.values(created.objects).find((object) =>
    object.owner === 0 && object.zone === "Hand" && object.name === "Tune the Narrative");
  requirePremise(spell, "Tune the Narrative is in player 0's hand");
  await wasm.submitAction({ type: "Debug", data: { type: "AddMana", data: { player_id: 0, mana: ["Blue"] } } }, 0);
  await wasm.submitAction({ type: "CastSpell", data: { object_id: spell.id, card_id: spell.card_id, targets: [] } }, 0);
  const cast = await wasm.getState();
  requirePremise(cast.waiting_for.type === "Priority" && cast.stack.length === 1,
    `the full-control cast holds one spell on the stack (${cast.waiting_for.type}, ${cast.stack.length})`);
  await wasm.submitAction({ type: "BeginResolveAll", data: { max_resolutions: 0, scope: { type: "Shared" } } }, 0);
  const consent = await wasm.getState();
  const consentWaiting = consent.waiting_for;
  if (consentWaiting.type !== "ResolveAllConsent") {
    throw new Error(`Expected shared Resolve All consent, got ${consentWaiting.type}`);
  }
  await wasm.submitAction({
    type: "RespondResolveAllConsent",
    data: { epoch: consentWaiting.data.epoch, decision: { type: "Grant" } },
  }, 1);
  const granted = await wasm.getState();
  requirePremise(granted.waiting_for.type === "Priority" && granted.stack.length === 1,
    `the granted shared session stays paused on its stack entry (${granted.waiting_for.type}, ${granted.stack.length})`);
  const persisted = JSON.parse(await wasm.exportPersistenceState());
  const checkpoint = JSON.parse(JSON.stringify(persisted));
  const view = persistedGameStateView(persisted);
  // Seed the storage boundary directly; the recovery UX must preserve even
  // a save whose pending printed spell would overflow on continuation.
  view.players[0].energy = 0xffffffff;
  Reflect.set(view, "priority_passing_modes", {});
  await saveResumableGameStrict(gameId, persisted);
  await saveCheckpoints(gameId, [checkpoint]);
  const checkpoints = await loadCheckpoints(gameId);
  requirePremise(checkpoints.length === 1 && await loadGame(gameId),
    "continuation save and checkpoint exist in IndexedDB");
  await wasm.resetGameState();
  return { saved: persisted, checkpoints, worker };
}

/** A valid, distinct local game saved by the shared worker before it hosts P2P. */
async function prepareLocalSave(wasm: WasmAdapter) {
  requirePremise(wasm === getSharedAdapter(), "the memory-constrained host uses the local singleton");
  const gameId = localSaveGameId;
  const { checkpoints, worker } = await seedLocalSave(wasm);
  let root: Root | null = null;
  const report = {
    sharedWorker: true,
    status: "pending",
    error: "",
    drainOpenAtRestore: false,
    completionAckHeldAtRestore: false,
    resumedLife: null as number | null,
    savedLife: null as number | null,
    checkpointsPreserved: false,
    workerSurvived: false,
    localLifeAfterDrain: null as number | null,
  };
  return {
    report,
    mount: async () => {
      usePreferencesStore.setState({ priorityPassingMode: "FullControl" });
      history.replaceState(null, "", `/game/${gameId}?mode=local`);
      const container = document.createElement("div");
      document.body.append(container);
      root = createRoot(container);
      root.render(createElement(GameProvider, {
        gameId: location.pathname.split("/")[2],
        mode: "local",
        children: createElement("p", null, "Saved local game"),
        onNoDeck: (reason) => {
          report.error = reason ?? "";
          report.status = "refused";
        },
        onResumeFailed: (reason) => {
          report.error = reason;
          report.status = "refused";
        },
      }));
      await until(() => report.status !== "pending" || useGameStore.getState().gameId === gameId);
      if (report.status === "pending") report.status = "resumed";
      const state = useGameStore.getState();
      report.resumedLife = state.gameId === gameId ? state.gameState?.players[0].life ?? null : null;
      await nextTurn();
      const retained = await loadGame(gameId);
      report.savedLife = retained ? persistedGameStateView(retained).players[0].life : null;
      report.checkpointsPreserved = JSON.stringify(await loadCheckpoints(gameId)) === JSON.stringify(checkpoints);
      report.workerSurvived = wasm.getEngineClient() === worker;
    },
    afterDrain: async () => {
      report.localLifeAfterDrain = (await wasm.getState()).players[0].life;
    },
    unmount: () => {
      root?.unmount();
      root = null;
    },
  };
}

/** Hold a real IndexedDB lock, not a replacement persistence implementation.
 * The host's terminal read queues behind it only after the closing check and
 * hash have run. All reads/writes proceed normally when the lock is released. */
async function holdTerminalPersistence() {
  const name = "phase-p2p-terminal";
  const database = await new Promise<IDBDatabase>((resolve, reject) => {
    const open = indexedDB.open(name);
    open.onupgradeneeded = () => open.result.createObjectStore(name);
    open.onsuccess = () => resolve(open.result);
    open.onerror = () => reject(open.error);
  });
  const lock = database.transaction(name, "readwrite");
  let holding = true;
  const finished = new Promise<void>((resolve, reject) => {
    lock.oncomplete = () => resolve();
    lock.onabort = () => reject(lock.error);
    lock.onerror = () => reject(lock.error);
  });
  const keepAlive = () => {
    if (holding) lock.objectStore(name).get("settlement-proof-lock").onsuccess = keepAlive;
  };
  keepAlive();
  const entered = gate();
  const original = IDBDatabase.prototype.transaction;
  IDBDatabase.prototype.transaction = function (this: IDBDatabase, storeNames: string | string[], mode?: IDBTransactionMode, options?: IDBTransactionOptions) {
    const transaction = original.call(this, storeNames, mode, options);
    if (this !== database && this.name === name) entered.resolve();
    return transaction;
  };
  return {
    entered: entered.promise,
    release: async () => {
      holding = false;
      IDBDatabase.prototype.transaction = original;
      await finished;
      database.close();
    },
  };
}

Reflect.set(globalThis, "initializeSettlementGuest", async (seat = 1, deckSize = 40) => {
  const guestDeck = { player: { ...deck.player, main_deck: Array<string>(deckSize).fill("Mountain") } };
  const guest = new P2PGuestAdapter(guestDeck, peer, "settlement-proof", channel as unknown as TransportConnection);
  const terminal = gate();
  const terminalAttempt = gate();
  const acceptedTerminals: P2PTerminalResult[] = [];
  const order: string[] = [];
  const outcome = { status: "pending", error: "", events: [] as GameEvent[] };
  let submission: Promise<void> | null = null;
  let completions = 0;
  const roomClosures: string[] = [];
  const reconnectAttempts: number[] = [];
  let heldDecode: Gate | null = null;
  let decodeEntered: Gate | null = null;
  let decodePending = false;
  let restoreInflater = () => {};
  let replacement: BinaryConnection | null = null;
  const reconnectFinished = gate();
  let reconnectStatus = "pending";
  let reconnectError = "";
  const replacementOutcome = { status: "pending", error: "", events: [] as GameEvent[] };
  let replacementSubmission: Promise<void> | null = null;
  const startSubmission = (action: GameAction, actor: number) => {
    channel.sent.length = 0;
    submission = guest.submitAction(action, actor).then((result) => {
      completions += 1;
      outcome.status = "resolved";
      outcome.events = result.events;
      order.push("resolved");
    }, (error: unknown) => {
      outcome.status = "rejected";
      outcome.error = error instanceof Error ? error.message : String(error);
      order.push("rejected");
    });
  };
  guest.onEvent((event) => {
    if (event.type === "gameOver") roomClosures.push(event.reason);
    if (event.type === "reconnecting") reconnectAttempts.push(event.attempt);
    if (replacement && event.type === "bootstrapDelivered") {
      reconnectStatus = "resumed";
      reconnectFinished.resolve();
    }
    if (replacement && event.type === "reconnectFailed") {
      reconnectStatus = "rejected";
      reconnectError = event.reason;
      reconnectFinished.resolve();
    }
    if (event.type === "terminalResult") {
      acceptedTerminals.push(event.result);
      terminalAttempt.resolve();
      order.push("terminal");
      terminal.resolve();
    }
    if (event.type === "terminalUnavailable") terminalAttempt.resolve();
  });
  Reflect.set(globalThis, "settlementGuest", {
    enableReconnect: (maxDials = 1) => {
      // Only the transport is replaced. The production guest owns its one-second
      // backoff, dial, token-bearing handshake and replacement authentication.
      let dials = 0;
      Reflect.set(peer, "connect", () => {
        requirePremise(++dials <= maxDials, `at most ${maxDials} automatic redials are needed`);
        const connection = new BinaryConnection();
        connection.open = false;
        replacement = connection;
        Reflect.set(globalThis, "receiveSettlementBytes", (bytes: number[]) =>
          connection.simulateData(new Uint8Array(bytes)));
        const open = Reflect.get(globalThis, "openSettlementReplacement") as () => Promise<void>;
        void open().then(() => connection.simulateOpen());
        return connection;
      });
    },
    waitReconnect: async () => {
      await reconnectFinished.promise;
      return { status: reconnectStatus, error: reconnectError };
    },
    closeReplacementChannel: () => {
      requirePremise(replacement, "an automatic redial exists before its transport closes");
      replacement.simulateClose();
    },
    reconnectReport: async () => ({
      status: reconnectStatus, error: reconnectError,
      life: (await guest.getState()).players[seat].life,
      terminated: Reflect.get(guest, "terminated") === true,
      reconnectAttempts: [...reconnectAttempts],
    }),
    startReplacementPreference: (stops: PhaseStop[]) => {
      requirePremise(reconnectStatus === "resumed", "the replacement is authenticated before submission");
      replacementSubmission = guest.submitAction({ type: "SetPhaseStops", data: { stops } }, seat).then((result) => {
        replacementOutcome.status = "resolved";
        replacementOutcome.events = result.events;
      }, (error: unknown) => {
        replacementOutcome.status = "rejected";
        replacementOutcome.error = error instanceof Error ? error.message : String(error);
      });
    },
    waitReplacementSubmission: () => replacementSubmission,
    replacementReport: async () => {
      const state = await guest.getState();
      // FakeDataConnection stores the real codec's decoded outbound frames.
      const frames = replacement!.sent as P2PMessage[];
      return {
        outcome: { ...replacementOutcome },
        requestId: frames.find((message) => message.type === "action")?.requestId,
        life: state.players[seat].life,
        terminated: Reflect.get(guest, "terminated") === true,
        reconnectAttempts: [...reconnectAttempts],
      };
    },
    initializeGame: () => guest.initializeGame(),
    submitAction: (action: GameAction, actor: number) => guest.submitAction(action, actor),
    startPass: () => startSubmission({ type: "PassPriority" }, seat),
    startPreference: (stops: PhaseStop[]) => startSubmission({ type: "SetPhaseStops", data: { stops } }, seat),
    waitSubmission: async () => {
      await submission;
      await channel.getSentMessages();
    },
    waitTerminal: () => terminal.promise,
    waitTerminalAttempt: () => terminalAttempt.promise,
    holdCompletionAcks: () => { channel.holdCompletionAcks = true; },
    holdNextDecode: () => {
      const NativeInflater = globalThis.DecompressionStream;
      heldDecode = gate();
      decodeEntered = gate();
      restoreInflater = () => { Reflect.set(globalThis, "DecompressionStream", NativeInflater); };
      Reflect.set(globalThis, "DecompressionStream", class {
        readonly writable: WritableStream<BufferSource>;
        readonly readable: ReadableStream<Uint8Array>;
        constructor(format: CompressionFormat) {
          restoreInflater();
          const inflater = new NativeInflater(format);
          this.writable = inflater.writable;
          this.readable = inflater.readable.pipeThrough(new TransformStream<Uint8Array, Uint8Array>({
            async transform(chunk, controller) {
              decodePending = true;
              decodeEntered!.resolve();
              await heldDecode!.promise;
              controller.enqueue(chunk);
            },
            flush() { decodePending = false; },
          }));
        }
      });
    },
    waitHeldDecode: () => decodeEntered!.promise,
    closeBeforeDecode: async () => {
      await until(() => farewellBytesReceived);
      requirePremise(decodePending && roomClosures.length === 0, "farewell bytes reached the receive FIFO behind a pending real gzip decode");
      channel.simulateClose();
      await nextTurn();
      const report = {
        farewellBytesReceived, decodePendingAtClose: decodePending,
        transportClosedBeforeRelease: !channel.open,
        closuresBeforeRelease: [...roomClosures],
        reconnectsBeforeRelease: [...reconnectAttempts],
      };
      heldDecode!.resolve();
      return report;
    },
    heldCompletionAcks: () => channel.heldCompletionAcks.map(({ revision, completedRequestId }) => ({ revision, completedRequestId })),
    releaseCompletionAcks: async () => {
      channel.holdCompletionAcks = false;
      const relay = Reflect.get(globalThis, "relaySettlementBytes") as (bytes: number[]) => Promise<void>;
      for (const { bytes } of channel.heldCompletionAcks.splice(0)) await relay(bytes);
    },
    finalBoardCommitment: async () => p2pFinalStateCommitment(await guest.getState()),
    phaseStops: async () => (await guest.getState()).phase_stops?.[1] ?? [],
    retainedTerminal: (key: P2PTerminalResult["key"]) => loadP2PTerminalResult(key),
    closeChannel: () => channel.simulateClose(),
    drain: async () => {
      if (acceptedTerminals.length > 0) {
        // terminate() queues its farewell after the receipt. Wait for its
        // encode too, then drain both real remote deliveries before reporting.
        await until(() => channel.relayedFrames.some((frame) => frame.type === "disconnect"));
      }
      await channel.getSentMessages();
    },
    report: (): GuestReport => {
      const request = (channel.sent as P2PMessage[]).find((frame) => frame.type === "action");
      const receipts = (channel.sent as P2PMessage[])
        .filter((frame) => frame.type === "terminal_result_receipt")
        .map((frame) => frame.result);
      const stateAcks = (channel.sent as P2PMessage[]).filter((frame) => frame.type === "state_ack");
      const terminalWireOrder = channel.relayedFrames.filter((frame) =>
        frame.type === "terminal_result_receipt" || frame.type === "disconnect");
      return {
        outcome, order, acceptedTerminals, receipts, completions, stateAcks, terminalWireOrder,
        roomClosures, reconnectAttempts,
        terminated: Reflect.get(guest, "terminated") === true,
        requestId: request?.type === "action" ? request.requestId : undefined,
      };
    },
    dispose: () => {
      Reflect.deleteProperty(peer, "connect");
      restoreInflater();
      heldDecode?.resolve();
      guest.dispose();
    },
  });
  await guest.initialize();
});

/** Schedule the production sweep explicitly so it cannot recover the dropped
 * statement before the queued preference has had its turn in the FIFO. */
async function runQueuedPreferenceProof(
  host: P2PHostAdapter,
  wasm: WasmAdapter,
  hostChannel: BinaryConnection,
  oracleText: string,
) {
  const delivery = host as unknown as {
    deliveryQueue: Promise<void>;
    redeliveryTimer: number | null;
    queueLaggingRedeliveries(): void;
    terminalResultReceipts: Set<number>;
    settlementEchoes: Map<number, unknown>;
  };
  window.clearInterval(delivery.redeliveryTimer ?? undefined);
  delivery.redeliveryTimer = null;
  const originalSnapshot = wasm.getSnapshot.bind(wasm);
  const closingReadEntered = gate();
  const releaseClosingRead = gate();
  let holdClosingRead = true;
  wasm.getSnapshot = async () => {
    if (holdClosingRead) {
      holdClosingRead = false;
      closingReadEntered.resolve();
      await releaseClosingRead.promise;
    }
    return originalSnapshot();
  };
  try {
    const hostPass = host.submitAction({ type: "PassPriority" }, 0);
    void hostPass.catch(() => {});
    await closingReadEntered.promise;
    const before = (await originalSnapshot()).state;
    requirePremise(before.waiting_for.type === "Priority" && before.waiting_for.data.player === 1, "the host pass has given the guest priority while its closing read is held");
    requirePremise(before.players[1].life === 3 && before.stack.length === 1, "the guest still faces the unresolved lethal Bolt");
    await hostChannel.getSentMessages();
    hostChannel.sent.length = 0;
    const passEvents: GameEvent[] = [];
    host.onEvent((event) => {
      if (event.type === "stateChanged") passEvents.push(...event.events);
    });

    const hostPassQueue = delivery.deliveryQueue;
    await callGuest("startPass");
    await until(() => delivery.deliveryQueue !== hostPassQueue);
    const finishingQueue = delivery.deliveryQueue;
    const finished = (await originalSnapshot()).state;
    requirePremise(finished.waiting_for.type === "GameOver" && finished.waiting_for.data.winner === 0, "the guest's real pass resolved lethal Bolt before its publication");
    requirePremise(finished.players[1].life === 0 && finished.stack.length === 0, "Bolt dealt exactly 3 damage and left the stack");
    const stopsBefore = finished.phase_stops?.[0] ?? [];
    const stops: PhaseStop[] = stopsBefore.length === 0 ? [{ phase: "End", scope: "AllTurns" }] : [];
    const preference = host.submitAction({ type: "SetPhaseStops", data: { stops } }, 0);
    void preference.catch(() => {});
    await until(() => delivery.deliveryQueue !== finishingQueue);
    const afterPreference = (await originalSnapshot()).state;
    const stopsAfter = afterPreference.phase_stops?.[0] ?? [];
    requirePremise(JSON.stringify(stopsAfter) === JSON.stringify(stops) && JSON.stringify(stopsAfter) !== JSON.stringify(stopsBefore), "the changed phase stop applied and queued behind the finishing publication");
    requirePremise(afterPreference.waiting_for.type === "GameOver" && afterPreference.players[1].life === 0 && afterPreference.stack.length === 0, "the queued preference leaves the lethal resolution intact");
    const publicationsBeforeRelease = ((await hostChannel.getSentMessages()) as P2PMessage[])
      .filter((frame) => frame.type === "state_update" || frame.type === "terminal_result").length;
    requirePremise(publicationsBeforeRelease === 0, "both publications are still blocked behind the host pass's closing read");
    const statusBeforeFinalPublication = (await callGuest<GuestReport>("report")).outcome.status;
    requirePremise(statusBeforeFinalPublication === "pending", "the lethal pass still awaits its correlated publication");

    hostChannel.dropNextTerminal = true;
    releaseClosingRead.resolve();
    await Promise.all([hostPass, preference]);
    await callGuest("waitSubmission");
    // Healthy completion ACKs drive terminal delivery; do not supply progress
    // from the test. Only the deliberately lost statement needs the sweep.
    await callGuest("drain");
    await until(() => !delivery.settlementEchoes.has(1));
    await delivery.deliveryQueue;
    const beforeRecovery = [...await hostChannel.getSentMessages()] as P2PMessage[];
    const firstTerminal = beforeRecovery.find((frame) => frame.type === "terminal_result");
    requirePremise(firstTerminal?.type === "terminal_result" && hostChannel.droppedTerminals === 1, "only the first production terminal statement was dropped");
    const settled = await callGuest<GuestReport>("report");
    const finalBoardCommitment = await callGuest<string>("finalBoardCommitment");

    // This is the interval's real callback, including nomination, the delivery
    // FIFO, reconnectHandoff, terminal validation and recipient-bound replay.
    delivery.queueLaggingRedeliveries();
    await delivery.deliveryQueue;
    const frames = (await hostChannel.getSentMessages()) as P2PMessage[];
    const recoveryFrames = frames.slice(beforeRecovery.length);
    if (recoveryFrames.some((frame) => frame.type === "terminal_result")) {
      // Observe acceptance OR rejection; a bad binding must fail assertions,
      // not leave this proof waiting forever for a successful terminal.
      await callGuest("waitTerminalAttempt");
      await callGuest("waitSubmission");
    }
    await callGuest("drain");
    const { outcome, order, requestId, acceptedTerminals, receipts, terminalWireOrder } = await callGuest<GuestReport>("report");
    requirePremise(requestId !== undefined, "the guest sent the pass through the production binary decoder");
    const answer = frames.find((frame) => frame.type === "state_update" && frame.requestId === requestId);
    const recoveryBoard = recoveryFrames.find((frame) => frame.type === "state_update");
    const statements = frames.filter((frame) => frame.type === "terminal_result");
    return {
      oracleText,
      before: { life: before.players[1].life, stack: before.stack.length, waiting: before.waiting_for },
      finished: { life: finished.players[1].life, stack: finished.stack.length, waiting: finished.waiting_for },
      passEvents,
      laterPreference: null,
      prematureTerminals: publicationsBeforeRelease,
      statusBeforeFinalPublication,
      zeroCountResults: [],
      zeroCountPublications: 0,
      outcome,
      order,
      answerRevision: answer?.type === "state_update" ? answer.revision : null,
      answerWaiting: answer?.type === "state_update" ? answer.state.waiting_for : null,
      answerCommitment: answer?.type === "state_update" ? await p2pFinalStateCommitment(answer.state) : null,
      terminalCommitments: statements.map((frame) => frame.result.finalStateCommitment),
      terminalRevisions: statements.map((frame) => frame.result.revision),
      answerIndex: frames.indexOf(answer!),
      terminalIndex: frames.findIndex((frame) => frame.type === "terminal_result"),
      recovery: {
        stopsBefore,
        stopsAfter,
        publicationsBeforeRelease,
        droppedTerminals: hostChannel.droppedTerminals,
        statusBeforeRecovery: settled.outcome.status,
        orderBeforeRecovery: settled.order,
        publishedRevisions: beforeRecovery.filter((frame) => frame.type === "state_update").map((frame) => frame.revision),
        revision: recoveryBoard?.type === "state_update" ? recoveryBoard.revision : null,
        commitment: recoveryBoard?.type === "state_update" ? await p2pFinalStateCommitment(recoveryBoard.state) : null,
        finalBoardCommitment,
        issuedTerminal: firstTerminal.result,
        acceptedTerminals,
        receipts,
        hostAcknowledged: delivery.terminalResultReceipts.has(1),
        terminalWireOrder,
      },
    };
  } finally {
    releaseClosingRead.resolve();
    wasm.getSnapshot = originalSnapshot;
  }
}

/** The guest owns the preference, while the host owns the lethal pass. That
 * leaves the guest's production receive FIFO free to admit the preference. */
async function runGuestPreferenceProof(
  host: P2PHostAdapter,
  wasm: WasmAdapter,
  hostChannel: BinaryConnection,
  oracleText: string,
  point: GuestPreferencePoint,
) {
  const delivery = host as unknown as {
    deliveryQueue: Promise<void>;
    redeliveryTimer: number | null;
    queueLaggingRedeliveries(): void;
    terminalResultReceipts: Set<number>;
    gameRunState: string;
    terminalResult: P2PTerminalResult | null;
    settlementIngress: Map<number, unknown>;
    settlementEchoes: Map<number, { requestId: number; revision: number; session: unknown }>;
    guestSessions: Map<number, unknown>;
    guestAckedRevisions: Map<number, number>;
  };
  // Re-read asynchronously mutated host state without carrying the earlier
  // terminal-null premise's narrowing across delivery awaits.
  const terminalRevision = (): number | undefined => delivery.terminalResult?.revision;
  window.clearInterval(delivery.redeliveryTimer ?? undefined);
  delivery.redeliveryTimer = null;
  const dropReply = point === "guest-queued-preference-lost-reply";
  const queued = point === "guest-queued-preference" || dropReply;
  const dropTerminal = !dropReply && point !== "guest-persist-preference";
  const originalSnapshot = wasm.getSnapshot.bind(wasm);
  const closingReadEntered = gate();
  const releaseClosingRead = gate();
  const persistence = queued ? null : await holdTerminalPersistence();
  let holdClosingRead = queued;
  wasm.getSnapshot = async () => {
    if (holdClosingRead) {
      holdClosingRead = false;
      closingReadEntered.resolve();
      await releaseClosingRead.promise;
    }
    return originalSnapshot();
  };
  try {
    const before = (await originalSnapshot()).state;
    requirePremise(before.waiting_for.type === "Priority" && before.waiting_for.data.player === 0, "the host has the final priority pass");
    requirePremise(before.players[0].life === 3 && before.stack.length === 1, "the host faces the guest's unresolved lethal Bolt");
    await hostChannel.getSentMessages();
    hostChannel.sent.length = 0;
    let ambient: Promise<SubmitResult> | null = null;
    let ambientBoardBeforeBarrier: { life: number; stack: number; waiting: unknown } | null = null;
    if (queued) {
      ambient = host.submitAction({ type: "SetPhaseStops", data: { stops: [] } }, 0);
      void ambient.catch(() => {});
      await closingReadEntered.promise;
      // Fan-out precedes the closing read. Verify/drain that pre-lethal board
      // before measuring the two publications blocked behind this gate.
      const ambientFrames = ((await hostChannel.getSentMessages()) as P2PMessage[])
        .filter((frame) => frame.type === "state_update" || frame.type === "terminal_result");
      const ambientPublication = ambientFrames[0];
      requirePremise(ambientFrames.length === 1 && ambientPublication?.type === "state_update", "the earlier preference published only its nonterminal board before the closing-read barrier");
      const ambientState = ambientPublication.state;
      requirePremise(ambientState.waiting_for.type === "Priority" && ambientState.waiting_for.data.player === 0 && ambientState.players[0].life === 3 && ambientState.stack.length === 1, "the ambient board still has host priority and the unresolved lethal Bolt");
      requirePremise(await callGuest<string>("finalBoardCommitment") === await p2pFinalStateCommitment(ambientState), "the guest cached the ambient board before the lethal pass was queued");
      ambientBoardBeforeBarrier = { life: ambientState.players[0].life, stack: ambientState.stack.length, waiting: ambientState.waiting_for };
      hostChannel.sent.length = 0;
    }
    const earlierQueue = delivery.deliveryQueue;
    const hostPass = host.submitAction({ type: "PassPriority" }, 0);
    void hostPass.catch(() => {});
    if (queued) await until(() => delivery.deliveryQueue !== earlierQueue);
    else await persistence!.entered;
    const finishingQueue = delivery.deliveryQueue;
    const finished = (await wasm.getViewerSnapshot(1)).state;
    requirePremise(finished.waiting_for.type === "GameOver" && finished.waiting_for.data.winner === 1, "the host's real pass resolved the guest's lethal Bolt");
    requirePremise(finished.players[0].life === 0 && finished.stack.length === 0, "Bolt dealt exactly 3 damage and left the stack");
    const stopsBefore = finished.phase_stops?.[1] ?? [];
    const cachedStopsBefore = await callGuest<PhaseStop[]>("phaseStops");
    const framesBeforePreference = (await hostChannel.getSentMessages()) as P2PMessage[];
    const boardsBeforePreference = framesBeforePreference.filter((frame) => frame.type === "state_update");
    const cachedBoardBeforePreference = await callGuest<string>("finalBoardCommitment");
    if (!queued) {
      requirePremise(boardsBeforePreference.length === 1 && boardsBeforePreference[0].state.waiting_for.type === "GameOver", "the final board was published before terminal persistence blocked");
      requirePremise(cachedBoardBeforePreference === await p2pFinalStateCommitment(boardsBeforePreference[0].state), "the guest actually cached the final board before changing its preference");
      requirePremise(JSON.stringify(cachedStopsBefore) === JSON.stringify(stopsBefore), "the published guest view has the old guest-owned preference");
    }
    requirePremise(delivery.gameRunState === "running" && delivery.terminalResult === null, "the host still admits commands while final publication/persistence is held");
    const stops: PhaseStop[] = stopsBefore.length === 0 ? [{ phase: "End", scope: "AllTurns" }] : [];
    await callGuest("startPreference", [stops]);
    await until(() => delivery.deliveryQueue !== finishingQueue);
    const afterPreference = (await wasm.getViewerSnapshot(1)).state;
    const stopsAfter = afterPreference.phase_stops?.[1] ?? [];
    requirePremise(JSON.stringify(stopsAfter) === JSON.stringify(stops) && JSON.stringify(stopsAfter) !== JSON.stringify(stopsBefore), "the guest-owned preference applied and queued behind the finishing publication");
    requirePremise(afterPreference.waiting_for.type === "GameOver" && afterPreference.players[0].life === 0 && afterPreference.stack.length === 0, "the guest preference leaves the lethal resolution intact");
    const hostStateWhenApplied = delivery.gameRunState;
    requirePremise(hostStateWhenApplied === "running" && delivery.terminalResult === null, "the preference applied before durable terminal commitment");
    const liveCommitmentAfterPreference = await p2pFinalStateCommitment(afterPreference);
    if (!queued) {
      requirePremise(liveCommitmentAfterPreference !== cachedBoardBeforePreference, "the guest's new preference changes its filtered view after the final board was cached");
    }
    const publicationsBeforeRelease = ((await hostChannel.getSentMessages()) as P2PMessage[])
      .filter((frame) => frame.type === "state_update" || frame.type === "terminal_result").length;
    requirePremise(publicationsBeforeRelease === (queued ? 0 : 1), "the preference publication is still queued, not published");
    const statusBeforeFinalPublication = (await callGuest<GuestReport>("report")).outcome.status;
    requirePremise(statusBeforeFinalPublication === "pending", "the applied preference awaits its own completion");
    hostChannel.dropNextTerminal = dropTerminal;
    hostChannel.dropNextCompletion = dropReply;
    releaseClosingRead.resolve();
    await persistence?.release();
    const [, pass] = await Promise.all([ambient, hostPass]);
    await delivery.deliveryQueue;
    await hostChannel.getSentMessages();
    // Drain guest ACK/receipt relays without waiting on its submission promise:
    // the reviewed code can leave that promise pending after a rejected terminal.
    await callGuest("drain");
    if (!dropReply) await until(() => !delivery.settlementEchoes.has(1));
    if (!dropReply) {
      await delivery.deliveryQueue;
      await hostChannel.getSentMessages();
      await callGuest("drain");
    }
    const beforeRecovery = [...await hostChannel.getSentMessages()] as P2PMessage[];
    const settled = await callGuest<GuestReport>("report");
    const statusBeforeRecovery = settled.outcome.status;
    const orderBeforeRecovery = [...settled.order];
    const finalBoardCommitment = await callGuest<string>("finalBoardCommitment");
    if (dropReply) {
      // Drain the healthy final-board ACK independently of the missing reply.
      // This makes an ACKed R, not transport timing, the regression's premise.
      await until(() => delivery.guestAckedRevisions.get(1) === terminalRevision());
    }
    const echo = delivery.settlementEchoes.get(1);
    const lostReply = dropReply ? {
      requestId: settled.requestId,
      droppedReplies: [...hostChannel.droppedCompletions],
      boardAcknowledged: delivery.guestAckedRevisions.get(1) === terminalRevision(),
      ingressPending: delivery.settlementIngress.has(1),
      echoPending: echo?.requestId === settled.requestId && echo?.session === delivery.guestSessions.get(1),
      completionAcksBeforeRecovery: settled.stateAcks.filter((ack) => ack.completedRequestId === settled.requestId).length,
      terminalFramesBeforeRecovery: beforeRecovery.filter((frame) => frame.type === "terminal_result").length,
      successfulCompletionsBeforeRecovery: settled.completions,
    } : null;
    if (dropTerminal || dropReply) {
      delivery.queueLaggingRedeliveries();
      await delivery.deliveryQueue;
    }
    if (dropReply) {
      await hostChannel.getSentMessages();
      await callGuest("drain");
      const recovered = await callGuest<GuestReport>("report");
      if (recovered.outcome.status === "resolved") {
        await until(() => !delivery.settlementEchoes.has(1));
      }
      // The recovered completion's ACK must drive the deferred statement.
      // A second sweep here would mask the missing production wake-up.
      await delivery.deliveryQueue;
    }
    const frames = (await hostChannel.getSentMessages()) as P2PMessage[];
    const statements = frames.filter((frame) => frame.type === "terminal_result");
    if (statements.length > (dropTerminal ? 1 : 0)) await callGuest("waitTerminalAttempt");
    await callGuest("drain");
    const { outcome, order, requestId, acceptedTerminals, receipts, completions, stateAcks, terminalWireOrder } = await callGuest<GuestReport>("report");
    requirePremise(requestId !== undefined, "the guest preference has a production request ID");
    const answer = frames.find((frame) => frame.type === "state_update");
    const initialBoardCommitment = answer?.type === "state_update" ? await p2pFinalStateCommitment(answer.state) : null;
    const issuedTerminal = statements[0]?.result ?? null;
    const retainedTerminal = issuedTerminal ? await callGuest<P2PTerminalResult | null>("retainedTerminal", [issuedTerminal.key]) : null;
    const recoveryBoards = frames.slice(beforeRecovery.length).filter((frame) => frame.type === "state_update");
    return {
      oracleText,
      before: { life: before.players[0].life, stack: before.stack.length, waiting: before.waiting_for },
      finished: { life: finished.players[0].life, stack: finished.stack.length, waiting: finished.waiting_for },
      passEvents: pass.events,
      laterPreference: null,
      recovery: null,
      prematureTerminals: 0,
      statusBeforeFinalPublication,
      zeroCountResults: [],
      zeroCountPublications: 0,
      outcome,
      order,
      answerRevision: answer?.type === "state_update" ? answer.revision : null,
      answerWaiting: answer?.type === "state_update" ? answer.state.waiting_for : null,
      answerCommitment: initialBoardCommitment,
      terminalCommitments: statements.map((frame) => frame.result.finalStateCommitment),
      terminalRevisions: statements.map((frame) => frame.result.revision),
      answerIndex: frames.indexOf(answer!),
      terminalIndex: frames.findIndex((frame) => frame.type === "terminal_result"),
      guestPreference: {
        lostReply: lostReply && {
          ...lostReply,
          completionAcksAfterRecovery: stateAcks.filter((ack) => ack.completedRequestId === requestId).length,
          echoPendingAfterRecovery: delivery.settlementEchoes.has(1),
        },
        ambientBoardBeforeBarrier,
        stopsBefore,
        stopsAfter,
        cachedStopsBefore,
        hostStateWhenApplied,
        persistenceBlocked: persistence !== null,
        publicationsBeforeRelease,
        liveCommitmentAfterPreference,
        cachedBoardBeforePreference,
        finalBoardCommitment,
        statusBeforeRecovery,
        orderBeforeRecovery,
        completions,
        completionFrames: frames.filter((frame) => frame.type === "state_update" && (frame.requestId === requestId || frame.completedRequestId === requestId)).length,
        publishedRevisions: frames.filter((frame) => frame.type === "state_update").map((frame) => frame.revision),
        recoveryRevisions: recoveryBoards.map((frame) => frame.revision),
        recoveryCommitments: await Promise.all(recoveryBoards.map((frame) => p2pFinalStateCommitment(frame.state))),
        droppedTerminals: hostChannel.droppedTerminals,
        issuedTerminal,
        retainedTerminal,
        acceptedTerminals,
        receipts,
        hostAcknowledged: delivery.terminalResultReceipts.has(1),
        terminalWireOrder,
      },
    };
  } finally {
    releaseClosingRead.resolve();
    await persistence?.release();
    wasm.getSnapshot = originalSnapshot;
  }
}

/** A nonlethal real spell keeps the room serviceable while its old handler
 * drains. Barriers change timing only; every accepted mutation runs in WASM. */
async function runPendingActionReconnectProof(
  host: P2PHostAdapter,
  wasm: WasmAdapter,
  connect: (connection: TransportConnection) => void,
  oracleText: string,
) {
  const before = await host.getState();
  requirePremise(before.players[1].life === 20 && before.stack.length === 1
    && before.waiting_for.type === "Priority" && before.waiting_for.data.player === 1,
    "the guest at 20 life owns the final pass on Lightning Bolt");
  const delivery = host as unknown as {
    guestSessions: Map<number, PeerSession>;
    disconnectedSeats: Map<number, unknown>;
    pendingReconnectSessions: Map<number, PeerSession>;
    deliveryQueue: Promise<void>;
  };
  const oldSession = delivery.guestSessions.get(1)!;
  const oldEntered = gate();
  const releaseOld = gate();
  const oldReturned = gate();
  const replacementEntered = gate();
  const releaseReplacement = gate();
  let oldHandlerReturned = false;
  oldSession.onMessage((message) => {
    if (message.type === "action" && message.action.type === "PassPriority") {
      oldHandlerReturned = true;
      oldReturned.resolve();
    }
  });
  const submit = wasm.submitAction.bind(wasm);
  let passEvents: GameEvent[] = [];
  wasm.submitAction = async (action, actor) => {
    if (actor === 1 && action.type === "PassPriority") {
      const result = await submit(action, actor);
      passEvents = result.events;
      oldEntered.resolve();
      await releaseOld.promise;
      return result;
    }
    if (actor === 1 && action.type === "SetPhaseStops") {
      replacementEntered.resolve();
      await releaseReplacement.promise;
    }
    return submit(action, actor);
  };
  const replacement = new BinaryConnection();
  let handlerPendingAtRedial = false;
  Reflect.set(globalThis, "acceptSettlementReconnect", () => {
    handlerPendingAtRedial = !oldHandlerReturned;
    Reflect.set(globalThis, "receiveSettlementBytes", (bytes: number[]) =>
      replacement.simulateData(new Uint8Array(bytes)));
    connect(replacement as unknown as TransportConnection);
  });
  try {
    await callGuest("enableReconnect");
    await callGuest("startPass");
    await oldEntered.promise;
    const finished = await host.getState();
    requirePremise(finished.players[1].life === 17 && finished.stack.length === 0
      && finished.waiting_for.type !== "GameOver", "the actual pass resolved Bolt nonlethally");
    requirePremise((await callGuest<GuestReport>("report")).outcome.status === "pending",
      "the guest still awaits the old action's reply");
    // No session.close(), farewell, manually opened grace or manual reconnect.
    channel.simulateClose();
    await callGuest("closeChannel");
    const graceOpenedBeforeHandlerReturn = delivery.disconnectedSeats.has(1) && !oldHandlerReturned;
    const reconnect = await callGuest<{ status: string; error: string }>("waitReconnect");
    requirePremise(reconnect.status === "resumed", `automatic reconnect was ${reconnect.status}: ${reconnect.error}`);
    await until(() => delivery.guestSessions.has(1) && !delivery.pendingReconnectSessions.has(1));
    const reconnectedBeforeHandlerReturn = !oldHandlerReturned;
    const oldOutcome = (await callGuest<GuestReport>("report")).outcome;
    const stops = finished.phase_stops?.[1]?.length ? [] : [{ phase: "End", scope: "AllTurns" }];
    await callGuest("startReplacementPreference", [stops]);
    await replacementEntered.promise;
    const pendingReplacement = await callGuest<{ outcome: { status: string }; requestId: number }>("replacementReport");
    requirePremise(pendingReplacement.outcome.status === "pending", "the replacement command is awaiting its own real engine operation");
    releaseOld.resolve();
    await oldReturned.promise;
    await delivery.deliveryQueue;
    await replacement.getSentMessages();
    const afterOldReply = await callGuest<{ outcome: { status: string }; life: number }>("replacementReport");
    const oldPublications = (replacement.sent as P2PMessage[]).filter((message) =>
      message.type === "state_update" && message.events.some((event) => event.type === "DamageDealt"));
    requirePremise(oldPublications.length > 0, "the old applied pass actually publishes across the replacement command");
    const oldCompletionIds = oldPublications.map((message) =>
      message.type === "state_update" ? message.completedRequestId ?? message.requestId ?? null : null);
    releaseReplacement.resolve();
    await callGuest("waitReplacementSubmission");
    await delivery.deliveryQueue;
    const finalReplacement = await callGuest<{
      outcome: { status: string; error: string; events: GameEvent[] };
      life: number; terminated: boolean; reconnectAttempts: number[];
    }>("replacementReport");
    const finalPhaseStops = await callGuest<PhaseStop[]>("phaseStops");
    return {
      oracleText,
      before: { life: before.players[1].life, stack: before.stack.length, waiting: before.waiting_for },
      finished: { life: finished.players[1].life, stack: finished.stack.length, waiting: finished.waiting_for },
      passEvents, graceOpenedBeforeHandlerReturn, handlerPendingAtRedial, reconnectedBeforeHandlerReturn,
      reconnect, oldOutcome, replacementRequestId: pendingReplacement.requestId,
      afterOldReply, oldCompletionIds, finalReplacement,
      requestedStops: stops, finalPhaseStops,
      oldFarewells: (channel.sent as P2PMessage[]).filter((message) =>
        message.type === "disconnect" || message.type === "host_left").length,
    };
  } finally {
    releaseOld.resolve();
    releaseReplacement.resolve();
    wasm.submitAction = submit;
    Reflect.deleteProperty(globalThis, "acceptSettlementReconnect");
  }
}

/** Close a token-bearing redial while the production decoder is inflating it.
 * The real viewer projection owns the delivery FIFO until BOTH redials arrive. */
async function runClosedReconnectDecodeProof(
  host: P2PHostAdapter,
  wasm: WasmAdapter,
  connect: (connection: TransportConnection) => void,
  oracleText: string,
) {
  const before = await host.getState();
  requirePremise(before.players[1].life === 20 && before.stack.length === 1
    && before.waiting_for.type === "Priority" && before.waiting_for.data.player === 1,
    "the guest at 20 life owns the final pass on Lightning Bolt");
  const delivery = host as unknown as {
    guestSessions: Map<number, PeerSession>;
    disconnectedSeats: Map<number, unknown>;
    pendingReconnectSessions: Map<number, PeerSession>;
    deliveryQueue: Promise<void>;
  };
  const originalProjection = wasm.getViewerTransitionSnapshot.bind(wasm);
  const NativeInflater = globalThis.DecompressionStream;
  const projectionEntered = gate();
  const releaseProjection = gate();
  const decodeEntered = gate();
  const releaseDecode = gate();
  const healthyReceived = gate();
  const redials: BinaryConnection[] = [];
  let projectionPending = false;
  let decodePending = false;
  let queueDrained = false;
  const firstInbound: { bytes: Uint8Array | null; delivery: Promise<void> } = {
    bytes: null, delivery: Promise.resolve(),
  };
  let passEvents: GameEvent[] = [];
  wasm.getViewerTransitionSnapshot = async (...args) => {
    const snapshot = await originalProjection(...args);
    if (args[0] === 1 && args[1].some((event) => event.type === "DamageDealt") && passEvents.length === 0) {
      passEvents = args[1];
      projectionPending = true;
      projectionEntered.resolve();
      await releaseProjection.promise;
      projectionPending = false;
    }
    return snapshot;
  };
  Reflect.set(globalThis, "acceptSettlementReconnect", () => {
    const connection = new BinaryConnection();
    redials.push(connection);
    const first = redials.length === 1;
    requirePremise(redials.length <= 2 && projectionPending && !queueDrained,
      "both automatic redials arrive while the real viewer projection holds delivery");
    if (first) {
      // Restore at construction so only the HOST's real inbound decoder is
      // gated; fake outbound inspection and subsequent decodes remain native.
      Reflect.set(globalThis, "DecompressionStream", class {
        readonly writable: WritableStream<BufferSource>;
        readonly readable: ReadableStream<Uint8Array>;
        constructor(format: CompressionFormat) {
          Reflect.set(globalThis, "DecompressionStream", NativeInflater);
          const inflater = new NativeInflater(format);
          this.writable = inflater.writable;
          this.readable = inflater.readable.pipeThrough(new TransformStream<Uint8Array, Uint8Array>({
            async transform(chunk, controller) {
              decodePending = true;
              decodeEntered.resolve();
              await releaseDecode.promise;
              controller.enqueue(chunk);
            },
            flush() { decodePending = false; },
          }));
        }
      });
    }
    Reflect.set(globalThis, "receiveSettlementBytes", (bytes: number[]) => {
      const payload = new Uint8Array(bytes);
      if (first && firstInbound.bytes === null) {
        requirePremise(payload[0] === 1, "the standard token/session-key/authority reconnect uses real gzip");
        firstInbound.bytes = payload;
      }
      const received = connection.simulateData(payload);
      if (first) firstInbound.delivery = received;
      else void received.then(healthyReceived.resolve);
      return received;
    });
    connect(connection as unknown as TransportConnection);
  });
  try {
    await callGuest("enableReconnect", [2]);
    await callGuest("startPass");
    await projectionEntered.promise;
    void delivery.deliveryQueue.then(() => { queueDrained = true; });
    const finished = await host.getState();
    requirePremise(finished.players[1].life === 17 && finished.stack.length === 0
      && finished.waiting_for.type !== "GameOver", "the actual Bolt pass resolved nonlethally");
    channel.simulateClose();
    await callGuest("closeChannel");
    const graceOpenedWithDeliveryPending = delivery.disconnectedSeats.has(1) && projectionPending;
    await decodeEntered.promise;
    const firstDecodePendingAtClose = decodePending && firstInbound.bytes !== null;
    redials[0].simulateClose();
    await callGuest("closeReplacementChannel");
    const firstClosedDuringDecode = !redials[0].open && decodePending;
    releaseDecode.resolve();
    // Dispatch the accepted reconnect before the healthy redial. On the old
    // code this creates a stale reservation that the second channel hits.
    await firstInbound.delivery;
    const firstBytes = firstInbound.bytes;
    requirePremise(firstBytes !== null, "first redial bytes reached the production decoder");
    const frame = await decodeWireMessage(firstBytes);
    const credentialsStamped = frame.type === "reconnect" && !!frame.playerToken
      && !!frame.sessionKey && frame.authority?.sessionKey === frame.sessionKey;
    requirePremise(credentialsStamped, "the production guest stamped its actual reconnect credentials");
    const closedReservationAfterDecode = delivery.pendingReconnectSessions.has(1);
    await healthyReceived.promise;
    const queueHeldThroughHealthyRedial = projectionPending && !queueDrained;
    const healthyReservedBeforeDrain = !closedReservationAfterDecode && delivery.pendingReconnectSessions.has(1);
    const beforeDrain = await callGuest<{
      status: string; error: string; life: number; terminated: boolean; reconnectAttempts: number[];
    }>("reconnectReport");
    releaseProjection.resolve();
    await delivery.deliveryQueue;
    const reconnect = await callGuest<{ status: string; error: string }>("waitReconnect");
    const stops: PhaseStop[] = finished.phase_stops?.[1]?.length ? [] : [{ phase: "End", scope: "AllTurns" }];
    if (reconnect.status === "resumed") {
      await until(() => delivery.guestSessions.has(1) && !delivery.pendingReconnectSessions.has(1));
      await callGuest("startReplacementPreference", [stops]);
      await callGuest("waitReplacementSubmission");
    }
    return {
      oracleText,
      before: { life: before.players[1].life, stack: before.stack.length, waiting: before.waiting_for },
      finished: { life: finished.players[1].life, stack: finished.stack.length, waiting: finished.waiting_for },
      passEvents, graceOpenedWithDeliveryPending, firstDecodePendingAtClose, firstClosedDuringDecode,
      firstEnvelope: firstBytes[0], credentialsStamped, closedReservationAfterDecode,
      queueHeldThroughHealthyRedial, healthyReservedBeforeDrain, beforeDrain, reconnect,
      redials: redials.length,
      finalGuest: await callGuest("reconnectReport"),
      finalSubmission: reconnect.status === "resumed" ? await callGuest("replacementReport") : null,
      requestedStops: stops, finalPhaseStops: await callGuest("phaseStops"),
    };
  } finally {
    releaseDecode.resolve();
    releaseProjection.resolve();
    Reflect.set(globalThis, "DecompressionStream", NativeInflater);
    wasm.getViewerTransitionSnapshot = originalProjection;
    Reflect.deleteProperty(globalThis, "acceptSettlementReconnect");
  }
}

async function runP2PSettlementProof(point: "viewer" | "closing-read" | "zero-count" | "after-pass" | "queued-after-pass" | "pending-action-reconnect" | "closed-reconnect-decode" | HostExitPoint | GuestPreferencePoint) {
  const hostChannel = channel;
  const guest = {
    submitAction: (action: GameAction, actor: number) => callGuest<SubmitResult>("submitAction", [action, actor]),
  };
  let connect!: (connection: TransportConnection) => void;
  const format = formatMetadata("Limited")!.default_config;
  const host = new P2PHostAdapter(deck, peer, (handler) => {
    connect = handler;
    return () => {};
  }, 2, { ...format, allow_debug_actions: true });
  // Query barriers alter scheduling only: every result still comes from WASM.
  const { wasm } = host as unknown as { wasm: WasmAdapter };
  const originalSnapshot = wasm.getSnapshot.bind(wasm);
  const originalProjection = wasm.getViewerTransitionSnapshot.bind(wasm);
  const ambientEntered = gate();
  const releaseAmbient = gate();
  const guestProjectionEntered = gate();
  const releaseGuestProjection = gate();
  const localSave = point === "completion-ack-host-exit-local-restore" || point === "completion-ack-host-exit-local-busy"
    ? await prepareLocalSave(wasm) : null;
  try {
    await host.initialize();
    connect(hostChannel as unknown as TransportConnection);
    Reflect.set(globalThis, "settlementHostReady", true);
    await until(() => host.getPlayerSlots()[1]?.kind.type === "JoinedHuman");
    await host.initializeGame();
    await callGuest("initializeGame");

    // Keep real opening hands, then use supported sandbox setup actions. No
    // restored/synthetic board, terminal result, or mocked reducer is installed.
    for (let step = 0; step < 8; step++) {
      const waiting = (await host.getState()).waiting_for;
      if (waiting.type === "Priority") break;
      if (waiting.type === "MulliganDecision") {
        const pending = waiting.data.pending.find((candidate) =>
          !waiting.data.declared?.some((declared) => declared.player === candidate.player));
        requirePremise(pending, "an undeclared mulligan seat exists");
        await (pending.player === 0 ? host : guest).submitAction({ type: "MulliganDecision", data: { choice: { type: "Keep" } } }, pending.player);
      } else if (waiting.type === "ChooseStartingPlayer") {
        await (waiting.data.player === 0 ? host : guest).submitAction({ type: "ChooseStartingPlayer", data: { player: 0 } }, waiting.data.player);
      } else {
        throw new Error(`Unexpected opening decision: ${waiting.type}`);
      }
    }
    requirePremise((await host.getState()).waiting_for.type === "Priority", "opening decisions reached priority");
    const guestPreference = point === "guest-queued-preference" || point === "guest-queued-preference-lost-reply" || point === "guest-persist-preference" || point === "guest-persist-preference-lost-terminal";
    const caster = guestPreference ? 1 : 0;
    const target = guestPreference ? 0 : 1;
    const castingAdapter = guestPreference ? guest : host;
    await host.submitAction({ type: "Debug", data: { type: "SetPhase", data: { phase: "PreCombatMain", active_player: caster } } }, 0);
    await host.submitAction({ type: "Debug", data: { type: "SetLife", data: { player_id: target, life: point === "pending-action-reconnect" || point === "closed-reconnect-decode" ? 20 : 3 } } }, 0);
    await host.submitAction({ type: "Debug", data: { type: "CreateCard", data: {
      card_name: "Lightning Bolt", owner: caster, zone: "Hand", run_etb: false,
      nonlegendary: false, creation_kind: "Card", count: 1,
    } } }, 0);
    await host.submitAction({ type: "Debug", data: { type: "AddMana", data: { player_id: caster, mana: ["Red"] } } }, 0);
    const face = await wasm.getCardFaceData("Lightning Bolt") as { oracle_text: string };
    requirePremise(face.oracle_text === "Lightning Bolt deals 3 damage to any target.", "the loaded card has Lightning Bolt's printed text");
    const bolt = Object.values((await wasm.getViewerSnapshot(caster)).state.objects).find((object) => object.name === "Lightning Bolt" && object.zone === "Hand");
    requirePremise(bolt, "Lightning Bolt is in the caster's hand");
    await castingAdapter.submitAction({ type: "CastSpell", data: {
      object_id: bolt.id, card_id: bolt.card_id, targets: [], payment_mode: { type: "Auto" },
    } }, caster);
    requirePremise((await host.getState()).waiting_for.type === "TargetSelection", "Bolt asks for its real target");
    await castingAdapter.submitAction({ type: "SelectTargets", data: { targets: [{ Player: target }] } }, caster);
    const payment = (await host.getState()).waiting_for;
    if (payment.type === "ManaPayment") {
      requirePremise(payment.data.player === caster, "the caster pays for its Bolt");
      // Same confirmation action as ManaPaymentUI.handlePay; PayMana is a
      // Phyrexian shard choice, not a GameAction.
      await castingAdapter.submitAction({ type: "PassPriority" }, caster);
    }
    const cast = await host.getState();
    requirePremise(cast.waiting_for.type === "Priority" && cast.waiting_for.data.player === caster, "the caster holds priority after casting");
    requirePremise(cast.stack.length === 1 && cast.stack[0].source_id === bolt.id, "Bolt is the only spell on the stack");
    if (point === "guest-queued-preference" || point === "guest-queued-preference-lost-reply" || point === "guest-persist-preference" || point === "guest-persist-preference-lost-terminal") {
      await guest.submitAction({ type: "PassPriority" }, 1);
      return await runGuestPreferenceProof(host, wasm, hostChannel, face.oracle_text, point);
    }
    if (point === "queued-after-pass") {
      return await runQueuedPreferenceProof(host, wasm, hostChannel, face.oracle_text);
    }
    await host.submitAction({ type: "PassPriority" }, 0);
    if (point === "pending-action-reconnect") {
      return await runPendingActionReconnectProof(host, wasm, connect, face.oracle_text);
    }
    if (point === "closed-reconnect-decode") {
      return await runClosedReconnectDecodeProof(host, wasm, connect, face.oracle_text);
    }
    const before = await host.getState();
    requirePremise(before.waiting_for.type === "Priority" && before.waiting_for.data.player === 1, "guest has the final pass");
    requirePremise(before.players[1].life === 3 && before.stack.length === 1, "guest is at 3 life with Bolt unresolved");
    await hostChannel.getSentMessages();
    hostChannel.sent.length = 0;
    const passEvents: GameEvent[] = [];
    const hostExit = point === "completion-ack-host-exit" || point === "completion-ack-host-exit-before-ack"
      || point === "completion-ack-host-terminate" || point === "completion-ack-host-exit-timeout"
      || point === "completion-ack-host-terminate-timeout" || localSave !== null;
    const delivery = host as unknown as {
      deliveryQueue: Promise<void>;
      redeliveryTimer: number | null;
      guestSessions: Map<number, PeerSession>;
      settlementIngress: Map<number, unknown>;
      settlementEchoes: Map<number, { requestId: number; revision: number }>;
      issuedTerminalResults: Map<number, P2PTerminalResult>;
      terminalResultReceipts: Set<number>;
      disposed: boolean;
      terminalDisposal: unknown;
    };
    if (hostExit) {
      // No periodic recovery is possible in this schedule. Both the first
      // statement and the receipt must be driven by real protocol events.
      window.clearInterval(delivery.redeliveryTimer ?? undefined);
      delivery.redeliveryTimer = null;
      await callGuest("holdCompletionAcks");
    }
    let hostTerminalEmitted = false;
    host.onEvent((event) => {
      if (event.type === "stateChanged") passEvents.push(...event.events);
      if (event.type === "terminalResult") hostTerminalEmitted = true;
    });

    let holdAmbient = point !== "after-pass" && !hostExit;
    let holdGuestProjection = false;
    wasm.getViewerTransitionSnapshot = async (...args) => {
      if (point !== "closing-read" && holdAmbient) {
        holdAmbient = false;
        ambientEntered.resolve();
        await releaseAmbient.promise;
      }
      return originalProjection(...args);
    };
    wasm.getSnapshot = async () => {
      if (point === "closing-read" && holdAmbient) {
        holdAmbient = false;
        ambientEntered.resolve();
        await releaseAmbient.promise;
      } else if (holdGuestProjection) {
        holdGuestProjection = false;
        guestProjectionEntered.resolve();
        await releaseGuestProjection.promise;
      }
      return originalSnapshot();
    };
    let ambient: Promise<SubmitResult> | null = null;
    if (holdAmbient) {
      ambient = host.submitAction({ type: "SetPhaseStops", data: { stops: [] } }, 0);
      await ambientEntered.promise;
      const unchanged = (await originalSnapshot()).state;
      requirePremise(unchanged.waiting_for.type === "Priority" && unchanged.waiting_for.data.player === 1 && unchanged.stack.length === 1, "SetPhaseStops leaves the guest's final priority decision unchanged");
    }
    holdGuestProjection = true;
    await callGuest("startPass");
    await guestProjectionEntered.promise;
    const finished = (await originalSnapshot()).state;
    requirePremise(finished.waiting_for.type === "GameOver" && finished.waiting_for.data.winner === 0, "the guest's real pass resolved lethal Bolt");
    requirePremise(finished.players[1].life === 0 && finished.stack.length === 0, "Bolt dealt exactly 3 damage and left the stack");
    let laterPreference: {
      stopsBefore: PhaseStop[];
      stopsAfter: PhaseStop[];
      publishedFinalBoard: boolean;
    } | null = null;
    if (point === "after-pass") {
      requirePremise((await callGuest<GuestReport>("report")).outcome.status === "pending", "the applied lethal pass still awaits its publication");
      const stopsBefore = finished.phase_stops?.[0] ?? [];
      const stops: PhaseStop[] = stopsBefore.length === 0 ? [{ phase: "End", scope: "AllTurns" }] : [];
      const beforePreference = (await hostChannel.getSentMessages()).length;
      await host.submitAction({ type: "SetPhaseStops", data: { stops } }, 0);
      const afterPreference = (await originalSnapshot()).state;
      requirePremise(afterPreference.waiting_for.type === "GameOver" && afterPreference.players[1].life === 0 && afterPreference.stack.length === 0, "the later preference leaves the lethal resolution intact");
      requirePremise(JSON.stringify(afterPreference.phase_stops?.[0] ?? []) === JSON.stringify(stops), "the engine accepted the changed phase stop after the lethal pass applied");
      const preferenceFrames = ((await hostChannel.getSentMessages()) as P2PMessage[]).slice(beforePreference);
      laterPreference = {
        stopsBefore,
        stopsAfter: afterPreference.phase_stops?.[0] ?? [],
        publishedFinalBoard: preferenceFrames.some((frame) =>
          frame.type === "state_update"
          && frame.requestId === undefined
          && frame.completedRequestId === undefined
          && frame.state.waiting_for.type === "GameOver"
          && frame.state.players[1].life === 0
          && frame.state.stack.length === 0),
      };
      requirePremise(laterPreference.publishedFinalBoard, "the later preference published the final board without the held command's completion");
    } else {
      releaseAmbient.resolve();
      await ambient;
    }
    const premature = ((await hostChannel.getSentMessages()) as P2PMessage[])
      .filter((frame) => frame.type === "terminal_result");
    // The earlier implementation can accept a premature terminal before the
    // command is answered. In the closing-read case, the guest can reject it
    // while its cached board is still nonterminal, leaving this wait pending.
    if (premature.length > 0) await callGuest("waitTerminal");
    const statusBeforeFinalPublication = (await callGuest<GuestReport>("report")).outcome.status;
    const zeroCountResults: Array<{ kind: string; events: number; logEntries: number }> = [];
    let zeroCountPublications = 0;
    if (point === "zero-count" && premature.length === 0) {
      // The finishing pass has applied, but its publication is still held.
      // Each accepted no-op must leave that publication's generation current.
      const beforeNoOps = (await hostChannel.getSentMessages()).length;
      const noOps: GameAction[] = [
        { type: "Debug", data: { type: "CreateCard", data: {
          card_name: "Lightning Bolt", owner: 0, zone: "Hand", run_etb: false,
          nonlegendary: false, creation_kind: "Card", count: 0,
        } } },
        { type: "Debug", data: { type: "CreateToken", data: {
          request: { type: "Custom", data: { owner: 0, characteristics: {
            display_name: "Mountain", power: null, toughness: null,
            core_types: ["Land"], subtypes: ["Mountain"], supertypes: ["Basic"],
            colors: [], keywords: [],
          } } }, run_etb: false, count: 0,
        } } },
        { type: "Debug", data: { type: "CreateTokenCopy", data: {
          source_id: bolt.id, owner: 0, nonlegendary: false, count: 0,
        } } },
      ];
      for (const action of noOps) {
        requirePremise(action.type === "Debug", "the no-op witness is a sandbox create");
        const result = await host.submitAction(action, 0);
        zeroCountResults.push({
          kind: action.data.type, events: result.events.length, logEntries: result.log_entries?.length ?? 0,
        });
      }
      requirePremise(JSON.stringify((await originalSnapshot()).state) === JSON.stringify(finished), "zero-count creates leave the real final state unchanged");
      zeroCountPublications = ((await hostChannel.getSentMessages()) as P2PMessage[])
        .slice(beforeNoOps).filter((frame) => frame.type === "state_update" || frame.type === "state_withheld").length;
    }
    releaseGuestProjection.resolve();
    await callGuest("waitSubmission");
    await callGuest("drain");
    await until(() => !delivery.settlementEchoes.has(1) || hostExit);
    await delivery.deliveryQueue;
    const hostExitReport = hostExit ? await (async () => {
      await hostChannel.getSentMessages();
      const held = await callGuest<Array<{ revision: number; completedRequestId: number }>>("heldCompletionAcks");
      const settled = await callGuest<GuestReport>("report");
      const echo = delivery.settlementEchoes.get(1);
      const issued = delivery.issuedTerminalResults.get(1);
      const initialFrames = (await hostChannel.getSentMessages()) as P2PMessage[];
      requirePremise(issued && echo && settled.requestId !== undefined, "the committed terminal is deferred behind the finishing command's retained echo");
      requirePremise(hostTerminalEmitted && !delivery.settlementIngress.has(1), "the host has emitted its terminal and no publication ingress remains");
      requirePremise(initialFrames.every((frame) => frame.type !== "terminal_result"), "the initial terminal check deferred before the held ACK arrived");
      requirePremise(held.length === 1 && held[0].completedRequestId === echo.requestId && held[0].revision === issued.revision, "exactly the finishing reply's real completion ACK is delayed");
      requirePremise(settled.outcome.status === "resolved" && settled.completions === 1, "the finishing reply reached the guest and resolved exactly once before its ACK");
      requirePremise(await callGuest<string>("finalBoardCommitment") === issued.finalStateCommitment, "the guest already holds the committed final board");
      const localRestore = point === "completion-ack-host-exit-local-restore";
      const beforeAck = point === "completion-ack-host-exit-before-ack" || localRestore;
      const explicitTimeout = point === "completion-ack-host-terminate-timeout";
      const unresponsive = point === "completion-ack-host-exit-timeout" || explicitTimeout;
      const session = delivery.guestSessions.get(1);
      requirePremise(session, "the finishing guest still owns its production session");
      const send = session.send.bind(session);
      const stateSendEntered = gate();
      const releaseStateSend = gate();
      let holdStateSend = !unresponsive;
      let stateSendPending = false;
      let receiptBeforeSessionClose = false;
      // Retain the real state send's completion at the exact await in
      // redeliverGuestState. Bytes still cross the production encoder/decoder;
      // no terminal/receipt is dropped or manufactured.
      session.send = async (message) => {
        const sent = send(message);
        if (holdStateSend && message.type === "state_update") {
          holdStateSend = false;
          stateSendPending = true;
          try {
            const accepted = await sent;
            requirePremise(accepted, "the pending state resend succeeds on the healthy production channel");
            stateSendEntered.resolve();
            await releaseStateSend.promise;
            return accepted;
          } finally {
            stateSendPending = false;
          }
        }
        return sent;
      };
      const stopObservingDisconnect = session.onDisconnect(() => {
        receiptBeforeSessionClose = delivery.terminalResultReceipts.has(1);
      });
      if (point === "completion-ack-host-exit-local-busy") {
        // Exercise the occupied restore separately from disposal. The engine
        // must refuse it without the provider deleting this unrelated save.
        await localSave!.mount();
        localSave!.unmount();
        await nextTurn();
        requirePremise((await originalSnapshot()).state.waiting_for.type === "GameOver", "refusing local restore leaves the hosted game intact");
      }
      try {
        if (!beforeAck && !unresponsive) {
          await callGuest("releaseCompletionAcks");
          await stateSendEntered.promise;
        }
        const echoRetiredAtExit = !delivery.settlementEchoes.has(1);
        const stateSendPendingAtExit = stateSendPending;
        const framesAtExit = (await hostChannel.getSentMessages()) as P2PMessage[];
        const terminalFramesAtExit = framesAtExit.filter((frame) => frame.type === "terminal_result").length;
        const receiptsAtExit = (await callGuest<GuestReport>("report")).receipts.length;
        const sessionOpenAtExit = hostChannel.open;
        requirePremise(echoRetiredAtExit === (!beforeAck && !unresponsive), "exit is scheduled on the requested side of the completion ACK");
        requirePremise(stateSendPendingAtExit === (!beforeAck && !unresponsive), "post-ACK exit races the pending production state send, not an already delivered terminal");
        requirePremise(terminalFramesAtExit === 0 && receiptsAtExit === 0 && sessionOpenAtExit, "menu exit precedes every terminal frame/receipt on a healthy session");
        let farewellRace: unknown = null;
        if (explicitTimeout) {
          await callGuest("holdNextDecode");
          const earlier = initialFrames.find((frame) => frame.type === "state_update");
          requirePremise(earlier?.type === "state_update", "the earlier decode uses the real final state reply");
          requirePremise(await session.send(earlier), "the earlier state bytes reach the guest transport");
          await hostChannel.forwarded();
          await callGuest("waitHeldDecode");
        }
        const exit = gate();
        const button = document.createElement("button");
        button.textContent = "Return to Menu";
        let exitAt = 0;
        button.onclick = () => {
          exitAt = performance.now();
          // Production lifecycle boundary: navigation unmounts GameProvider,
          // then gameStore.reset disposes the same adapter again. Explicit
          // room release instead enters terminateGame.
          if (point === "completion-ack-host-terminate" || explicitTimeout) void host.terminateGame();
          else {
            host.dispose();
            host.dispose();
          }
          history.replaceState(null, "", "/?view=menu");
          document.body.textContent = "Menu";
          exit.resolve();
        };
        document.body.append(button);
        Reflect.set(globalThis, "settlementHostExitReady", true);
        await exit.promise;
        if (localRestore) {
          const report = localSave!.report;
          report.drainOpenAtRestore = hostChannel.open && delivery.terminalDisposal !== null;
          report.completionAckHeldAtRestore = delivery.settlementEchoes.has(1);
          requirePremise(report.drainOpenAtRestore && report.completionAckHeldAtRestore, "local restore runs during an open drain with the finishing ACK still owed");
          await localSave!.mount();
        }
        if (beforeAck) {
          await callGuest("releaseCompletionAcks");
          await stateSendEntered.promise;
        }
        if (!unresponsive) {
          releaseStateSend.resolve();
          await delivery.deliveryQueue;
          await hostChannel.getSentMessages();
          await callGuest("drain");
        }
        // Also prove bounded teardown when the guest never releases its ACK.
        await until(() => !hostChannel.open);
        const teardownMs = performance.now() - exitAt;
        if (explicitTimeout) {
          // Wait for byte delivery only, not remote decode/dispatch. The close
          // is signalled with the earlier inflater and farewell still pending.
          await hostChannel.forwarded();
          farewellRace = await callGuest("closeBeforeDecode");
        }
        await hostChannel.getSentMessages();
        if (localRestore && localSave!.report.status === "resumed") await localSave!.afterDrain();
        const afterAck = await callGuest<GuestReport>("report");
        const retainedTerminal = await callGuest<P2PTerminalResult | null>("retainedTerminal", [issued.key]);
        return {
          heldAcks: held,
          initialTerminalDeferred: true,
          hostTerminalEmitted,
          completionsBeforeAck: settled.completions,
          echoRetiredAtExit,
          stateSendPendingAtExit,
          terminalFramesAtExit,
          receiptsAtExit,
          sessionOpenAtExit,
          receiptBeforeSessionClose,
          teardownMs,
          echoRetired: !delivery.settlementEchoes.has(1),
          completionAcks: afterAck.stateAcks.filter((ack) => ack.completedRequestId === settled.requestId).length,
          completions: afterAck.completions,
          issuedTerminal: issued,
          retainedTerminal,
          acceptedTerminals: afterAck.acceptedTerminals,
          receipts: afterAck.receipts,
          hostAcknowledged: receiptBeforeSessionClose,
          hostDisposed: delivery.disposed && !hostChannel.open,
          periodicRecoveryDisabled: delivery.redeliveryTimer === null,
          roomClosures: afterAck.roomClosures,
          reconnectAttempts: afterAck.reconnectAttempts,
          guestTerminated: afterAck.terminated,
          farewellRace,
          localResume: localSave?.report ?? null,
        };
      } finally {
        releaseStateSend.resolve();
        session.send = send;
        stopObservingDisconnect();
      }
    })() : null;
    // waitSubmission drains the submitting peer's handler and publication.
    // A missing terminal must fail an assertion, not hang this proof.
    const frames = (await hostChannel.getSentMessages()) as P2PMessage[];
    const statements = frames.filter((frame) => frame.type === "terminal_result");
    if (statements.length > 0) await callGuest("waitTerminal");
    const { outcome, order, requestId } = await callGuest<GuestReport>("report");
    requirePremise(requestId !== undefined, "the guest sent a correlated action through the binary peer decoder");
    const answer = frames.find((frame) => frame.type === "state_update" && frame.requestId === requestId);
    return {
      oracleText: face.oracle_text,
      before: { life: before.players[1].life, stack: before.stack.length, waiting: before.waiting_for },
      finished: { life: finished.players[1].life, stack: finished.stack.length, waiting: finished.waiting_for },
      prematureTerminals: premature.length,
      statusBeforeFinalPublication,
      outcome,
      order,
      passEvents,
      laterPreference,
      recovery: null,
      hostExit: hostExitReport,
      zeroCountResults,
      zeroCountPublications,
      answerRevision: answer?.type === "state_update" ? answer.revision : null,
      answerWaiting: answer?.type === "state_update" ? answer.state.waiting_for : null,
      answerCommitment: answer?.type === "state_update" ? await p2pFinalStateCommitment(answer.state) : null,
      terminalCommitments: statements.map((frame) => frame.result.finalStateCommitment),
      terminalRevisions: statements.map((frame) => frame.result.revision),
      answerIndex: frames.indexOf(answer!),
      terminalIndex: frames.findIndex((frame) => frame.type === "terminal_result"),
    };
  } finally {
    releaseAmbient.resolve();
    releaseGuestProjection.resolve();
    wasm.getSnapshot = originalSnapshot;
    wasm.getViewerTransitionSnapshot = originalProjection;
    localSave?.unmount();
    await callGuest("dispose").catch(() => {});
    host.dispose();
  }
}

Reflect.set(globalThis, "runP2PSettlementProof", runP2PSettlementProof);

/** Two real guests lose to one Flame Rift. The interval nominates both lost
 * deliveries; seat 1 holds the FIFO while disposal captures seat 2's missing
 * handoff ahead of engine release. No test call supplies sweep progress. */
Reflect.set(globalThis, "runTerminalRecoveryProof", async (shared: boolean) => {
  const channels = [channel, new BinaryConnection("settlement-proof-2", "relaySettlementBytes2")];
  Reflect.set(globalThis, "receiveSettlementBytes2", (bytes: number[]) => channels[1].simulateData(new Uint8Array(bytes)));
  const callSeat = <T = void>(seat: number, method: string, args: unknown[] = []): Promise<T> => {
    const call = Reflect.get(globalThis, seat === 1 ? "callSettlementGuest" : "callSettlementGuest2") as
      (method: string, args: unknown[]) => Promise<T>;
    return call(method, args);
  };
  let connect!: (connection: TransportConnection) => void;
  // Limited is capped at two players. Use an actual multiplayer format and
  // its legal deck minimum for all three independently connected players.
  const format = formatMetadata("FreeForAll")!.default_config;
  const multiplayerDeck = { player: { ...deck.player, main_deck: Array<string>(60).fill("Mountain") } };
  requirePremise(format.min_players <= 3 && format.max_players >= 3
    && format.deck_size.type === "Minimum" && multiplayerDeck.player.main_deck.length >= format.deck_size.data,
  "the three-player proof uses a supported format and a legal-size deck");
  const host = new P2PHostAdapter(multiplayerDeck, peer, (handler) => {
    connect = handler;
    return () => {};
  }, 3, { ...format, allow_debug_actions: true });
  const { wasm } = host as unknown as { wasm: WasmAdapter };
  const localSave = shared ? await prepareLocalSave(wasm) : null;
  const delivery = host as unknown as {
    deliveryQueue: Promise<void>;
    redeliveryTimer: number | null;
    pendingRedeliveries: Set<number>;
    guestSessions: Map<number, PeerSession>;
    browserPublishedViews: Map<number, { revision: number }>;
    terminalResult: P2PTerminalResult | null;
    terminalResultReceipts: Set<number>;
    settlementEchoes: Map<number, unknown>;
    terminalDisposal: unknown;
  };
  const originalProjection = wasm.getViewerTransitionSnapshot.bind(wasm);
  const originalViewer = wasm.getViewerSnapshot.bind(wasm);
  const originalRelease = wasm.releaseHostSession.bind(wasm);
  const firstSendEntered = gate();
  const releaseFirstSend = gate();
  const firstSessionEnded = gate();
  const issued = new Map<number, P2PTerminalResult>();
  const acknowledged = new Set<number>();
  const passEvents: GameEvent[] = [];
  let terminalEmitted = false;
  let projectionFailures = 0;
  let handoffFailures = 0;
  let failFinalReads = false;
  let engineReleased = false;
  let readsAfterRelease = 0;
  let capturePostedBeforeRelease = false;
  let firstReceiptBeforeSecondRecovery = false;
  try {
    await host.initialize();
    requirePremise(wasm.getEngineClient(), "terminal recovery uses the real worker, not main-thread fallback");
    requirePremise((wasm === getSharedAdapter()) === shared, "the requested shared/private worker branch is active");
    connect(channels[0] as unknown as TransportConnection);
    Reflect.set(globalThis, "settlementHostReady", true);
    await until(() => host.getPlayerSlots()[1]?.kind.type === "JoinedHuman");
    connect(channels[1] as unknown as TransportConnection);
    Reflect.set(globalThis, "settlementSecondHostReady", true);
    await until(() => host.getPlayerSlots()[2]?.kind.type === "JoinedHuman");
    requirePremise(delivery.guestSessions.has(1) && delivery.guestSessions.has(2)
      && channels.every((connection) => connection.open), "both distinct guest sessions remain connected");
    await host.initializeGame();
    await Promise.all([callSeat(1, "initializeGame"), callSeat(2, "initializeGame")]);
    const submit = (action: GameAction, actor: number) => actor === 0
      ? host.submitAction(action, actor) : callSeat<SubmitResult>(actor, "submitAction", [action, actor]);
    for (let step = 0; step < 12; step++) {
      const waiting = (await host.getState()).waiting_for;
      if (waiting.type === "Priority") break;
      if (waiting.type === "MulliganDecision") {
        const pending = waiting.data.pending.find((candidate) =>
          !waiting.data.declared?.some((declared) => declared.player === candidate.player));
        requirePremise(pending, "a three-player mulligan remains undeclared");
        await submit({ type: "MulliganDecision", data: { choice: { type: "Keep" } } }, pending.player);
      } else if (waiting.type === "ChooseStartingPlayer") {
        await submit({ type: "ChooseStartingPlayer", data: { player: 0 } }, waiting.data.player);
      } else throw new Error(`Unexpected three-player opening: ${waiting.type}`);
    }
    await host.submitAction({ type: "Debug", data: { type: "SetPhase", data: { phase: "PreCombatMain", active_player: 0 } } }, 0);
    for (const seat of [1, 2]) {
      await host.submitAction({ type: "Debug", data: { type: "SetLife", data: { player_id: seat, life: 4 } } }, 0);
    }
    await host.submitAction({ type: "Debug", data: { type: "CreateCard", data: {
      card_name: "Flame Rift", owner: 0, zone: "Hand", run_etb: false,
      nonlegendary: false, creation_kind: "Card", count: 1,
    } } }, 0);
    await host.submitAction({ type: "Debug", data: { type: "AddMana", data: { player_id: 0, mana: ["Red", "Red"] } } }, 0);
    const face = await wasm.getCardFaceData("Flame Rift") as { oracle_text: string };
    requirePremise(face.oracle_text === "Flame Rift deals 4 damage to each player.", "Flame Rift has its printed text");
    const rift = Object.values((await host.getState()).objects).find((object) => object.name === "Flame Rift" && object.zone === "Hand");
    requirePremise(rift, "the host holds the real Flame Rift");
    await host.submitAction({ type: "CastSpell", data: {
      object_id: rift.id, card_id: rift.card_id, targets: [], payment_mode: { type: "Auto" },
    } }, 0);
    if ((await host.getState()).waiting_for.type === "ManaPayment") await host.submitAction({ type: "PassPriority" }, 0);
    await submit({ type: "PassPriority" }, 0);
    await submit({ type: "PassPriority" }, 1);
    const before = await host.getState();
    requirePremise(before.players.length === 3 && before.players[0].life === 20
      && before.players[1].life === 4 && before.players[2].life === 4
      && before.stack.length === 1 && before.stack[0].source_id === rift.id
      && before.waiting_for.type === "Priority" && before.waiting_for.data.player === 2,
    "both connected guests face one unresolved Flame Rift with seat 2 holding the last pass");
    await Promise.all(channels.map((connection) => connection.getSentMessages()));
    await Promise.all([callSeat(1, "drain"), callSeat(2, "drain")]);
    await until(() => !delivery.settlementEchoes.has(1) && !delivery.settlementEchoes.has(2));
    channels[0].dropNextTerminal = true;
    host.onEvent((event) => {
      if (event.type === "stateChanged") passEvents.push(...event.events);
      if (event.type === "terminalResult") terminalEmitted = true;
    });
    wasm.getViewerTransitionSnapshot = async (...args) => {
      if (engineReleased) readsAfterRelease += 1;
      if (failFinalReads && args[0] === 2 && projectionFailures === 0) {
        projectionFailures += 1;
        throw new Error("Transient final viewer projection failure");
      }
      return originalProjection(...args);
    };
    wasm.getViewerSnapshot = async (seat) => {
      if (engineReleased) readsAfterRelease += 1;
      if (failFinalReads && seat === 2 && handoffFailures === 0) {
        handoffFailures += 1;
        throw new Error("Transient first terminal handoff failure");
      }
      if (failFinalReads && seat === 2 && !engineReleased) capturePostedBeforeRelease = true;
      return originalViewer(seat);
    };
    wasm.releaseHostSession = (...args) => {
      engineReleased = true;
      return originalRelease(...args);
    };
    for (const [seat, session] of delivery.guestSessions) {
      const send = session.send.bind(session);
      let held = false;
      session.send = async (message) => {
        if (seat === 2 && terminalEmitted && message.type === "state_update" && !firstReceiptBeforeSecondRecovery) {
          // A guest ends its own session after its durable receipt. Observe
          // that path before the last receipt triggers host resource cleanup.
          await firstSessionEnded.promise;
          firstReceiptBeforeSecondRecovery = acknowledged.has(1)
            && !delivery.guestSessions.has(1)
            && delivery.terminalResultReceipts.has(1)
            && !delivery.terminalResultReceipts.has(2);
          requirePremise(firstReceiptBeforeSecondRecovery,
            "the first guest receipts and disconnects while the second recovery is still owed");
        }
        if (message.type === "terminal_result") issued.set(seat, message.result);
        const accepted = await send(message);
        if (seat === 1 && terminalEmitted && message.type === "state_update" && !held) {
          held = true;
          requirePremise(accepted, "the earlier seat's recovery send was accepted by its real channel");
          firstSendEntered.resolve();
          await releaseFirstSend.promise;
        }
        return accepted;
      };
      session.onDisconnect(() => {
        // Drained session observers still see retained receipts even though
        // immediate host transport bookkeeping already removed a remote seat.
        if (delivery.terminalResultReceipts.has(seat)) acknowledged.add(seat);
        if (seat === 1) firstSessionEnded.resolve();
      });
    }
    failFinalReads = true;
    await callSeat(2, "startPass");
    await until(() => terminalEmitted);
    const finished = await host.getState();
    requirePremise(finished.waiting_for.type === "GameOver" && finished.waiting_for.data.winner === 0
      && finished.players[0].life === 16 && finished.players[1].life === 0 && finished.players[2].life === 0
      && finished.stack.length === 0, "the real last pass resolves four damage to all three players and ends the game");
    requirePremise(projectionFailures === 1 && handoffFailures === 1
      && channels[0].droppedTerminals === 1, "both final reads failed and the earlier seat missed its initial terminal");
    const revision = delivery.terminalResult!.revision;
    requirePremise(delivery.browserPublishedViews.get(2)?.revision !== revision,
      "the second guest has no retained view at the committed revision");
    await firstSendEntered.promise;
    requirePremise(delivery.pendingRedeliveries.has(1) && delivery.pendingRedeliveries.has(2),
      "the real interval queued both recipients, with seat 2 behind seat 1's pending send");
    window.clearInterval(delivery.redeliveryTimer ?? undefined);
    delivery.redeliveryTimer = null;
    const pendingAtExit = (await callSeat<GuestReport>(2, "report")).outcome.status;
    const button = document.createElement("button");
    button.textContent = "Return to Menu";
    const exit = gate();
    button.onclick = () => {
      host.dispose();
      host.dispose();
      history.replaceState(null, "", "/?view=menu");
      document.body.textContent = "Menu";
      exit.resolve();
    };
    document.body.append(button);
    Reflect.set(globalThis, "settlementHostExitReady", true);
    await exit.promise;
    const drainOpenAtRestore = channels.every((connection) => connection.open) && delivery.terminalDisposal !== null;
    requirePremise(drainOpenAtRestore && engineReleased, "navigation releases the engine while both deliveries still own the transport drain");
    if (localSave) {
      localSave.report.drainOpenAtRestore = drainOpenAtRestore;
      localSave.report.completionAckHeldAtRestore = delivery.settlementEchoes.has(2);
      await localSave.mount();
    }
    releaseFirstSend.resolve();
    await delivery.deliveryQueue;
    await Promise.all(channels.map((connection) => connection.getSentMessages()));
    await Promise.all([callSeat(1, "drain"), callSeat(2, "drain")]);
    await until(() => channels.every((connection) => !connection.open));
    if (localSave?.report.status === "resumed") await localSave.afterDrain();
    const recipients = [];
    for (const seat of [1, 2]) {
      const report = await callSeat<GuestReport>(seat, "report");
      const result = issued.get(seat);
      recipients.push({
        seat, outcome: report.outcome, issued: result,
        accepted: report.acceptedTerminals, receipts: report.receipts,
        retained: result ? await callSeat<P2PTerminalResult | null>(seat, "retainedTerminal", [result.key]) : null,
        commitment: await callSeat<string>(seat, "finalBoardCommitment"),
        hostAcknowledged: acknowledged.has(seat),
      });
    }
    return {
      oracleText: face.oracle_text, projectionFailures, handoffFailures, pendingAtExit,
      droppedTerminals: channels[0].droppedTerminals, drainOpenAtRestore, firstReceiptBeforeSecondRecovery,
      capturePostedBeforeRelease, readsAfterRelease, revision, passEvents,
      before: { life: before.players.map((player) => player.life), stack: before.stack.length, waiting: before.waiting_for },
      finished: { life: finished.players.map((player) => player.life), stack: finished.stack.length, waiting: finished.waiting_for },
      recipients, localResume: localSave?.report ?? null,
    };
  } finally {
    releaseFirstSend.resolve();
    wasm.getViewerTransitionSnapshot = originalProjection;
    wasm.getViewerSnapshot = originalViewer;
    wasm.releaseHostSession = originalRelease;
    localSave?.unmount();
    await Promise.all([callSeat(1, "dispose").catch(() => {}), callSeat(2, "dispose").catch(() => {})]);
    host.dispose();
  }
});

/** Separate Playwright contexts relay transport bytes by connection ID. Both
 * the pod and the room use the same production transport selection seam. */
function installDraftFoilTransport() {
  const channels = new Map<string, BinaryConnection>();
  const peers = new Map<string, (connection: TransportConnection) => Promise<void>>();
  const register = Reflect.get(globalThis, "registerDraftFoilPeer") as (id: string) => Promise<void>;
  const dial = Reflect.get(globalThis, "dialDraftFoilPeer") as (
    host: string, guest: string, channelId: string,
  ) => Promise<void>;
  const relay = Reflect.get(globalThis, "relayDraftFoilBytes") as (id: string, bytes: number[]) => Promise<void>;

  function channel(id: string, remote: string) {
    const connection = new class extends BinaryConnection {
      private relayQueue = Promise.resolve();
      override send(bytes: unknown) {
        requirePremise(this.open && bytes instanceof Uint8Array, "draft and room use open binary peer sessions");
        this.relayQueue = this.relayQueue.then(() => relay(id, Array.from(bytes)));
        this.pendingDecodes.push(this.relayQueue);
      }
    }(remote);
    connection.open = false;
    channels.set(id, connection);
    return connection;
  }

  installPeerTransportSelector(() => ({
    create(requestedId) {
      const id = requestedId ?? crypto.randomUUID();
      const listeners = new Map<string, Set<(...args: never[]) => void>>();
      const transport = {
        id, destroyed: false, disconnected: false,
        on(event: string, listener: (...args: never[]) => void) {
          const handlers = listeners.get(event) ?? new Set();
          handlers.add(listener);
          listeners.set(event, handlers);
          return this;
        },
        once(event: string, listener: (...args: never[]) => void) {
          const once = (...args: never[]) => {
            this.off(event, once);
            listener(...args);
          };
          return this.on(event, once);
        },
        off(event: string, listener: (...args: never[]) => void) {
          listeners.get(event)?.delete(listener);
          return this;
        },
        connect(host: string) {
          const channelId = crypto.randomUUID();
          const connection = channel(channelId, host);
          void dial(host, id, channelId).then(() => connection.simulateOpen(), (error: Error) => {
            connection.simulateError(error);
          });
          return connection;
        },
        destroy() {
          this.destroyed = true;
          peers.delete(id);
          for (const listener of listeners.get("close") ?? []) listener();
        },
        reconnect() {},
      };
      peers.set(id, async (connection) => {
        await until(() => (listeners.get("connection")?.size ?? 0) > 0);
        for (const listener of listeners.get("connection") ?? []) listener(connection as never);
      });
      void register(id).then(() => {
        for (const listener of listeners.get("open") ?? []) listener();
      });
      return transport as unknown as TransportPeer;
    },
  }));

  Reflect.set(globalThis, "acceptDraftFoilDial", async (host: string, guest: string, id: string) => {
    const accept = peers.get(host);
    requirePremise(accept, "dial reached a registered pod or announced room");
    const connection = channel(id, guest);
    await accept(connection as unknown as TransportConnection);
    connection.simulateOpen();
  });
  Reflect.set(globalThis, "receiveDraftFoilBytes", (id: string, bytes: number[]) => {
    const connection = channels.get(id);
    requirePremise(connection, "frame reached its paired transport connection");
    void connection.simulateData(new Uint8Array(bytes));
  });
  return TURN_CREDENTIALS_URL;
}

const foilProofRat = "Typhoid Rats";

function foilProofPool(kind: "Premier" | "Sealed"): PoolInput {
  const rat = { name: foilProofRat, set_code: "isd", collector_number: "120", rarity: "common", weight: 1 };
  return {
    type: "Set",
    data: {
      pools: [{
        code: "ISD", name: "Innistrad", release_date: null,
        pack_variants: [{
          weight: 1,
          contents: [
            { slot: "common", count: 1, choices: [{ sheet: "common", weight: 1 }] },
            { slot: "foil", count: 13, choices: [{ sheet: "foil", weight: 1 }] },
          ],
        }],
        pack_variants_total_weight: 1,
        sheets: {
          common: { cards: [rat], total_weight: 1, foil: false, balance_colors: false },
          foil: { cards: [{ ...rat, foil_finish: { foil: "standard" } }], total_weight: 1, foil: true, balance_colors: false, allow_duplicates: true },
        },
        prints: [],
        basic_lands: [],
      }],
      sequence: Array<string>(kind === "Sealed" ? 6 : 3).fill("ISD"),
    },
  };
}

const draft = useMultiplayerDraftStore.getState;
const foilProofRoomCode = "FDRAF";
const foilProofPregameAnswers = new Set<"ChooseStartingPlayer" | "MulliganDecision">();

async function openFoilProofDraft(open: () => Promise<DraftSessionOpenOutcome>): Promise<DraftSessionOpenOutcome> {
  try {
    return await open();
  } catch (error) {
    return { status: "failed", error: error instanceof Error ? error.message : String(error) };
  }
}

const draftFoilProof = {
  install: installDraftFoilTransport,
  host: (kind: "Premier" | "Sealed") => openFoilProofDraft(() => draft().hostDraft({
    poolInput: foilProofPool(kind), kind, podSize: 4, hostDisplayName: "Coordinator",
    tournamentFormat: "Swiss", podPolicy: "Casual", persistenceId: "foil-proof",
    preferredRoomCode: foilProofRoomCode,
  })),
  join: (seat: number) => openFoilProofDraft(() => draft().joinDraft({
    kind: "new", roomCode: foilProofRoomCode, displayName: `Drafter ${seat}`,
  })),
  start: () => draft().startDraft(false),
  pick: async () => {
    const { view, seatIndex } = draft();
    if (!view || seatIndex === null || view.seats[seatIndex].pick_status !== "Pending") return;
    const pack = view.current_pack ?? [];
    // Take the nonfoil from each opening pack, then the passed foils.
    const card = pack.find((copy) => typeof copy.printing?.resolved_finish !== "object") ?? pack[0];
    if (card) await draft().submitPick(card.instance_id);
  },
  status: () => {
    const { view, seatIndex, error, matchPairing } = draft();
    return {
      status: view?.status, seat: seatIndex, error,
      launch: matchPairing && {
        type: matchPairing.type,
        localSeat: matchPairing.localSeat,
        opponentSeat: matchPairing.type === "Bot" ? null : matchPairing.opponentSeat,
        reserved: matchPairing.type !== "Bot" && !!matchPairing.roomAdmission,
      },
    };
  },
  submit: async () => {
    const { view, workspaceState } = draft();
    requirePremise(view?.deck_submission_open && workspaceState, "the production reducer opened submission");
    const nonfoil = view.pool.findIndex((copy) => typeof copy.printing?.resolved_finish !== "object");
    const selected = view.pool.slice(nonfoil + 1)
      .filter((copy) => typeof copy.printing?.resolved_finish === "object").slice(0, 39);
    requirePremise(nonfoil >= 0 && selected.length >= 34, "the pool has an earlier nonfoil and enough later foils to force one into the opening hand");
    const ids = new Set(selected.map((copy) => copy.instance_id));
    draft().setWorkspaceState({
      ...workspaceState,
      placements: Object.fromEntries(view.pool.map((copy, order) => [copy.instance_id, {
        zone: ids.has(copy.instance_id) ? "deck" : "sideboard", row: 0, column: 0, order,
      }])),
    });
    for (let i = selected.length; i < view.min_deck_size; i++) draft().addBasicLand("Forest");
    await draft().submitDeck();
    return selected.length;
  },
  enter: async () => {
    usePreferencesStore.setState({ priorityPassingMode: "FullControl" });
    const gameId = await draft().startMatch();
    requirePremise(gameId, draft().error ?? "room attached");
    const adapter = draft().matchAdapter;
    if (adapter instanceof P2PHostAdapter) {
      const { wasm } = adapter as unknown as { wasm: WasmAdapter };
      requirePremise(wasm.getEngineClient(), "the actual match host is using the engine worker");
    }
    const container = document.createElement("div");
    document.body.append(container);
    const ready = gate();
    createRoot(container).render(createElement(GameProvider, {
      mode: "draft-match", gameId, children: null, onReady: ready.resolve,
    }));
    await ready.promise;
    return gameId;
  },
  pregame: async () => {
    const { waitingFor } = useGameStore.getState();
    const seat = getPlayerId();
    let action: Extract<GameAction, { type: "ChooseStartingPlayer" | "MulliganDecision" }>;
    if (waitingFor?.type === "ChooseStartingPlayer" && waitingFor.data.player === seat) {
      action = { type: "ChooseStartingPlayer", data: { player: 0 } };
    } else if (waitingFor?.type === "MulliganDecision"
      && waitingFor.data.pending.some((entry) => entry.player === seat && entry.phase.type === "Declare")
      && !waitingFor.data.declared?.some((entry) => entry.player === seat)) {
      action = { type: "MulliganDecision", data: { choice: { type: "Keep" } } };
    } else {
      return;
    }

    // Each endpoint keeps its first hand. Claim the answer before awaiting
    // the shared dispatch queue, which also serializes GameProvider preferences.
    if (foilProofPregameAnswers.has(action.type)) return;
    foilProofPregameAnswers.add(action.type);
    const outcome = await dispatchActionWithOutcome(action, seat);
    if (outcome.status === "refused") throw outcome.error;
    if (outcome.status === "superseded") {
      if (outcome.cause === "queue-dropped") {
        // The queue discarded the action before sending it. Recheck the live
        // decision on the next poll.
        foilProofPregameAnswers.delete(action.type);
        return;
      }
      requirePremise(
        outcome.cause === "stale-commit" || outcome.cause === "later-board" || outcome.cause === "state-withheld",
        `seat ${seat} did not complete ${action.type} (${outcome.cause})`,
      );
    }
    return action.type;
  },
  waiting: () => useGameStore.getState().waitingFor?.type,
  render: () => {
    const seat = getPlayerId();
    const state = useGameStore.getState().gameState;
    requirePremise(state && (seat === 0 || seat === 1), "the attached game owns this hand");
    const rat = state.players[seat].hand.map((id) => state.objects[id])
      .find((object) => object.name === foilProofRat);
    requirePremise(rat, "the kept hand has a selected Rat");
    const container = document.createElement("div");
    document.body.append(container);
    createRoot(container).render(createElement(PlayerHand));
    return { seat, objectId: rat.id, printing: rat.printing };
  },
};

Reflect.set(globalThis, "draftFoilProof", draftFoilProof);
