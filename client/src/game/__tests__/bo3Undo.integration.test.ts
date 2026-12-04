import "fake-indexeddb/auto";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { createElement } from "react";
import { act, cleanup, fireEvent, render, renderHook, waitFor } from "@testing-library/react";
import { afterAll, afterEach, beforeAll, expect, it, vi } from "vitest";
import init, {
  clear_game_state, export_game_state_json, get_legal_actions_for_viewer_js,
  initialize_game, restore_game_state, submit_action,
} from "@wasm/engine";
import { WasmAdapter } from "../../adapter/wasm-adapter";
import { AdapterErrorCode, persistedGameStateView } from "../../adapter/types";
import type { ActionResult, GameAction, SubmitResult, TrustedGameStateEnvelope } from "../../adapter/types";
import { BetweenGamesSideboardModal } from "../../components/multiplayer/BetweenGamesSideboardModal";
import { useDebugHandReveal } from "../../hooks/useDebugHandReveal";
import { useKeyboardShortcuts } from "../../hooks/useKeyboardShortcuts";
import { waitingPlayer } from "../../hooks/usePlayerId";
import { loadGameStrict, saveResumableGameStrict } from "../../services/gamePersistence";
import i18n from "../../i18n";
import { useAppNotificationStore } from "../../stores/appToastStore";
import { GAME_KEY_PREFIX } from "../../constants/storage";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { readIntegrationCards } from "../../test/helpers/integrationCards";
import { abandonPendingDispatches, dispatchAction, restoreGameState, undoLastAction } from "../dispatch";

const pass: GameAction = { type: "PassPriority" };
const keep: GameAction = { type: "MulliganDecision", data: { choice: { type: "Keep" } } };
const sideboard: GameAction = {
  type: "SubmitSideboard",
  data: { main: [{ name: "Forest", count: 60 }], sideboard: [{ name: "Island", count: 1 }] },
};
let adapter: WasmAdapter;
let beforeLoss: TrustedGameStateEnvelope;

function trusted(): TrustedGameStateEnvelope {
  return JSON.parse(export_game_state_json()) as TrustedGameStateEnvelope;
}

function apply(actor: number, action: GameAction): ActionResult {
  const outcome = submit_action(actor, action);
  if (outcome.status !== "applied") throw new Error(JSON.stringify({ actor, action, outcome }));
  return outcome.result as ActionResult;
}

function startMatch(): void {
  const deck = { main_deck: Array<string>(60).fill("Forest"), sideboard: ["Island"], commander: [] };
  const result = initialize_game(
    { player: deck, opponent: deck, ai_decks: [] }, 42, null, { match_type: "Bo3" }, 2, 0,
  );
  expect(result.waiting_for.type).toBe("MulliganDecision");
  apply(0, keep);
  apply(1, keep);
}

/** Generate the one-before-loss checkpoint from normal actions with no edited state. */
function reachFinalPass(): TrustedGameStateEnvelope {
  startMatch();
  let prompt = trusted().state.waiting_for;
  let previous = trusted();
  const sinceCheckpoint: [number, GameAction][] = [];
  for (let step = 0; step < 3000; step++) {
    if (step % 100 === 0) {
      previous = trusted();
      sinceCheckpoint.length = 0;
    }
    const actor = waitingPlayer(prompt);
    if (actor === null) throw new Error(`Unexpected prompt before defeat: ${prompt.type}`);
    let action: GameAction;
    switch (prompt.type) {
      case "Priority": action = pass; break;
      case "DeclareAttackers": action = { type: "DeclareAttackers", data: { attacks: [], bands: [] } }; break;
      case "DeclareBlockers": action = { type: "DeclareBlockers", data: { assignments: [] } }; break;
      default: [action] = get_legal_actions_for_viewer_js(actor).actions as GameAction[];
    }
    const result = apply(actor, action);
    prompt = result.waiting_for;
    if (prompt.type === "BetweenGamesSideboard") {
      expect(actor).toBe(0);
      expect(action).toEqual(pass);
      expect(result.events).toContainEqual(expect.objectContaining({ type: "GameOver" }));
      expect(trusted().state.match_score?.p0_wins).toBe(1);
      restore_game_state(JSON.stringify(previous));
      for (const [seat, replayed] of sinceCheckpoint) apply(seat, replayed);
      const checkpoint = trusted();
      expect(checkpoint.state.game_number ?? 1).toBe(1);
      expect(checkpoint.state.players[1].library).toHaveLength(0);
      return checkpoint;
    }
    sinceCheckpoint.push([actor, action]);
  }
  throw new Error("The game did not end by drawing from the empty library");
}

beforeAll(async () => {
  const bytes = await readFile(resolve(__dirname, "../../wasm/engine_wasm_bg.wasm"));
  await init({ module_or_path: await WebAssembly.compile(bytes) });
  const faces = await readIntegrationCards();
  const cards = JSON.stringify({ forest: faces.forest, island: faces.island });
  vi.stubGlobal("Worker", undefined);
  vi.stubGlobal("fetch", async () => new Response(cards));
  adapter = new WasmAdapter();
  await adapter.initialize();
  await adapter.warmCardDatabase();
  beforeLoss = reachFinalPass();
}, 120_000);

afterEach(() => {
  cleanup();
  abandonPendingDispatches();
  vi.restoreAllMocks();
  // Keep the same initialized fallback for the next test.
  useGameStore.setState({ adapter: null });
  useGameStore.getState().reset();
  clear_game_state();
});

afterAll(() => {
  adapter?.dispose();
  vi.unstubAllGlobals();
});

async function seed(gameId: string, checkpoint: TrustedGameStateEnvelope): Promise<void> {
  await adapter.restoreState(checkpoint);
  const snapshot = await adapter.getSnapshot();
  const scope = snapshot.localPosition?.scope;
  if (!scope) throw new Error("Expected a playable local checkpoint scope");
  usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
  useGameStore.setState({
    adapter, gameId, gameMode: "local",
    stateHistory: [{ state: checkpoint, scope, logSeq: 0 }],
    turnCheckpoints: [{ state: checkpoint, scope }],
  });
  useGameStore.getState().commitEngineSnapshot(snapshot);
  await saveResumableGameStrict(gameId, checkpoint);
}

async function expectSideboard(gameId: string): Promise<void> {
  const saved = await loadGameStrict(gameId);
  if (!saved) throw new Error("Expected a resumable match");
  expect(persistedGameStateView(saved)).toMatchObject({
    game_number: 2, match_score: { p0_wins: 1 }, waiting_for: { type: "BetweenGamesSideboard" },
  });
  await useGameStore.getState().resumeGame(gameId, adapter, saved);
  expect(useGameStore.getState().gameState).toMatchObject({
    game_number: 2, match_score: { p0_wins: 1 }, waiting_for: { type: "BetweenGamesSideboard" },
  });
  expect(useGameStore.getState().turnCheckpoints).toEqual([]);
}

function defer<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => { resolve = done; });
  return { promise, resolve };
}

/** Apply the final pass in the real reducer then hold its dispatch before any save. */
async function parkFinalDispatch(gameId: string) {
  await seed(gameId, beforeLoss);
  const submit = adapter.submitAction.bind(adapter);
  const reached = defer<void>();
  const release = defer<void>();
  const held = vi.spyOn(adapter, "submitAction").mockImplementationOnce(async (action, actor): Promise<SubmitResult> => {
    const result = await submit(action, actor);
    reached.resolve();
    await release.promise;
    return result;
  });
  const inFlight = dispatchAction(pass, 0);
  await reached.promise;
  expect(held).toHaveBeenCalledWith(pass, 0);
  expect(trusted().state.match_score?.p0_wins).toBe(1);
  expect(trusted().state.waiting_for.type).toBe("BetweenGamesSideboard");
  expect(useGameStore.getState().gameState?.game_number ?? 1).toBe(1);
  const saved = await loadGameStrict(gameId);
  expect(saved && (persistedGameStateView(saved).game_number ?? 1)).toBe(1);
  return async () => { release.resolve(); await inFlight; };
}

it("retires finished-game history before Z can rewind, then undoes a real game-two pass", async () => {
  await seed("bo3-keyboard", beforeLoss);
  const restore = vi.spyOn(adapter, "restoreState");
  renderHook(() => useKeyboardShortcuts());

  await act(async () => { await useGameStore.getState().dispatch(pass); });
  const board = useGameStore.getState();
  if (board.waitingFor?.type !== "BetweenGamesSideboard") throw new Error("Expected the mounted sideboard");
  const view = board.waitingFor.data;
  const pool = board.gameState?.deck_pools?.find(({ player }) => player === view.player);
  if (!pool) throw new Error("Expected a real player deck pool");
  const sideboardView = render(createElement(BetweenGamesSideboardModal, {
    pool, score: view.score, gameNumber: view.game_number,
    minMainDeckSize: view.min_main_deck_size, maxSideboardSize: view.max_sideboard_size,
    onSubmit: vi.fn(),
  }));
  expect(board.stateHistory).toEqual([]);
  expect(board.turnCheckpoints).toEqual([]);
  const button = sideboardView.container.querySelector("button");
  if (!button) throw new Error("Expected an interactive sideboard");
  await act(async () => {
    fireEvent.keyDown(button, { key: "z", code: "KeyZ" });
  });
  expect(restore).not.toHaveBeenCalled();
  expect(trusted().state.match_score?.p0_wins).toBe(1);

  apply(0, sideboard);
  apply(1, sideboard);
  const chooser = waitingPlayer(trusted().state.waiting_for);
  if (chooser === null) throw new Error("Expected the game-two play/draw chooser");
  apply(chooser, { type: "ChoosePlayDraw", data: { play_first: chooser === 0 } });
  apply(0, keep);
  apply(1, keep);
  useGameStore.getState().commitEngineSnapshot(await adapter.getSnapshot());
  expect(trusted().state.waiting_for).toMatchObject({ type: "Priority", data: { player: 0 } });
  await act(async () => { await useGameStore.getState().dispatch(pass); });
  expect(trusted().state.waiting_for).toMatchObject({ type: "Priority", data: { player: 1 } });
  await act(async () => { await undoLastAction(); });
  expect(restore).toHaveBeenCalledWith(expect.anything(), { kind: "checkpoint", scope: expect.any(String) });
  expect(trusted().state).toMatchObject({
    game_number: 2, match_score: { p0_wins: 1 }, waiting_for: { type: "Priority", data: { player: 0 } },
  });
  await expect(restoreGameState(beforeLoss, { source: "external" })).resolves.toBeNull();
  expect(trusted().state.game_number ?? 1).toBe(1);
}, 30_000);

it("preserves ordinary keyboard Undo in game one", async () => {
  startMatch();
  await seed("bo3-same-game", trusted());
  renderHook(() => useKeyboardShortcuts());
  await act(async () => { await useGameStore.getState().dispatch(pass); });
  expect(trusted().state.waiting_for).toMatchObject({ type: "Priority", data: { player: 1 } });
  await act(async () => { fireEvent.keyDown(document.body, { key: "z", code: "KeyZ" }); });
  await waitFor(() => expect(trusted().state.waiting_for).toMatchObject({ type: "Priority", data: { player: 0 } }));
  expect(trusted().state.game_number ?? 1).toBe(1);
}, 30_000);

it.each(["undo", "debug"] as const)("recovers and reloads the finished match after a stale %s", async (origin) => {
  const gameId = `bo3-before-first-save-${origin}`;
  const releaseDispatch = await parkFinalDispatch(gameId);
  const restore = vi.spyOn(adapter, "restoreState");
  const scope = useGameStore.getState().localPosition?.scope;
  if (!scope) throw new Error("Expected rendered game-one scope");
  await act(async () => {
    if (origin === "debug") await restoreGameState({ state: beforeLoss, scope }, { preserveCheckpoints: true });
    else await undoLastAction();
  });
  expect(restore).toHaveBeenCalledWith(beforeLoss, { kind: "checkpoint", scope });
  await expect(restore.mock.results[0].value).rejects.toMatchObject({ code: AdapterErrorCode.STALE_ACTION });
  await releaseDispatch();
  await expectSideboard(gameId);
}, 30_000);

it.each(["before-readback", "during-export"] as const)("a Show AI Hand projection %s preserves the boundary save", async (order) => {
  const gameId = `bo3-reveal-${order}`;
  const releaseDispatch = await parkFinalDispatch(gameId);
  const getSnapshot = adapter.getSnapshot.bind(adapter);
  const exportState = adapter.captureLocalCheckpoint.bind(adapter);
  const readbackReached = defer<number>();
  const releaseReadback = defer<void>();
  const exportReached = defer<void>();
  const releaseExport = defer<void>();
  const baseline = await getSnapshot();
  expect(baseline.state.derived?.state_revision).toEqual(expect.any(Number));
  vi.spyOn(adapter, "getSnapshot").mockImplementationOnce(async () => {
    const snapshot = await getSnapshot();
    readbackReached.resolve(snapshot.seq);
    if (order === "before-readback") await releaseReadback.promise;
    return snapshot;
  });
  const exportSpy = vi.spyOn(adapter, "captureLocalCheckpoint").mockImplementationOnce(async (expected) => {
    const saved = await exportState(expected);
    exportReached.resolve();
    await releaseExport.promise;
    return saved;
  });
  const reveal = vi.spyOn(adapter, "setDebugHandReveal");
  const undo = undoLastAction();
  const readbackSeq = await readbackReached.promise;
  if (order === "during-export") await exportReached.promise;
  renderHook(() => useDebugHandReveal(true));
  await waitFor(() => expect(useGameStore.getState().lastCommittedSeq).toBeGreaterThan(readbackSeq));
  expect(reveal).toHaveBeenCalledWith(true);
  expect(useGameStore.getState().localPosition?.position).toBe(baseline.localPosition?.position);
  expect(useGameStore.getState().localPosition?.installation).toBe(baseline.localPosition?.installation);
  const old = await loadGameStrict(gameId);
  expect(old && (persistedGameStateView(old).game_number ?? 1)).toBe(1);

  releaseReadback.resolve();
  releaseExport.resolve();
  await undo;
  expect(exportSpy).toHaveBeenCalledOnce();
  await releaseDispatch();
  await expectSideboard(gameId);
}, 30_000);

it.each(["export refusal", "empty export", "IndexedDB rejection"] as const)("does not rewind or discard the save after %s", async (failure) => {
  const gameId = "bo3-failed-" + failure;
  const releaseDispatch = await parkFinalDispatch(gameId);
  useAppNotificationStore.getState().clearNotification();
  const notifications = vi.spyOn(useAppNotificationStore.getState(), "showNotification");
  const existing = await loadGameStrict(gameId);
  const put = IDBObjectStore.prototype.put;
  const rejectedWrite = vi.spyOn(IDBObjectStore.prototype, "put").mockImplementation(function (this: IDBObjectStore, value, key) {
    if (failure === "IndexedDB rejection" && key === GAME_KEY_PREFIX + gameId) throw new Error("quota exceeded");
    return put.call(this, value, key);
  });
  if (failure === "export refusal") {
    vi.spyOn(adapter, "captureLocalCheckpoint").mockRejectedValueOnce(new Error("trusted export refused"));
  } else if (failure === "empty export") {
    vi.spyOn(adapter, "captureLocalCheckpoint").mockResolvedValueOnce(undefined as never);
  }
  try {
    await undoLastAction();
    await releaseDispatch();
    expect(useGameStore.getState().gameState?.match_score).toMatchObject({ p0_wins: 1, p1_wins: 0 });
    expect(waitingPlayer(useGameStore.getState().waitingFor)).toBeDefined();
    expect(trusted().state.match_phase).toBe("BetweenGames");
    expect(await loadGameStrict(gameId)).toEqual(existing);
    expect(notifications).toHaveBeenCalledExactlyOnceWith({
      title: i18n.t("game:gameProvider.toasts.localSaveFailed"),
      description: "",
    });
  } finally {
    rejectedWrite.mockRestore();
    notifications.mockRestore();
  }
}, 30_000);

it.each(["new-revision", "replacement"] as const)("skips a delayed recovery save after %s", async (advance) => {
  const gameId = `bo3-stale-export-${advance}`;
  const releaseDispatch = await parkFinalDispatch(gameId);
  const exportState = adapter.captureLocalCheckpoint.bind(adapter);
  const exportReached = defer<void>();
  const releaseExport = defer<void>();
  vi.spyOn(adapter, "captureLocalCheckpoint").mockImplementationOnce(async (expected) => {
    const saved = await exportState(expected);
    exportReached.resolve();
    await releaseExport.promise;
    return saved;
  });

  const undo = undoLastAction();
  await exportReached.promise;
  const before = await adapter.getSnapshot();
  if (advance === "new-revision") {
    await adapter.submitAction(sideboard, 0);
    const later = await adapter.getSnapshot();
    expect(later.state.game_number).toBe(2);
    expect(later.localPosition?.position).not.toBe(before.localPosition?.position);
    expect(later.localPosition?.installation).toBe(before.localPosition?.installation);
    expect(useGameStore.getState().commitEngineSnapshot(later)).toBe(true);
  } else {
    await expect(restoreGameState(beforeLoss, { source: "external" })).resolves.toBeNull();
    expect(trusted().state.game_number ?? 1).toBe(1);
  }
  releaseExport.resolve();
  await undo;
  await releaseDispatch();
  const saved = await loadGameStrict(gameId);
  expect(saved && (persistedGameStateView(saved).game_number ?? 1)).toBe(1);
}, 30_000);
