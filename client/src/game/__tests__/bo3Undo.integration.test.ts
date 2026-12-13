import "fake-indexeddb/auto";
import * as idb from "idb-keyval";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { createElement } from "react";
import { act, cleanup, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { afterAll, afterEach, beforeAll, expect, it, vi } from "vitest";
import init, {
  clear_game_state, export_game_state_json, get_legal_actions_for_viewer_js,
  initialize_game, restore_game_state, submit_action,
} from "@wasm/engine";
import { formatMetadata } from "../../data/formatRegistry";
import { WasmAdapter } from "../../adapter/wasm-adapter";
import { director, type DirectorInput } from "../../animation/director";
import { audioManager } from "../../audio/AudioManager";
import { AdapterError, AdapterErrorCode, persistedGameStateView } from "../../adapter/types";
import type { ActionResult, EngineSnapshot, GameAction, GameState, LocalCaptureResult, LocalMutationRequest, LocalMutationResult, LocalResumeInstall, PersistedGameState, TrustedGameStateEnvelope } from "../../adapter/types";
import { DebugPanel } from "../../components/chrome/DebugPanel";
import { ContestOverlay } from "../../components/contest/ContestOverlay";
import { BetweenGamesSideboardModal } from "../../components/multiplayer/BetweenGamesSideboardModal";
import { useDebugHandReveal } from "../../hooks/useDebugHandReveal";
import { useGameplayPreferencesSync } from "../../hooks/useGameplayPreferencesSync";
import { useKeyboardShortcuts } from "../../hooks/useKeyboardShortcuts";
import { waitingPlayer } from "../../hooks/usePlayerId";
import { loadGameStrict } from "../../services/gamePersistence";
import { gameStateFromImportText } from "../../services/gameStateImport";
import i18n from "../../i18n";
import { useAppNotificationStore } from "../../stores/appToastStore";
import { DEFAULT_AI_DIFFICULTY } from "../../constants/ai";
import { GAME_CHECKPOINTS_PREFIX, GAME_KEY_PREFIX } from "../../constants/storage";
import { useContestStore } from "../../stores/contestStore";
import { getLocalGameBinding, retainsLocalGameBinding, submitLocalMutation, useGameStore } from "../../stores/gameStore";
import { isEngineRecovering } from "../../stores/engineRecoveryGate";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useUiStore } from "../../stores/uiStore";
import { readIntegrationCards } from "../../test/helpers/integrationCards";
import { abandonPendingDispatches, dispatchAction, dispatchActionWithOutcome, dispatchAiActionProposal, isDispatchIdle, reachedEngine, restoreGameState, undoLastAction } from "../dispatch";
import { attemptStateRehydrate, onEngineLost, onNonFatalPanic, RECOVERY_DEADLINE_MS, routePanic } from "../engineRecovery";
import { dispatchPassTurn } from "../passTurnRequest";

// Keep all storage real, including the cleanup lookup held by the writer test.
vi.mock("idb-keyval", async (original) => ({ ...await original<typeof import("idb-keyval")>() }));

const pass: GameAction = { type: "PassPriority" };
const keep: GameAction = { type: "MulliganDecision", data: { choice: { type: "Keep" } } };
const sideboard: GameAction = {
  type: "SubmitSideboard",
  data: { main: [{ name: "Forest", count: 60 }], sideboard: [{ name: "Island", count: 1 }] },
};
let adapter: WasmAdapter;
let beforeLoss: TrustedGameStateEnvelope;

const rawGameStore = idb.createStore("phase-game-state", "phase-game-state");
const decoderMessage = /^Failed to deserialize GameState: .*unknown variant `InvalidBo3WaitingTag`/;
type CompletedMutation = Extract<LocalMutationResult, { kind: "completed" }>;

function trusted(): TrustedGameStateEnvelope {
  return JSON.parse(export_game_state_json()) as TrustedGameStateEnvelope;
}

function apply(actor: number, action: GameAction): ActionResult {
  const outcome = submit_action(actor, action);
  if (outcome.status !== "applied") throw new Error(JSON.stringify({ actor, action, outcome }));
  return outcome.result as ActionResult;
}

function startMatch(freeformDeck?: string[], firstPlayer = 0): void {
  const deck = { main_deck: freeformDeck ?? Array<string>(60).fill("Forest"), sideboard: ["Island"], commander: [] };
  const config = freeformDeck ? formatMetadata("Freeform")!.default_config : null;
  const result = initialize_game(
    { player: deck, opponent: deck, ai_decks: [] }, 42, config, { match_type: "Bo3" }, 2, firstPlayer,
  );
  expect(result).toMatchObject({ waiting_for: { type: "MulliganDecision" } });
  apply(firstPlayer, keep);
  apply(1 - firstPlayer, keep);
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
  const names = ["forest", "island", "mountain", "lightning bolt", "counterspell", "eye to eye", "memnite", "summoner's pact"];
  const cards = JSON.stringify(Object.fromEntries(names.map((name) => [name, faces[name]])));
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
  vi.useRealTimers();
  useContestStore.getState().reset();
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
  usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
  useGameStore.setState({ gameMode: "local" });
  await expect(useGameStore.getState().resumeGame(gameId, adapter, checkpoint)).resolves.toBe("installed");
  const position = useGameStore.getState().localPosition;
  const scope = position?.scope;
  if (!position || !scope) throw new Error("Expected a playable local checkpoint scope");
  // The checkpoint is the installed game, so it is in the engine's live Undo window.
  useGameStore.setState({
    stateHistory: [{ state: checkpoint, scope, undoWindow: position.undoWindow, logSeq: 0 }],
    turnCheckpoints: [{ state: checkpoint, scope }],
  });
  await waitFor(async () => {
    const saved = await loadGameStrict(gameId);
    expect(saved).toMatchObject({ state: { game_number: checkpoint.state.game_number, waiting_for: checkpoint.state.waiting_for } });
  });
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

async function rawLocalSave(gameId: string) {
  return {
    game: await idb.get<PersistedGameState>(GAME_KEY_PREFIX + gameId, rawGameStore),
    ring: await idb.get<PersistedGameState[]>(GAME_CHECKPOINTS_PREFIX + gameId, rawGameStore),
  };
}

async function seedGameOneSave(gameId: string, checkpoint = beforeLoss) {
  await seed(gameId, checkpoint);
  await idb.set(GAME_CHECKPOINTS_PREFIX + gameId, [checkpoint], rawGameStore);
  const prior = await rawLocalSave(gameId);
  if (!prior.game) throw new Error("Expected an actual game-one save");
  const saved = persistedGameStateView(prior.game);
  expect(saved.game_number ?? 1).toBe(1);
  expect(saved.waiting_for.type).toBe("Priority");
  expect(prior.ring).toEqual([checkpoint]);
  return prior;
}

function invalidImport(exported: TrustedGameStateEnvelope, tag = "InvalidBo3WaitingTag"): PersistedGameState {
  const invalid = {
    ...exported,
    state: { ...exported.state, waiting_for: { ...exported.state.waiting_for, type: tag } },
  };
  const parsed = gameStateFromImportText(JSON.stringify(invalid));
  expect(parsed).toEqual(invalid);
  if (typeof parsed === "string") throw new Error(parsed);
  return parsed;
}

function holdDecoderRejection(restore = adapter.restoreState.bind(adapter)) {
  const reached = defer<unknown>();
  const release = defer<void>();
  vi.spyOn(adapter, "restoreState").mockImplementationOnce(async (...args) => {
    try {
      await restore(...args);
    } catch (error) {
      reached.resolve(error);
      await release.promise;
      throw error;
    }
    throw new Error("Expected Rust to reject the import");
  });
  return { reached, release };
}

function mountDebugImport() {
  const { debugPanelOpen, debugPanelTab } = useUiStore.getState();
  useUiStore.setState({ debugPanelOpen: true, debugPanelTab: "console" });
  const panel = render(createElement(DebugPanel));
  const field = screen.getByPlaceholderText("Paste GameState JSON...");
  return {
    field,
    container: panel.container,
    submit(text: string) {
      fireEvent.change(field, { target: { value: text } });
      fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    },
    upload(text: string, name: string) {
      const input = panel.container.querySelector<HTMLInputElement>('input[type="file"]');
      if (!input) throw new Error("Expected the mounted Debug Panel import file control");
      fireEvent.change(input, { target: { files: [new File([text], name, { type: "application/json" })] } });
    },
    close() {
      panel.unmount();
      useUiStore.setState({ debugPanelOpen, debugPanelTab });
    },
  };
}

async function readDebugSavePair(gameId: string) {
  return idb.getMany([GAME_KEY_PREFIX + gameId, GAME_CHECKPOINTS_PREFIX + gameId], rawGameStore);
}

function holdDebugCapture() {
  const capture = adapter.captureLocalCheckpoint.bind(adapter);
  const incumbent = getLocalGameBinding();
  const reached = defer<{
    binding: NonNullable<ReturnType<typeof getLocalGameBinding>>;
    position: string;
  }>();
  const release = defer<void>();
  const calls = vi.spyOn(adapter, "captureLocalCheckpoint").mockImplementationOnce(async (position) => {
    const binding = getLocalGameBinding();
    expect(binding).toBeDefined();
    expect(binding).not.toBe(incumbent);
    expect(position).toBe(binding?.position?.position);
    expect(position).toBe(useGameStore.getState().localPosition?.position);
    reached.resolve({ binding: binding!, position: position! });
    await release.promise;
    return capture(position);
  });
  return { reached, release, calls, capture };
}

function forwardReceipt(receipt: LocalMutationResult): CompletedMutation {
  expect(receipt).toMatchObject({ kind: "completed", outcome: { status: "applied" } });
  if (receipt.kind !== "completed" || receipt.outcome.status !== "applied" || !receipt.after) {
    throw new Error("Expected the applied game-one final pass");
  }
  expect(receipt.after).toMatchObject({ gameNumber: 2, installation: receipt.before.installation, scope: null });
  expect(receipt.after.position).not.toBe(receipt.before.position);
  expect(receipt.outcome.result.events).toContainEqual(expect.objectContaining({ type: "GameOver" }));
  expect(receipt.outcome.result.log_entries?.length).toBeGreaterThan(0);
  return receipt;
}

function expectReceiptSidecars(receipt: CompletedMutation) {
  if (receipt.outcome.status !== "applied") throw new Error("Expected applied receipt sidecars");
  const store = useGameStore.getState();
  expect(store.eventHistory).toEqual(receipt.outcome.result.events);
  expect(store.logHistory).toEqual(receipt.outcome.result.log_entries?.map((entry, seq) => ({ ...entry, seq })));
}

/** Apply the final pass in the real reducer then hold its dispatch before any save. */
async function parkFinalDispatch(gameId: string) {
  await seed(gameId, beforeLoss);
  const submit = adapter.mutateLocal.bind(adapter);
  const reached = defer<void>();
  const release = defer<void>();
  const held = vi.spyOn(adapter, "mutateLocal").mockImplementationOnce(async (request, admit) => {
    const result = await submit(request, admit);
    expect(result).toMatchObject({ kind: "completed", outcome: { status: "applied" } });
    reached.resolve();
    await release.promise;
    return result;
  });
  const submission = useGameStore.getState().gameState?.derived?.pass_submission;
  expect(submission).toBeTruthy();
  const inFlight = dispatchAction(pass, 0);
  await reached.promise;
  expect(held).toHaveBeenCalledWith(expect.objectContaining({
    command: { kind: "interaction", actor: 0, submission },
  }), expect.anything());
  expect(trusted().state.match_score?.p0_wins).toBe(1);
  expect(trusted().state.waiting_for.type).toBe("BetweenGamesSideboard");
  expect(useGameStore.getState().gameState?.game_number ?? 1).toBe(1);
  const saved = await loadGameStrict(gameId);
  expect(saved && (persistedGameStateView(saved).game_number ?? 1)).toBe(1);
  return async () => { release.resolve(); await inFlight; };
}

/**
 * Pass by ordinary actions until P0 may play a land, then play a Forest
 * (moving a card out of a hidden zone closes the Undo window). Returns it.
 */
function advanceToMainWithForest(): number {
  for (let step = 0; step < 20; step++) {
    const { actions } = get_legal_actions_for_viewer_js(0) as { actions: GameAction[] };
    const play = actions.find((action) => action.type === "PlayLand");
    if (play?.type === "PlayLand") {
      apply(0, play);
      return play.data.object_id;
    }
    const actor = waitingPlayer(trusted().state.waiting_for);
    if (actor === null) break;
    apply(actor, pass);
  }
  throw new Error("P0 never reached a main phase with a land to play");
}

/** Game one at P0's first main phase, with a Forest P0 played. Returns the Forest. */
function startAtMainWithForest(): number {
  startMatch();
  return advanceToMainWithForest();
}

/** The engine-authored mana activation of P0's `land`. */
async function manaAction(land: number): Promise<GameAction> {
  const legal = await adapter.getLegalActionsForViewer(0);
  const action = [...legal.actions, ...(legal.legalActionsByObject?.[land] ?? [])].find((candidate) =>
    (candidate.type === "TapLandForMana" || candidate.type === "ActivateManaSource")
    && candidate.data.selection.source.object_id === land);
  if (!action) throw new Error("Expected the Forest's mana ability");
  return action;
}

/** Tap `forest` for mana through the store's dispatch: a reversible step. */
async function tapForest(forest: number): Promise<void> {
  const before = useGameStore.getState().stateHistory.length;
  const tap = await manaAction(forest);
  await act(async () => { await useGameStore.getState().dispatch(tap); });
  expect(trusted().state.objects[forest].tapped).toBe(true);
  expect(useGameStore.getState().stateHistory).toHaveLength(before + 1);
}

it("retires finished-game history before Z can rewind, then undoes a real game-two step", async () => {
  await seed("bo3-keyboard", beforeLoss);
  const restore = vi.spyOn(adapter, "undoToCheckpoint");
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
  const forest = advanceToMainWithForest();
  useGameStore.getState().commitEngineSnapshot(await adapter.getSnapshot());
  expect(useGameStore.getState().stateHistory, "playing a land closed the window").toEqual([]);
  await tapForest(forest);
  await act(async () => { await undoLastAction(); });
  expect(restore).toHaveBeenCalledWith(expect.objectContaining({ state: expect.anything(), scope: expect.any(String) }));
  expect(trusted().state).toMatchObject({
    game_number: 2, match_score: { p0_wins: 1 }, waiting_for: { type: "Priority", data: { player: 0 } },
  });
  expect(trusted().state.objects[forest].tapped).toBe(false);
  // The finished game one is outside this game: an import cannot reach it as a rewind.
  await expect(restoreGameState(beforeLoss, { source: "external" })).resolves.toBeNull();
  expect(trusted().state.game_number ?? 1).toBe(1);
}, 30_000);

it("preserves ordinary keyboard Undo in game one, up to the pass that closes its window", async () => {
  const forest = startAtMainWithForest();
  await seed("bo3-same-game", trusted());
  renderHook(() => useKeyboardShortcuts());
  await tapForest(forest);
  await act(async () => { fireEvent.keyDown(document.body, { key: "z", code: "KeyZ" }); });
  await waitFor(() => expect(trusted().state.objects[forest].tapped).toBe(false));
  expect(trusted().state.waiting_for).toMatchObject({ type: "Priority", data: { player: 0 } });
  expect(trusted().state.game_number ?? 1).toBe(1);

  // The Forest tapped again is the ring's newest step, in the live window.
  await tapForest(forest);
  const beforePass = useGameStore.getState();
  const tapStep = beforePass.stateHistory.at(-1);
  if (!tapStep) throw new Error("Expected the tap's checkpoint");
  expect(tapStep.undoWindow).toBe(beforePass.localPosition?.undoWindow);
  expect(persistedGameStateView(tapStep.state).objects[forest].tapped).toBe(false);

  // A priority pass closes the window: the tap's checkpoint goes with every
  // older one, and nothing before the pass is an Undo step.
  await act(async () => { await useGameStore.getState().dispatch(pass); });
  expect(trusted().state.waiting_for).toMatchObject({ type: "Priority", data: { player: 1 } });
  expect(useGameStore.getState().stateHistory).toEqual([]);
  const undo = vi.spyOn(adapter, "undoToCheckpoint");
  await act(async () => { fireEvent.keyDown(document.body, { key: "z", code: "KeyZ" }); });
  expect(undo).not.toHaveBeenCalled();
  expect(trusted().state.waiting_for).toMatchObject({ type: "Priority", data: { player: 1 } });
}, 30_000);

it.each(["undo", "debug"] as const)("recovers and reloads the finished match after a stale %s", async (origin) => {
  const gameId = `bo3-before-first-save-${origin}`;
  const releaseDispatch = await parkFinalDispatch(gameId);
  const restore = vi.spyOn(adapter, "undoToCheckpoint");
  const scope = useGameStore.getState().localPosition?.scope;
  if (!scope) throw new Error("Expected rendered game-one scope");
  await act(async () => {
    if (origin === "debug") await restoreGameState({ state: beforeLoss, scope }, { preserveCheckpoints: true });
    else await undoLastAction();
  });
  if (origin === "debug") expect(restore).toHaveBeenCalledWith(expect.objectContaining({ state: beforeLoss, scope }), "turnStart");
  else expect(restore).toHaveBeenCalledWith(expect.objectContaining({ state: beforeLoss, scope }));
  await expect(restore.mock.results[0].value).rejects.toMatchObject({ code: AdapterErrorCode.STALE_ACTION });
  await releaseDispatch();
  await waitFor(async () => {
    const saved = await loadGameStrict(gameId);
    expect(saved && persistedGameStateView(saved).waiting_for.type).toBe("BetweenGamesSideboard");
  });
  await expectSideboard(gameId);
}, 30_000);

it.each(["before-capture", "during-capture"] as const)("a newer Show AI Hand projection %s keeps the exact boundary save and sidecars", async (order) => {
  const gameId = `bo3-reveal-${order}`;
  const releaseDispatch = await parkFinalDispatch(gameId);
  const capture = adapter.captureLocalCheckpoint.bind(adapter);
  const captureReached = defer<void>();
  const releaseCapture = defer<void>();
  const baseline = await adapter.getSnapshot();
  const captureSpy = vi.spyOn(adapter, "captureLocalCheckpoint").mockImplementationOnce(async (expected) => {
    const saved = await capture(expected);
    captureReached.resolve();
    await releaseCapture.promise;
    return saved;
  });
  const reveal = vi.spyOn(adapter, "setDebugHandReveal");

  await undoLastAction();
  expect(captureSpy).not.toHaveBeenCalled();
  const finishing = order === "during-capture" ? releaseDispatch() : undefined;
  if (finishing) await captureReached.promise;
  renderHook(() => useDebugHandReveal(true));
  await waitFor(() => expect(useGameStore.getState().lastCommittedSeq).toBeGreaterThan(baseline.seq));
  expect(reveal).toHaveBeenCalledWith(true);
  expect(useGameStore.getState().localPosition?.position).toBe(baseline.localPosition?.position);
  const old = await loadGameStrict(gameId);
  expect(old && (persistedGameStateView(old).game_number ?? 1)).toBe(1);

  releaseCapture.resolve();
  await (finishing ?? releaseDispatch());
  expect(captureSpy).toHaveBeenCalledExactlyOnceWith(baseline.localPosition?.position);
  expect(useGameStore.getState().eventHistory.filter((event) => event.type === "GameOver")).toHaveLength(1);
  await waitFor(async () => {
    const saved = await loadGameStrict(gameId);
    expect(saved && persistedGameStateView(saved).waiting_for.type).toBe("BetweenGamesSideboard");
  });
  await expectSideboard(gameId);
}, 30_000);

it.each(["retained", "expired"] as const)("keeps the projected finishing receipt's capture under recovery only while %s", async (disposition) => {
  const gameId = "bo3-project-before-recovery-" + disposition;
  const releaseDispatch = await parkFinalDispatch(gameId);
  const binding = getLocalGameBinding()!;
  const applied = binding.delivery[0]?.outcome;
  if (typeof applied !== "object") throw new Error("Expected the observed finishing receipt");
  const receipt = forwardReceipt(applied);
  await idb.set(GAME_CHECKPOINTS_PREFIX + gameId, [beforeLoss], rawGameStore);
  const old = await rawLocalSave(gameId);
  expect(old.game && (persistedGameStateView(old.game).game_number ?? 1)).toBe(1);
  expect(old.ring).toEqual([beforeLoss]);
  const capture = vi.spyOn(adapter, "captureLocalCheckpoint");
  const stinger = vi.spyOn(audioManager, "playStinger").mockImplementation(() => {});
  const writes = vi.spyOn(IDBObjectStore.prototype, "put");
  const reveal = vi.spyOn(adapter, "setDebugHandReveal");
  const resume = adapter.resumeLocalGame.bind(adapter);
  const probed = defer<LocalResumeInstall>();
  const releaseProbe = defer<void>();
  const probe = vi.spyOn(adapter, "resumeLocalGame").mockImplementationOnce(async (...args) => {
    const outcome = await resume(...args);
    probed.resolve(outcome);
    await releaseProbe.promise;
    return outcome;
  });
  let recovery: Promise<unknown> | undefined;
  try {
    renderHook(() => useDebugHandReveal(true));
    await waitFor(() => expect(useGameStore.getState().localPosition).toEqual(receipt.after));
    expect(reveal).toHaveBeenCalledWith(true);
    expect(binding.delivered.has(receipt)).toBe(true);
    expectReceiptSidecars(receipt);
    expect(capture).not.toHaveBeenCalled();
    if (disposition === "expired") vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const restoring = attemptStateRehydrate(binding);
    recovery = restoring;
    expect(await probed.promise).toMatchObject({ kind: "current", snapshot: { localPosition: receipt.after } });
    expect(isEngineRecovering(useGameStore.getState())).toBe(true);
    await releaseDispatch();
    expect(capture).not.toHaveBeenCalled();
    expect(stinger).not.toHaveBeenCalled();
    expect(writes).not.toHaveBeenCalled();
    expect(await rawLocalSave(gameId)).toEqual(old);

    if (disposition === "expired") {
      await vi.advanceTimersByTimeAsync(RECOVERY_DEADLINE_MS);
      await expect(restoring).resolves.toMatchObject({ kind: "failed" });
      releaseProbe.resolve();
      await probe.mock.results[0].value;
      await vi.advanceTimersByTimeAsync(0);
      expect(getLocalGameBinding()).toBeUndefined();
      expect(useGameStore.getState().localPosition).toEqual(receipt.after);
      expect(useGameStore.getState().eventHistory).toEqual(
        receipt.outcome.status === "applied" ? receipt.outcome.result.events : [],
      );
      expect(capture).not.toHaveBeenCalled();
      expect(stinger).not.toHaveBeenCalled();
      expect(writes).not.toHaveBeenCalled();
      expect(await rawLocalSave(gameId)).toEqual(old);
    } else {
      releaseProbe.resolve();
      await expect(restoring).resolves.toMatchObject({ kind: "current" });
      await waitFor(() => expect(capture).toHaveBeenCalledExactlyOnceWith(receipt.after?.position));
      const captured = await capture.mock.results[0].value;
      if (captured.kind !== "captured") throw new Error("Expected the exact finishing save");
      await waitFor(async () => expect(await rawLocalSave(gameId)).toEqual({ game: captured.state, ring: [] }));
      expect(writes.mock.calls).toEqual([[captured.state, GAME_KEY_PREFIX + gameId], [[], GAME_CHECKPOINTS_PREFIX + gameId]]);
      const [saveStore, ringStore] = writes.mock.contexts as IDBObjectStore[];
      expect(saveStore.transaction).toBe(ringStore.transaction);
      expect(stinger).toHaveBeenCalledExactlyOnceWith("victory");
      expectReceiptSidecars(receipt);
      await expectSideboard(gameId);
    }
  } finally {
    releaseProbe.resolve();
    await Promise.allSettled([releaseDispatch(), recovery]);
  }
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
    await waitFor(() => expect(notifications).toHaveBeenCalledExactlyOnceWith({
      title: i18n.t("game:gameProvider.toasts.localSaveFailed"),
      description: "",
    }));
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

  await undoLastAction();
  const finishing = releaseDispatch();
  await exportReached.promise;
  const before = await adapter.getSnapshot();
  if (advance === "new-revision") {
    await useGameStore.getState().dispatch(sideboard);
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
  await finishing;
  await waitFor(async () => {
    const saved = await loadGameStrict(gameId);
    expect(saved && (persistedGameStateView(saved).game_number ?? 1)).toBe(advance === "new-revision" ? 2 : 1);
  });
}, 30_000);


function reachReadyBolt(): TrustedGameStateEnvelope {
  const deck = { main_deck: [...Array<string>(20).fill("Lightning Bolt"), ...Array<string>(20).fill("Mountain")] };
  const config = formatMetadata("Limited")!.default_config;
  let state: GameState | undefined;
  for (let seed = 1; seed <= 60; ++seed) {
    initialize_game({ player: deck, opponent: deck }, seed, config, null, 2, 0);
    state = trusted().state;
    if (state.players[0].hand.some((id) => state?.objects[id].name === "Lightning Bolt")
      && state.players[0].hand.some((id) => state?.objects[id].name === "Mountain")) break;
  }
  if (!state) throw new Error("No reachable Bolt opening");
  apply(0, keep);
  apply(1, keep);
  for (let i = 0; i < 10; i++) {
    state = trusted().state;
    if (state.waiting_for.type !== "Priority") throw new Error("Expected ordinary priority");
    if (state.phase === "PreCombatMain" && state.waiting_for.data.player === 0) break;
    apply(state.waiting_for.data.player, pass);
  }
  const mountain = state.players[0].hand.find((id) => state?.objects[id].name === "Mountain");
  const bolt = state.players[0].hand.find((id) => state?.objects[id].name === "Lightning Bolt");
  if (mountain === undefined || bolt === undefined) throw new Error("Expected a Mountain and Bolt");
  apply(0, { type: "PlayLand", data: { object_id: mountain, card_id: state.objects[mountain].card_id } });
  apply(0, { type: "CastSpell", data: { object_id: bolt, card_id: state.objects[bolt].card_id, targets: [] } });
  if (trusted().state.waiting_for.type === "TargetSelection") {
    apply(0, { type: "ChooseTarget", data: { target: { Player: 1 } } });
  }
  expect(trusted().state.stack).toHaveLength(1);
  apply(0, { type: "BeginResolveAll", data: { max_resolutions: 1, scope: { type: "Shared" } } });
  const legacy = trusted();
  const prompt = legacy.state.waiting_for;
  if (prompt.type !== "ResolveAllConsent") throw new Error("Expected a real Resolve All consent prompt");
  const wire = legacy.state as typeof legacy.state & { resolve_all_consent_run: { auto_pass_baseline?: unknown } };
  expect(wire.resolve_all_consent_run.auto_pass_baseline).toBeDefined();
  delete wire.resolve_all_consent_run.auto_pass_baseline;
  restore_game_state(JSON.stringify(legacy));
  apply(prompt.data.representative, { type: "RespondResolveAllConsent", data: { epoch: prompt.data.epoch, decision: { type: "Grant" } } });
  const ready = trusted();
  expect(ready.state.waiting_for.type).toBe("ResolveAllReady");
  expect(ready.state.stack).toHaveLength(1);
  return ready;
}

it("resumes the identical Ready Bolt with current Standard or Full Control in real inline WASM", async () => {
  const saved = reachReadyBolt();
  const stop = { phase: "PostCombatMain", scope: "AllTurns" } as const;
  const prior = usePreferencesStore.getState();
  const life = saved.state.players[1].life;
  useGameStore.setState({ gameMode: "local" });
  usePreferencesStore.setState({ phaseStops: [stop], priorityPassingMode: "Standard" });
  try {
    for (const full of [false, true]) {
      usePreferencesStore.setState({ priorityPassingMode: full ? "FullControl" : "Standard" });
      const gameId = `bo3-inline-ready-preferences-${full}`;
      await expect(useGameStore.getState().resumeGame(gameId, adapter, saved)).resolves.toBe("installed");
      const current = useGameStore.getState();
      expect(current.gameState?.stack).toHaveLength(full ? 1 : 0);
      expect(current.gameState?.players[1].life).toBe(full ? life : life - 3);
      expect(current.gameState?.phase_stops?.[0]).toContainEqual(stop);
      expect(current.localPosition).toEqual(getLocalGameBinding()?.trusted?.context);
      if (full) {
        expect(current.waitingFor).toEqual({ type: "Priority", data: { player: 0 } });
        expect(current.legalActions.length).toBeGreaterThan(0);
      }
    }
  } finally {
    usePreferencesStore.setState({ phaseStops: prior.phaseStops, priorityPassingMode: prior.priorityPassingMode });
  }
}, 30_000);

it("an automatic state-loss recovery that installed first cannot touch a later same-adapter Ready Bolt", async () => {
  const b = reachReadyBolt();
  startMatch();
  await seed("bo3-recovery-held-receipt", trusted());
  const owner = getLocalGameBinding();
  expect(owner?.trusted?.context.position).toBe(owner?.position?.position);
  const source = await adapter.getSnapshot();
  clear_game_state();
  const started = defer<LocalResumeInstall>();
  const release = defer<void>();
  const realResume = adapter.resumeLocalGame.bind(adapter);
  const resume = vi.spyOn(adapter, "resumeLocalGame").mockImplementationOnce(async (...args) => {
    const result = await realResume(...args);
    started.resolve(result);
    await release.promise;
    return result;
  });
  const action = dispatchAction(pass, 0);
  const recovered = await started.promise;
  expect(recovered).toMatchObject({ kind: "installed", result: { positionUnchanged: true } });
  expect((await adapter.getSnapshot()).localPosition?.installation).not.toBe(source.localPosition?.installation);
  const onlyCombinedResume = vi.spyOn(adapter, "resumeRestoredGameState");

  await expect(restoreGameState(b, { source: "external" })).resolves.toBeNull();
  const installedB = await adapter.getSnapshot();
  expect(installedB.state.waiting_for.type).toBe("ResolveAllReady");
  expect(installedB.state.stack).toHaveLength(1);
  release.resolve();
  await action;
  expect(resume).toHaveBeenCalledOnce();
  expect(onlyCombinedResume).not.toHaveBeenCalled();
  expect((await adapter.getSnapshot()).localPosition).toEqual(installedB.localPosition);
  expect(useGameStore.getState().waitingFor?.type).toBe("ResolveAllReady");
  const life = installedB.state.players[1].life;
  const intentionallyResumed = await adapter.resumeRestoredGameState();
  expect(intentionallyResumed.snapshot.state.players[1].life).toBe(life - 3);
  expect(intentionallyResumed.snapshot.state.stack).toHaveLength(0);
}, 30_000);


async function reachStaringContest(): Promise<number> {
  const deck = { main_deck: Array<string>(60).fill("Forest") };
  const config = { ...formatMetadata("Freeform")!.default_config, allow_debug_actions: true };
  initialize_game({ player: deck, opponent: deck }, 42, config, null, 2, 0);
  apply(0, keep);
  apply(1, keep);
  for (let count = 0; count < 8; count++) {
    const state = trusted().state;
    if (state.waiting_for.type !== "Priority") throw new Error("Expected priority on the way to first main");
    if (state.phase === "PreCombatMain" && state.waiting_for.data.player === 0) break;
    apply(state.waiting_for.data.player, pass);
  }
  apply(0, { type: "Debug", data: { type: "CreateCard", data: {
    card_name: "Memnite", owner: 1, zone: "Battlefield", run_etb: false, nonlegendary: false, creation_kind: "Card", count: 1,
  } } });
  apply(0, { type: "Debug", data: { type: "CreateCard", data: {
    card_name: "Eye to Eye", owner: 0, zone: "Hand", run_etb: false, nonlegendary: false, creation_kind: "Card", count: 1,
  } } });
  apply(0, { type: "Debug", data: { type: "AddMana", data: { player_id: 0, mana: ["Black", "Black", "Black"] } } });
  const state = trusted().state;
  const victim = state.battlefield.find((id) => state.objects[id].name === "Memnite");
  const spell = state.players[0].hand.find((id) => state.objects[id].name === "Eye to Eye");
  if (victim === undefined || spell === undefined) throw new Error("Expected the two printed cards");
  apply(0, { type: "CastSpell", data: { object_id: spell, card_id: state.objects[spell].card_id, targets: [] } });
  const choosing = trusted().state.waiting_for;
  if (choosing.type === "TargetSelection") apply(0, { type: "ChooseTarget", data: { target: { Object: victim } } });
  await seed("bo3-owned-stare", trusted());
  for (let passes = 0; passes < 4 && trusted().state.waiting_for.type === "Priority"; passes++) {
    const current = trusted().state;
    const actor = waitingPlayer(current.waiting_for);
    if (actor === null || !current.stack.length) throw new Error("Eye to Eye did not produce its contest");
    if (actor === 0) {
      await dispatchAction(pass, actor);
      continue;
    }
    // The local seat passes from its own engine offer; the opponent seat acts
    // through the engine-issued proposal, as the local AI does.
    const proposal = await adapter.getAiActionProposal(DEFAULT_AI_DIFFICULTY, actor);
    expect(proposal).toMatchObject({ actor, action: pass });
    await expect(dispatchAiActionProposal(proposal!)).resolves.toEqual({ status: "applied" });
  }
  expect(trusted().state.waiting_for.type).toBe("PhysicalContest");
  expect(useGameStore.getState().waitingFor?.type).toBe("PhysicalContest");
  return victim;
}

it("a real mounted contest tick advances independently while a standing preference holds its own paired receipt", async () => {
  const victim = await reachStaringContest();
  const binding = getLocalGameBinding()!;
  expect(binding.position?.scope).toBeTruthy();
  const original = adapter.mutateLocal.bind(adapter);
  const preferenceReady = defer<LocalMutationResult>();
  const release = defer<void>();
  const ticks: LocalMutationResult[] = [];
  const capture = vi.spyOn(adapter, "captureLocalCheckpoint");
  vi.spyOn(adapter, "mutateLocal").mockImplementation(async (request, admit) => {
    const result = await original(request, admit);
    const command = request.command;
    if (command.kind === "action" && command.action.type === "SetPhaseStops"
      && command.action.data.stops.some(({ phase, scope }) => phase === "End" && scope === "AllTurns")) {
      preferenceReady.resolve(result);
      await release.promise;
    } else if (command.kind === "contest") ticks.push(result);
    return result;
  });
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "performance"] });
  render(createElement(ContestOverlay));
  // The first tick initializes the countdown and publishes its own snapshot.
  // Take that productive tick before holding the preference publisher.
  await act(async () => { await vi.advanceTimersByTimeAsync(50); });
  expect(ticks.some((receipt) => receipt.kind === "completed" && receipt.outcome.status === "contest"
    && receipt.outcome.result.step === "Updated")).toBe(true);
  const publishedBeforePreference = useGameStore.getState().localPosition;
  expect(publishedBeforePreference).toEqual(binding.position);
  ticks.length = 0;
  const pendingPreference = useGameStore.getState().dispatch({
    type: "SetPhaseStops", data: { stops: [{ phase: "End", scope: "AllTurns" }] },
  });
  const preference = await preferenceReady.promise;
  expect(preference).toMatchObject({ kind: "completed", outcome: { status: "applied" } });
  if (preference.kind !== "completed" || !preference.after) throw new Error("Expected the real preference receipt");
  expect(preference.after.position).not.toBe(preference.before.position);
  await act(async () => { await vi.advanceTimersByTimeAsync(150); });
  const clockOnly = ticks.find((receipt) => receipt.kind === "completed"
    && receipt.outcome.status === "contest" && receipt.outcome.result.step === "Unchanged"
    && receipt.after?.position !== receipt.before.position);
  expect(clockOnly).toBeDefined();
  expect(binding.position?.installation).toBe(preference.after.installation);
  expect(binding.position?.scope).toBe(preference.after.scope);
  expect(binding.position?.position).not.toBe(preference.after.position);
  const exactNoop = await submitLocalMutation(binding, {
    kind: "contest", nowMs: performance.now(), aiPlayers: [], awayPlayers: [], clicks: [],
  });
  expect(exactNoop).toMatchObject({ kind: "completed", outcome: { status: "contest", result: { step: "Unchanged" } } });
  if (exactNoop.kind !== "completed") throw new Error("Expected a repeated tick receipt");
  expect(exactNoop.after?.position).toBe(exactNoop.before.position);
  expect(useGameStore.getState().localPosition).toEqual(publishedBeforePreference);
  expect(binding.delivery.some(({ outcome }) => outcome === preference)).toBe(true);
  const published = defer<void>();
  const unsubscribe = useGameStore.subscribe((current) => {
    if (current.localPosition?.position === exactNoop.after?.position) published.resolve();
  });
  try {
    release.resolve();
    await pendingPreference;
    await published.promise;
  } finally {
    unsubscribe();
  }
  expect(useGameStore.getState().localPosition).toEqual(exactNoop.after);
  expect(useGameStore.getState().gameState?.phase_stops?.[0]).toEqual([{ phase: "End", scope: "AllTurns" }]);
  expect(capture).toHaveBeenCalledExactlyOnceWith(exactNoop.after?.position);
  capture.mockClear();

  await act(async () => { await vi.advanceTimersByTimeAsync(3_000); });
  const live = trusted().state.waiting_for;
  if (live.type !== "PhysicalContest") throw new Error("Expected a live staring contest");
  const { contest } = live.data;
  const now = performance.now();
  await act(async () => { await vi.advanceTimersByTimeAsync(contest.config.inactivity_timeout_ms - 200); });
  useContestStore.getState().bufferClick({ contest: contest.id, player: 0, seq: 1, at_ms: performance.now() });
  await act(async () => { await vi.advanceTimersByTimeAsync(400 + contest.config.settle_window_ms); });
  expect(performance.now()).toBeGreaterThan(now);
  expect(trusted().state.objects[victim].zone).not.toBe("Battlefield");
  expect(useGameStore.getState().eventHistory.filter((event) => event.type === "PhysicalContestResolved")).toHaveLength(1);
  expect(useGameStore.getState().waitingFor?.type).not.toBe("PhysicalContest");
  expect(useContestStore.getState().pendingClicks).toEqual([]);
  expect(capture).not.toHaveBeenCalled();
}, 30_000);


it("a posted equal-position contest command hands an unowned forward transition back to stale Undo", async () => {
  const gameId = "bo3-provisional-no-op";
  await seed(gameId, beforeLoss);
  const binding = getLocalGameBinding()!;
  // The engine moved without an app producer, as after a missed browser delivery.
  apply(0, pass);
  expect(trusted().state.waiting_for.type).toBe("BetweenGamesSideboard");
  const reached = defer<LocalMutationResult>();
  const release = defer<void>();
  const mutate = adapter.mutateLocal.bind(adapter);
  vi.spyOn(adapter, "mutateLocal").mockImplementationOnce(async (request, admission) => {
    const receipt = await mutate(request, { ...admission, settled: reached.resolve });
    await release.promise;
    admission.settled(receipt);
    return receipt;
  });
  const read = vi.spyOn(adapter, "getSnapshot");
  const capture = vi.spyOn(adapter, "captureLocalCheckpoint");
  const contender = submitLocalMutation(binding, {
    kind: "contest", nowMs: 0, aiPlayers: [], awayPlayers: [], clicks: [],
  });
  const noOp = await reached.promise;
  expect(noOp).toMatchObject({ kind: "completed", outcome: { status: "contest", result: { step: "NotInContest" } } });
  if (noOp.kind !== "completed") throw new Error("Expected a physical no-op receipt");
  expect(noOp.before.position).toBe(noOp.after?.position);

  await undoLastAction();
  expect(read).not.toHaveBeenCalled();
  expect(capture).not.toHaveBeenCalled();
  expect(useGameStore.getState().pendingUndoId).toBeNull();
  release.resolve();
  await contender;
  await waitFor(async () => {
    const saved = await loadGameStrict(gameId);
    expect(saved && persistedGameStateView(saved).waiting_for.type).toBe("BetweenGamesSideboard");
  });
  expect(read).toHaveBeenCalledOnce();
  expect(capture).toHaveBeenCalledExactlyOnceWith(noOp.after?.position);
}, 30_000);

it.each(["marker-first", "debt-first"] as const)(
  "publishes a real applied receipt after a failed retained probe (%s)", async (ordering) => {
    const gameId = "bo3-applied-publication-" + ordering;
    const saved = await seedGameOneSave(gameId);
    const incumbent = getLocalGameBinding()!;
    const mutate = adapter.mutateLocal.bind(adapter);
    const result = defer<LocalMutationResult>();
    const releaseCaller = defer<void>();
    const returned = defer<void>();
    const probing = defer<void>();
    const failProbe = defer<void>();
    const tailReady = defer<LocalMutationResult>();
    const releaseTail = defer<void>();
    const calls = vi.spyOn(adapter, "mutateLocal").mockImplementationOnce(async (request, admission) => {
      const applied = await mutate(request, admission);
      result.resolve(applied);
      await releaseCaller.promise;
      returned.resolve();
      return applied;
    });
    vi.spyOn(adapter, "resumeLocalGame").mockImplementationOnce(async () => {
      probing.resolve();
      await failProbe.promise;
      throw new Error("held live probe failed");
    });
    const read = vi.spyOn(adapter, "getSnapshot");
    const capture = vi.spyOn(adapter, "captureLocalCheckpoint");
    const stinger = vi.spyOn(audioManager, "playStinger").mockImplementation(() => {});
    const pending = dispatchAction(pass, 0);
    const receipt = forwardReceipt(await result.promise);
    if (receipt.outcome.status !== "applied") throw new Error("Expected finishing action sidecars");
    const queued = dispatchAction({ type: "BeginResolveAll", data: { max_resolutions: 1, scope: { type: "Shared" } } }, 0);
    let tail: Promise<LocalMutationResult> | undefined;
    let recovery: Promise<unknown> | undefined;
    try {
      if (ordering === "debt-first") {
        calls.mockImplementationOnce(async (request, admission) => {
          const terminal = await mutate(request, { ...admission, settled: tailReady.resolve });
          await releaseTail.promise;
          admission.settled(terminal);
          return terminal;
        });
        tail = submitLocalMutation(incumbent, {
          kind: "action", actor: 0, action: { type: "SetPhaseStops", data: { stops: [] } },
        }, false, receipt.before.position);
        expect(await tailReady.promise).toEqual({ kind: "notApplied", disposition: "stale", before: receipt.after });
        releaseCaller.resolve();
        await returned.promise;
        await waitFor(() => expect(incumbent.forward).toBeDefined());
      }
      recovery = attemptStateRehydrate(incumbent);
      await probing.promise;
      expect(isEngineRecovering(useGameStore.getState())).toBe(true);
      if (ordering === "marker-first") {
        expect(incumbent.forward).toBeUndefined();
        releaseCaller.resolve();
        await returned.promise;
        await waitFor(() => expect(incumbent.forward).toBeDefined());
      } else {
        releaseTail.resolve();
        await tail;
      }
      const sent = tail ? 2 : 1;
      expect(calls).toHaveBeenCalledTimes(sent);
      expect(stinger).not.toHaveBeenCalled();
      expect(read).not.toHaveBeenCalled();
      expect(capture).not.toHaveBeenCalled();
      expect(useGameStore.getState().localPosition).toEqual(receipt.before);
      expect(await rawLocalSave(gameId)).toEqual(saved);
      failProbe.resolve();
      await expect(recovery).resolves.toMatchObject({ kind: "failed" });
      await pending;
      await expect(queued).resolves.toBeUndefined();
      expect(calls).toHaveBeenCalledTimes(sent);
      expect(stinger).toHaveBeenCalledExactlyOnceWith("victory");
      expect(isEngineRecovering(useGameStore.getState())).toBe(false);
      expect(useGameStore.getState().localPosition).toEqual(receipt.after);
      expect(useGameStore.getState().eventHistory).toEqual(receipt.outcome.result.events);
      expect(useGameStore.getState().logHistory.filter(({ category }) => category !== "Debug"))
        .toEqual(receipt.outcome.result.log_entries?.map((entry, seq) => ({ ...entry, seq: seq + 1 })));
      expect(capture).toHaveBeenCalledExactlyOnceWith(receipt.after?.position);
      await waitFor(async () => expect((await rawLocalSave(gameId)).ring).toEqual([]));
      const next = useGameStore.getState().waitingFor;
      expect(next?.type).toBe("BetweenGamesSideboard");
      await dispatchAction(sideboard, 0);
      expect(calls).toHaveBeenCalledTimes(sent + 1);
    } finally {
      releaseCaller.resolve();
      failProbe.resolve();
      releaseTail.resolve();
      await Promise.allSettled([pending, queued, tail, recovery]);
    }
  }, 30_000,
);

it("prunes the old ring in the sole final ordinary save after a posted no-effect tail", async () => {
  const gameId = "bo3-ordinary-verified-tail";
  const saved = await seedGameOneSave(gameId);
  const binding = getLocalGameBinding()!;
  const physical = adapter.mutateLocal.bind(adapter);
  const finishReady = defer<LocalMutationResult>();
  const releaseFinish = defer<void>();
  const preferenceReady = defer<LocalMutationResult>();
  const releasePreference = defer<void>();
  const tailReady = defer<LocalMutationResult>();
  const releaseTail = defer<void>();
  const mutate = vi.spyOn(adapter, "mutateLocal")
    .mockImplementationOnce(async (request, admission) => {
      const receipt = await physical(request, admission);
      finishReady.resolve(receipt);
      await releaseFinish.promise;
      return receipt;
    })
    .mockImplementationOnce(async (request, admission) => {
      const receipt = await physical(request, admission);
      preferenceReady.resolve(receipt);
      await releasePreference.promise;
      return receipt;
    })
    .mockImplementationOnce(async (request, admission) => {
      const receipt = await physical(request, { ...admission, settled: tailReady.resolve });
      await releaseTail.promise;
      admission.settled(receipt);
      return receipt;
    });
  const capture = vi.spyOn(adapter, "captureLocalCheckpoint");
  const put = IDBObjectStore.prototype.put;
  const writes: { key: IDBValidKey | undefined; transaction: IDBTransaction; value: unknown }[] = [];
  vi.spyOn(IDBObjectStore.prototype, "put").mockImplementation(function (this: IDBObjectStore, value, key) {
    if (key === GAME_KEY_PREFIX + gameId || key === GAME_CHECKPOINTS_PREFIX + gameId) {
      writes.push({ key, transaction: this.transaction, value });
    }
    return put.call(this, value, key);
  });
  const finish = dispatchAction(pass, 0);
  const first = forwardReceipt(await finishReady.promise);
  const stops = [{ phase: "End" as const, scope: "AllTurns" as const }];
  const preference = useGameStore.getState().dispatch({ type: "SetPhaseStops", data: { stops } });
  const second = await preferenceReady.promise;
  if (second.kind !== "completed" || !second.after || !first.after) throw new Error("Expected real ordered frames");
  expect(first.before.gameNumber).toBe(1);
  expect(second.before).toEqual(first.after);
  expect(second.after.gameNumber).toBe(2);
  const tail = submitLocalMutation(binding, {
    kind: "action", actor: 0, action: { type: "SetPhaseStops", data: { stops: [] } },
  }, false, first.after.position);
  try {
    expect(await tailReady.promise).toEqual({ kind: "notApplied", disposition: "stale", before: second.after });
    releasePreference.resolve();
    await preference;
    expect(binding.forward).toBeDefined();
    expect(capture).not.toHaveBeenCalled();
    expect(writes).toEqual([]);
    expect(await rawLocalSave(gameId)).toEqual(saved);
    releaseTail.resolve();
    await tail;
    await waitFor(() => expect(useGameStore.getState().localPosition).toEqual(second.after));
    expectReceiptSidecars(first);
    await waitFor(() => expect(writes).toHaveLength(2));
    expect(writes.map(({ key, value }) => [key, value])).toEqual([
      [GAME_KEY_PREFIX + gameId, expect.objectContaining({ state: expect.objectContaining({
        game_number: 2, phase_stops: { 0: stops },
      }) })],
      [GAME_CHECKPOINTS_PREFIX + gameId, []],
    ]);
    expect(writes[0].transaction).toBe(writes[1].transaction);
    expect(capture).toHaveBeenCalledExactlyOnceWith(second.after.position);
    releaseFinish.resolve();
    await finish;
    expect(mutate).toHaveBeenCalledTimes(3);
    expect(writes).toHaveLength(2);
  } finally {
    releaseFinish.resolve();
    releasePreference.resolve();
    releaseTail.resolve();
    await Promise.allSettled([finish, preference, tail]);
  }
}, 30_000);

it("keeps the tap checkpoint when a real same-game preference is delivered by recovery", async () => {
  const forest = startAtMainWithForest();
  const initial = trusted();
  const gameId = "bo3-same-game-ordered-undo";
  await seed(gameId, initial);
  useGameStore.setState({ stateHistory: [], nextLogSeq: 100 });
  const incumbent = getLocalGameBinding()!;
  const actor = waitingPlayer(initial.state.waiting_for);
  if (actor === null) throw new Error("Expected a real priority action");
  const release = defer<void>();
  const reached = defer<LocalMutationResult>();
  const mutate = adapter.mutateLocal.bind(adapter);
  vi.spyOn(adapter, "mutateLocal").mockImplementationOnce(async (request, admission) => {
    const receipt = await mutate(request, admission);
    reached.resolve(receipt);
    await release.promise;
    return receipt;
  });
  const tap = await manaAction(forest);
  const pending = dispatchAction(tap, actor);
  try {
    const first = await reached.promise;
    if (first.kind !== "completed" || !first.after || !first.checkpoint) throw new Error("Expected a scoped tap checkpoint");
    const stops = [{ phase: "End" as const, scope: "AllTurns" as const }];
    const later = await submitLocalMutation(incumbent, {
      kind: "action", actor, action: { type: "SetPhaseStops", data: { stops } },
    });
    if (later.kind !== "completed" || !later.after) throw new Error("Expected a real preference receipt");
    expect(later.before).toEqual(first.after);
    expect(later.checkpoint).toBeUndefined();
    expect(later.after.scope).toBe(first.before.scope);
    expect(later.after.gameNumber).toBe(first.before.gameNumber);
    await expect(attemptStateRehydrate(incumbent)).resolves.toMatchObject({ kind: "current" });
    const published = useGameStore.getState();
    expect(published.localPosition).toEqual(later.after);
    expect(published.gameState?.phase_stops?.[actor]).toEqual(stops);
    expect(published.stateHistory).toEqual([{ ...first.checkpoint, logSeq: 100 }]);
    await waitFor(async () => {
      const bytes = (await rawLocalSave(gameId)).game;
      expect(bytes && persistedGameStateView(bytes).phase_stops?.[actor]).toEqual(stops);
    });
    release.resolve();
    await pending;
    const restore = vi.spyOn(adapter, "undoToCheckpoint");
    await undoLastAction();
    expect(restore).toHaveBeenCalledOnce();
    expect(useGameStore.getState().waitingFor).toEqual(initial.state.waiting_for);
    expect(trusted().state.objects[forest].tapped).toBe(false);
    expect(useGameStore.getState().logHistory.some(({ seq }) => seq >= 100)).toBe(false);
  } finally {
    release.resolve();
    await pending;
  }
}, 30_000);

/** The local seat's pass that starts the next turn. Seat 1 is on the play, so seat 0
 *  passes last in seat 1's first end step. */
function reachTurnStartingPass(freeformDeck?: string[]): { before: TrustedGameStateEnvelope; actor: number } {
  startMatch(freeformDeck, 1);
  for (let step = 0; step < 60; step++) {
    const before = trusted();
    const waiting = before.state.waiting_for;
    const actor = waitingPlayer(waiting);
    if (actor === null) break;
    const action: GameAction = waiting.type === "DeclareAttackers"
      ? { type: "DeclareAttackers", data: { attacks: [], bands: [] } }
      : waiting.type === "DeclareBlockers"
        ? { type: "DeclareBlockers", data: { assignments: [] } }
        : pass;
    const result = apply(actor, action);
    if (action === pass && actor === 0 && result.events.some((event) => event.type === "TurnStarted")) {
      return { before, actor };
    }
  }
  throw new Error("Expected real priority to advance to the next turn");
}

it.each(["failed export", "captured", "deadline"] as const)(
  "finishes a healthy turn recovery independently of its save (%s)", async (disposition) => {
    const { before, actor } = reachTurnStartingPass();
    const gameId = "bo3-live-turn-" + disposition;
    await seed(gameId, before);
    const old = await rawLocalSave(gameId);
    const priorTurnCheckpoints = useGameStore.getState().turnCheckpoints;
    const incumbent = getLocalGameBinding()!;
    const release = defer<void>();
    const reached = defer<LocalMutationResult>();
    const actualCapture = adapter.captureLocalCheckpoint.bind(adapter);
    const capture = vi.spyOn(adapter, "captureLocalCheckpoint");
    const reachedCapture = defer<Awaited<ReturnType<typeof actualCapture>>>();
    const releaseCapture = defer<void>();
    if (disposition === "failed export") capture.mockRejectedValueOnce(new Error("turn export failed"));
    if (disposition === "deadline") {
      capture.mockImplementationOnce(async (expected) => {
        const captured = await actualCapture(expected);
        reachedCapture.resolve(captured);
        await releaseCapture.promise;
        return captured;
      });
    }
    const writes = vi.spyOn(IDBObjectStore.prototype, "put");
    const warning = vi.spyOn(useAppNotificationStore.getState(), "showNotification");
    const mutate = adapter.mutateLocal.bind(adapter);
    vi.spyOn(adapter, "mutateLocal").mockImplementationOnce(async (request, admission) => {
      const receipt = await mutate(request, admission);
      reached.resolve(receipt);
      await release.promise;
      return receipt;
    });
    const confirmed = vi.fn();
    const lost = vi.fn();
    const off = onNonFatalPanic(confirmed);
    const offLost = onEngineLost(lost);
    const pending = dispatchAction(pass, actor);
    let recovering: Promise<void> | undefined;
    try {
      const receipt = await reached.promise;
      if (receipt.kind !== "completed" || receipt.outcome.status !== "applied" || !receipt.after) {
        throw new Error("Expected a real advancing turn receipt");
      }
      expect(receipt.outcome.result.events.some((event) => event.type === "TurnStarted")).toBe(true);
      if (disposition === "deadline") {
        vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
        recovering = routePanic("confirmed-turn", "live probe", incumbent);
        const captured = await reachedCapture.promise;
        expect(captured).toMatchObject({ kind: "captured", context: receipt.after });
        expect(capture).toHaveBeenCalledExactlyOnceWith(receipt.after.position);
        expect(useGameStore.getState().localPosition).toEqual(receipt.after);
        expectReceiptSidecars(receipt);
        expect(isEngineRecovering(useGameStore.getState())).toBe(true);
        await vi.advanceTimersByTimeAsync(RECOVERY_DEADLINE_MS);
        await recovering;
        expect(lost).toHaveBeenCalledExactlyOnceWith({ reason: "confirmed-turn", panic: "live probe" });
        expect(confirmed).not.toHaveBeenCalled();
        const cut = useGameStore.getState();
        releaseCapture.resolve();
        await capture.mock.results[0].value;
        release.resolve();
        await pending;
        await vi.advanceTimersByTimeAsync(0);
        expect(useGameStore.getState()).toBe(cut);
        expect(cut.turnCheckpoints).toBe(priorTurnCheckpoints);
        expect(incumbent.trusted?.context.position).not.toBe(receipt.after.position);
        expect(warning).not.toHaveBeenCalled();
        expect(writes).not.toHaveBeenCalled();
        expect(await rawLocalSave(gameId)).toEqual(old);
        return;
      }
      await routePanic("confirmed-turn", "live probe", incumbent);
      expect(isEngineRecovering(useGameStore.getState())).toBe(false);
      expect(confirmed).toHaveBeenCalledExactlyOnceWith({ reason: "confirmed-turn", panic: "live probe" });
      expect(useGameStore.getState().localPosition).toEqual(receipt.after);
      expectReceiptSidecars(receipt);
      expect(capture).toHaveBeenCalledExactlyOnceWith(receipt.after.position);
      if (disposition === "failed export") {
        await waitFor(() => expect(warning).toHaveBeenCalledExactlyOnceWith({
          title: i18n.t("game:gameProvider.toasts.localSaveFailed"), description: "",
        }));
        expect(await rawLocalSave(gameId)).toEqual(old);
      } else {
        const captured = await capture.mock.results[0].value;
        if (captured.kind !== "captured") throw new Error("Expected the exact turn export");
        await waitFor(async () => expect(await rawLocalSave(gameId)).toEqual({
          game: captured.state, ring: [...priorTurnCheckpoints.map(({ state }) => state), captured.state],
        }));
        expect(warning).not.toHaveBeenCalled();
      }
      release.resolve();
      await pending;
      expect(useGameStore.getState().turnCheckpoints)
        .toHaveLength(priorTurnCheckpoints.length + (disposition === "captured" ? 1 : 0));
      expect(capture).toHaveBeenCalledTimes(1);
    } finally {
      off();
      offLost();
      release.resolve();
      releaseCapture.resolve();
      await Promise.allSettled([pending, recovering]);
    }
  }, 12_000,
);

it.each(["finish-first", "preference-first", "failed finishing pair", "unproved finishing transition"] as const)(
  "settles a physically ordered finish and preference through one live recovery (%s)",
  async (deliveryOrder) => {
    const gameId = `bo3-live-receipt-order-${deliveryOrder}`;
    const saved = await seedGameOneSave(gameId);
    const incumbent = getLocalGameBinding()!;
    const physical = adapter.mutateLocal.bind(adapter);
    const invokeResume = adapter.resumeLocalGame.bind(adapter);
    const probeReady = defer<LocalResumeInstall>();
    const releaseProbe = defer<void>();
    const slots = [0, 1].map(() => ({
      physical: defer<LocalMutationResult>(), deliver: defer<void>(),
      settled: defer<void>(), returnToCaller: defer<void>(),
    }));
    let posted = 0;
    const mutate = vi.spyOn(adapter, "mutateLocal").mockImplementation(async (request, admission) => {
      const slot = slots[posted++];
      let actual = await physical(request, { ...admission, settled: () => {} });
      if (slot === slots[0] && deliveryOrder === "failed finishing pair" && actual.kind === "completed") {
        actual = { ...actual, pair: { kind: "failed", message: "real finish with an unavailable pair" } };
      }
      if (slot === slots[0] && deliveryOrder === "unproved finishing transition" && actual.kind === "completed") {
        actual = { ...actual, before: { ...actual.before, position: "unproved-transition" } };
      }
      slot.physical.resolve(actual);
      await slot.deliver.promise;
      admission.settled(actual);
      slot.settled.resolve();
      await slot.returnToCaller.promise;
      return actual;
    });
    const resume = vi.spyOn(adapter, "resumeLocalGame").mockImplementation(async (...args) => {
      const live = await invokeResume(...args);
      probeReady.resolve(live);
      await releaseProbe.promise;
      return live;
    });
    const capture = vi.spyOn(adapter, "captureLocalCheckpoint");
    const writes = vi.spyOn(IDBObjectStore.prototype, "put");
    const nonFatal = vi.fn();
    const off = onNonFatalPanic(nonFatal);
    const lost = vi.fn();
    const offLost = onEngineLost(lost);
    const finish = dispatchAction(pass, 0);
    const first = forwardReceipt(await slots[0].physical.promise);
    const stops = [{ phase: "End", scope: "AllTurns" }] as const;
    const preference = useGameStore.getState().dispatch({ type: "SetPhaseStops", data: { stops: [...stops] } });
    const second = await slots[1].physical.promise;
    if (second.kind !== "completed" || second.outcome.status !== "applied" || !second.after) {
      throw new Error("Expected the independent, physically applied preference receipt");
    }
    const finalPosition = second.after;
    expect(first.before.gameNumber).toBe(1);
    expect(first.after?.gameNumber).toBe(2);
    expect(second.before).toEqual(first.after);
    expect(finalPosition.gameNumber).toBe(2);
    expect(finalPosition.position).not.toBe(second.before.position);

    const recovering = routePanic("ordered-receipts", "live probe", incumbent);
    try {
      const probe = await probeReady.promise;
      expect(probe).toMatchObject({ kind: "current", snapshot: { localPosition: finalPosition } });
      expect(getLocalGameBinding()).toBeUndefined();
      const order = deliveryOrder === "preference-first" ? [1, 0] : [0, 1];
      slots[order[0]].deliver.resolve();
      await slots[order[0]].settled.promise;
      expect(useGameStore.getState().eventHistory).toEqual([]);
      expect(await rawLocalSave(gameId)).toEqual(saved);
      expect(capture).not.toHaveBeenCalled();
      slots[order[1]].deliver.resolve();
      await slots[order[1]].settled.promise;
      releaseProbe.resolve();
      await recovering;
      if (deliveryOrder === "unproved finishing transition") {
        expect(lost).toHaveBeenCalledExactlyOnceWith({ reason: "ordered-receipts", panic: "live probe" });
        expect(nonFatal).not.toHaveBeenCalled();
        expect(getLocalGameBinding()).toBeUndefined();
        slots.forEach((slot) => slot.returnToCaller.resolve());
        await Promise.all([finish, preference]);
        expect(useGameStore.getState().localPosition?.gameNumber).toBe(1);
        expect(useGameStore.getState().eventHistory).toEqual([]);
        expect(capture).not.toHaveBeenCalled();
        expect(writes).not.toHaveBeenCalled();
        expect(await rawLocalSave(gameId)).toEqual(saved);
        return;
      }
      await waitFor(async () => {
        expect(await rawLocalSave(gameId)).toMatchObject({
          game: { state: {
            game_number: 2, match_score: { p0_wins: 1 }, phase_stops: { 0: stops },
            waiting_for: { type: "BetweenGamesSideboard" },
          } },
          ring: [],
        });
      });
      expectReceiptSidecars(first);
      expect(useGameStore.getState().localPosition).toEqual(finalPosition);
      expect(useGameStore.getState().turnCheckpoints).toEqual([]);
      expect(getLocalGameBinding()).toBe(incumbent);
      expect(useGameStore.getState().gameSessionGeneration).toBe(incumbent.generation);
      expect(mutate).toHaveBeenCalledTimes(2);
      expect(resume).toHaveBeenCalledExactlyOnceWith(null, [], expect.any(Function),
        { installation: incumbent.installation }, expect.any(Function));
      expect(capture).toHaveBeenCalledExactlyOnceWith(finalPosition.position);
      const writtenKeys = writes.mock.calls.map(([, key]) => key);
      expect(writtenKeys).toEqual([GAME_KEY_PREFIX + gameId, GAME_CHECKPOINTS_PREFIX + gameId]);
      expect(nonFatal).toHaveBeenCalledExactlyOnceWith({ reason: "ordered-receipts", panic: "live probe" });

      const published = useGameStore.getState();
      const durable = await rawLocalSave(gameId);
      slots.forEach((slot) => slot.returnToCaller.resolve());
      await Promise.all([finish, preference]);
      expect(useGameStore.getState().eventHistory).toBe(published.eventHistory);
      expect(useGameStore.getState().logHistory).toBe(published.logHistory);
      expect(capture).toHaveBeenCalledTimes(1);
      expect(writes).toHaveBeenCalledTimes(writtenKeys.length);
      expect(await rawLocalSave(gameId)).toEqual(durable);
    } finally {
      off();
      offLost();
      slots.forEach((slot) => { slot.deliver.resolve(); slot.returnToCaller.resolve(); });
      releaseProbe.resolve();
      await Promise.allSettled([finish, preference, recovering]);
    }
  },
  30_000,
);

it.each([true, false])("only a matching game ordinal authorizes a durable recovery (%s)", async (matching) => {
  const gameId = `bo3-durable-ordinal-${matching}`;
  const gameOne = await seedGameOneSave(gameId);
  await dispatchAction(pass, 0);
  const incumbent = getLocalGameBinding()!;
  expect(incumbent.position?.gameNumber).toBe(2);
  await waitFor(async () => {
    expect((await rawLocalSave(gameId)).game).toMatchObject({ state: { game_number: 2 } });
  });
  if (!matching) {
    await idb.set(GAME_KEY_PREFIX + gameId, gameOne.game, rawGameStore);
    await idb.set(GAME_CHECKPOINTS_PREFIX + gameId, gameOne.ring, rawGameStore);
  }
  const prior = await rawLocalSave(gameId);
  incumbent.trusted = undefined;
  clear_game_state();
  const resume = vi.spyOn(adapter, "resumeLocalGame");
  const outcome = await attemptStateRehydrate(incumbent);
  expect(resume.mock.calls[0][0]).toBeNull();
  if (matching) {
    expect(outcome.kind).toBe("installed");
    expect(outcome).not.toHaveProperty("retryProof", expect.anything());
    expect(resume).toHaveBeenCalledTimes(2);
    expect(resume.mock.calls[1][0]).toEqual(prior.game);
    expect(getLocalGameBinding()?.installation).not.toBe(incumbent.installation);
    expect(trusted().state).toMatchObject({ game_number: 2, match_score: { p0_wins: 1 } });
  } else {
    expect(outcome.kind).toBe("failed");
    expect(resume).toHaveBeenCalledOnce();
    expect(getLocalGameBinding()).toBe(incumbent);
    expect(await rawLocalSave(gameId)).toEqual(prior);
  }
}, 30_000);

it("accepts a legacy trusted durable save with the engine-default game-one ordinal", async () => {
  startMatch();
  const gameId = "bo3-legacy-durable-ordinal";
  const original = await seedGameOneSave(gameId, trusted());
  const saved = original.game!;
  if (!("state" in saved)) throw new Error("Expected a trusted durable envelope");
  const legacy = { ...saved, state: { ...saved.state } };
  Reflect.deleteProperty(legacy.state, "game_number");
  await idb.set(GAME_KEY_PREFIX + gameId, legacy, rawGameStore);
  const binding = getLocalGameBinding()!;
  binding.trusted = undefined;
  clear_game_state();
  const resume = vi.spyOn(adapter, "resumeLocalGame");
  expect((await attemptStateRehydrate(binding)).kind).toBe("installed");
  expect(resume).toHaveBeenCalledTimes(2);
  expect(resume.mock.calls[1][0]).toEqual(legacy);
  expect(getLocalGameBinding()?.lastVerifiedGameNumber).toBe(1);
  expect(trusted().state.waiting_for).toEqual(persistedGameStateView(saved).waiting_for);
}, 30_000);

it("retries an ordinary proved-unapplied action once at the exact recovered position", async () => {
  startMatch();
  await seed("bo3-current-loss-single-retry", trusted());
  const first = getLocalGameBinding()!;
  const mutate = vi.spyOn(adapter, "mutateLocal");
  const restore = vi.spyOn(adapter, "resumeLocalGame");
  clear_game_state();
  await dispatchAction(pass, 0);

  expect(restore).toHaveBeenCalledOnce();
  expect(mutate).toHaveBeenCalledTimes(2);
  await expect(mutate.mock.results[0].value).resolves.toMatchObject({ kind: "notApplied", disposition: "lost" });
  await expect(mutate.mock.results[1].value).resolves.toMatchObject({ kind: "completed", outcome: { status: "applied" } });
  const installed = await restore.mock.results[0].value;
  expect(installed).toMatchObject({ kind: "installed", result: { positionUnchanged: true } });
  if (installed.kind !== "installed") throw new Error("Expected successful recovery");
  const position = installed.result.snapshot.localPosition;
  expect(mutate.mock.calls[1][0]).toMatchObject({
    installation: position?.installation, expectedPosition: position?.position,
  });
  expect(getLocalGameBinding()?.generation).not.toBe(first.generation);
  expect(trusted().state.waiting_for).toEqual({ type: "Priority", data: { player: 1 } });
}, 30_000);

/**
 * Printed cards: Lightning Bolt ("Lightning Bolt deals 3 damage to any
 * target."), Counterspell ("Counter target spell."). P1's Bolt at P0 is on the
 * stack at P0's window, and P0 holds a castable Counterspell with two Islands.
 * Returns P0's Counterspell.
 */
function reachBoltOverCounterspell(): number {
  const deck = { main_deck: Array<string>(60).fill("Forest") };
  const config = { ...formatMetadata("Freeform")!.default_config, allow_debug_actions: true };
  initialize_game({ player: deck, opponent: deck }, 42, config, null, 2, 0);
  apply(0, keep);
  apply(1, keep);
  for (let count = 0; count < 8; count++) {
    const state = trusted().state;
    if (state.waiting_for.type !== "Priority") throw new Error("Expected priority on the way to first main");
    if (state.phase === "PreCombatMain" && state.waiting_for.data.player === 0) break;
    apply(state.waiting_for.data.player, pass);
  }
  const create = (card_name: string, owner: number, zone: "Hand" | "Battlefield") => apply(0, {
    type: "Debug", data: { type: "CreateCard", data: {
      card_name, owner, zone, run_etb: false, nonlegendary: false, creation_kind: "Card", count: 1,
    } },
  } as GameAction);
  create("Island", 0, "Battlefield");
  create("Island", 0, "Battlefield");
  create("Counterspell", 0, "Hand");
  create("Mountain", 1, "Battlefield");
  create("Lightning Bolt", 1, "Hand");
  apply(0, pass);
  let state = trusted().state;
  const bolt = state.players[1].hand.find((id) => state.objects[id].name === "Lightning Bolt");
  const counterspell = state.players[0].hand.find((id) => state.objects[id].name === "Counterspell");
  if (bolt === undefined || counterspell === undefined) throw new Error("Expected the two printed cards");
  apply(1, { type: "CastSpell", data: { object_id: bolt, card_id: state.objects[bolt].card_id, targets: [] } });
  if (trusted().state.waiting_for.type === "TargetSelection") {
    apply(1, { type: "ChooseTarget", data: { target: { Player: 0 } } });
  }
  apply(1, pass);
  state = trusted().state;
  expect(state.waiting_for).toEqual({ type: "Priority", data: { player: 0 } });
  expect(state.stack).toHaveLength(1);
  expect(state.players[0].life).toBe(20);
  return counterspell;
}

function counterspellCastable(counterspell: number): boolean {
  return (get_legal_actions_for_viewer_js(0).actions as GameAction[])
    .some((action) => action.type === "CastSpell" && action.data.object_id === counterspell);
}

function priorityPassingModeInEngine(seat: number): unknown {
  return (trusted().state as unknown as { priority_passing_modes?: Record<number, unknown> })
    .priority_passing_modes?.[seat];
}

it("a Standard write queued ahead of a captured Fewer stops press cannot downgrade it in real WASM", async () => {
  const counterspell = reachBoltOverCounterspell();
  await seed("bo3-pass-turn-standard-write", trusted());
  const prior = usePreferencesStore.getState().priorityPassingMode;
  usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows" });
  try {
    const fewerStops = await dispatchActionWithOutcome(
      { type: "SetPriorityPassingMode", data: { mode: "SkipLowUseWindows" } }, 0);
    expect(reachedEngine(fewerStops)).toBe(true);
    expect(priorityPassingModeInEngine(0)).toBe("SkipLowUseWindows");
    const offered = useGameStore.getState().gameState?.derived?.pass_turn_submission;
    expect(offered).toBeTruthy();

    // A newer Standard write is in flight when the press captures its offer.
    // The dispatch queue must admit that write before the captured interaction.
    const submit = adapter.mutateLocal.bind(adapter);
    const reached = defer<void>();
    const release = defer<void>();
    const mutate = vi.spyOn(adapter, "mutateLocal").mockImplementationOnce(async (request, admit) => {
      reached.resolve();
      await release.promise;
      return submit(request, admit);
    });
    const standardWrite = dispatchActionWithOutcome(
      { type: "SetPriorityPassingMode", data: { mode: "Standard" } }, 0);
    await reached.promise;
    const pressed = dispatchPassTurn();
    expect(mutate).toHaveBeenCalledOnce();
    expect(mutate.mock.calls[0][0].command).toEqual({
      kind: "action", actor: 0, action: { type: "SetPriorityPassingMode", data: { mode: "Standard" } },
    });
    release.resolve();
    const standard = await standardWrite;
    expect(reachedEngine(standard)).toBe(true);
    // Standard is the default, which the engine stores as no entry.
    expect(priorityPassingModeInEngine(0) ?? "Standard").toBe("Standard");
    await pressed;

    const presses = mutate.mock.calls.filter(([request]) => request.command.kind === "interaction");
    expect(presses.map(([request]) => request.command)).toEqual([{ kind: "interaction", actor: 0, submission: offered }]);
    const state = trusted().state;
    expect(state.auto_pass?.[0]).toEqual({ type: "UntilTurnBoundary", until: "EndOfCurrentTurn" });
    expect(state.waiting_for).toEqual({ type: "Priority", data: { player: 0 } });
    expect(state.stack).toHaveLength(1);
    expect(state.players[0].life).toBe(20);
    expect(counterspellCastable(counterspell)).toBe(true);
  } finally {
    usePreferencesStore.setState({ priorityPassingMode: prior });
  }
}, 30_000);

it("the unarmed Standard press on the same board keeps its raw request and passes Bolt in real WASM", async () => {
  reachBoltOverCounterspell();
  await seed("bo3-pass-turn-unarmed", trusted());
  const prior = usePreferencesStore.getState().priorityPassingMode;
  usePreferencesStore.setState({ priorityPassingMode: "Standard" });
  try {
    const mutate = vi.spyOn(adapter, "mutateLocal");
    await dispatchPassTurn();

    expect(mutate.mock.calls.map(([request]) => request.command)).toEqual([expect.objectContaining({
      kind: "action",
      actor: 0,
      action: { type: "SetAutoPass", data: { mode: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } } },
    })]);
    const state = trusted().state;
    expect(state.stack).toHaveLength(0);
    expect(state.players[0].life).toBe(17);
  } finally {
    usePreferencesStore.setState({ priorityPassingMode: prior });
  }
}, 30_000);

it("a lost bound Pass turn press is recovered without a replay in real WASM", async () => {
  reachBoltOverCounterspell();
  await seed("bo3-pass-turn-lost", trusted());
  const prior = usePreferencesStore.getState().priorityPassingMode;
  usePreferencesStore.setState({ priorityPassingMode: "SkipLowUseWindows" });
  try {
    const offered = useGameStore.getState().gameState?.derived?.pass_turn_submission;
    expect(offered).toBeTruthy();
    const mutate = vi.spyOn(adapter, "mutateLocal");
    const restore = vi.spyOn(adapter, "resumeLocalGame");
    clear_game_state();
    await dispatchPassTurn();
    await waitFor(() => expect(restore).toHaveBeenCalledOnce());
    await expect(restore.mock.results[0].value).resolves.toMatchObject({ kind: "installed" });
    await waitFor(() => expect(isDispatchIdle()).toBe(true));

    expect(mutate).toHaveBeenCalledOnce();
    expect(mutate.mock.calls[0][0].command).toEqual({ kind: "interaction", actor: 0, submission: offered });
    await expect(mutate.mock.results[0].value).resolves.toMatchObject({ kind: "notApplied", disposition: "lost" });
    // The recovered decision is untouched: no request, the Bolt still waits.
    const state = trusted().state;
    expect(state.auto_pass?.[0]).toBeUndefined();
    expect(state.waiting_for).toEqual({ type: "Priority", data: { player: 0 } });
    expect(state.stack).toHaveLength(1);
    expect(state.players[0].life).toBe(20);
  } finally {
    usePreferencesStore.setState({ priorityPassingMode: prior });
  }
}, 30_000);

it("an old state-loss recovery waiting on preparation cannot post after a successor explicit import", async () => {
  startMatch();
  apply(0, pass);
  const b = trusted();
  startMatch();
  await seed("bo3-retired-recovery-preparation", trusted());
  clear_game_state();
  const db = adapter as unknown as { requireCardDb(): Promise<void> };
  const original = db.requireCardDb.bind(db);
  const started = defer<void>();
  const release = defer<void>();
  vi.spyOn(db, "requireCardDb").mockImplementationOnce(async () => {
    await original();
    started.resolve();
    await release.promise;
  });
  const restore = vi.spyOn(adapter, "resumeLocalGame");
  const originalDispatch = dispatchAction(pass, 0);
  await started.promise;
  await expect(restoreGameState(b, { source: "external" })).resolves.toBeNull();
  const before = await adapter.getSnapshot();
  release.resolve();
  await originalDispatch;
  await expect(restore.mock.results[0].value).resolves.toEqual({ kind: "superseded" });
  expect((await adapter.getSnapshot()).localPosition).toEqual(before.localPosition);
  expect(trusted().state.waiting_for).toEqual({ type: "Priority", data: { player: 1 } });
}, 30_000);

it.each(["before admission", "after physical install"] as const)(
  "keeps or quarantines a typed recovery incumbent after a genuine rejected import %s",
  async (boundary) => {
    startMatch();
    const gameId = `bo3-typed-rejected-import-${boundary}`;
    const incumbentSave = trusted();
    await seed(gameId, incumbentSave);
    const incumbent = getLocalGameBinding()!;
    const raw = await rawLocalSave(gameId);
    clear_game_state();
    const resume = adapter.resumeLocalGame.bind(adapter);
    const held = defer<LocalResumeInstall | undefined>();
    const release = defer<void>();
    const invoke = vi.spyOn(adapter, "resumeLocalGame").mockImplementationOnce(async (...args) => {
      if (boundary === "before admission") {
        held.resolve(undefined);
        await release.promise;
        return resume(...args);
      }
      const result = await resume(...args);
      held.resolve(result);
      await release.promise;
      return result;
    });
    const lost = vi.fn();
    const off = onEngineLost(lost);
    const recovering = attemptStateRehydrate(incumbent);
    try {
      const result = await held.promise;
      expect(getLocalGameBinding()).toBeUndefined();
      if (boundary === "after physical install") {
        expect(result).toMatchObject({ kind: "installed" });
        expect((await adapter.getSnapshot()).localPosition?.installation).not.toBe(incumbent.installation);
      }
      await expect(restoreGameState(invalidImport(incumbentSave), { source: "external" })).resolves.toMatch(decoderMessage);
      expect(await rawLocalSave(gameId)).toEqual(raw);
      release.resolve();
      await expect(recovering).resolves.toEqual({ kind: "superseded" });
      if (boundary === "before admission") {
        expect(getLocalGameBinding()).toBe(incumbent);
        expect(lost).not.toHaveBeenCalled();
        expect((await attemptStateRehydrate(incumbent)).kind).toBe("installed");
        expect(invoke).toHaveBeenCalledTimes(2);
      } else {
        expect(getLocalGameBinding()).toBeUndefined();
        expect(useGameStore.getState().localPosition?.installation).toBe(incumbent.installation);
        expect(await rawLocalSave(gameId)).toEqual(raw);
        expect(lost).toHaveBeenCalledExactlyOnceWith({ reason: "restore-getSnapshot" });
        await expect(restoreGameState(incumbentSave, { source: "external" })).resolves.toBeNull();
        expect(getLocalGameBinding()?.installation).not.toBe(incumbent.installation);
      }
    } finally {
      off();
      release.resolve();
      await recovering;
    }
  },
  30_000,
);

it("lets an already-sent typed loss join a held flight and retry only its exact selected action", async () => {
  startMatch();
  await seed("bo3-delayed-loss-join", trusted());
  const binding = getLocalGameBinding()!;
  const original = adapter.mutateLocal.bind(adapter);
  const heldLoss = defer<LocalMutationResult>();
  const releaseLoss = defer<void>();
  const entered = defer<void>();
  const releaseInstall = defer<void>();
  const mutate = vi.spyOn(adapter, "mutateLocal").mockImplementationOnce(async (request, admission) => {
    const result = await original(request, admission);
    heldLoss.resolve(result);
    await releaseLoss.promise;
    return result;
  });
  const resume = adapter.resumeLocalGame.bind(adapter);
  const restoring = vi.spyOn(adapter, "resumeLocalGame").mockImplementationOnce(async (...args) => {
    entered.resolve();
    await releaseInstall.promise;
    return resume(...args);
  });
  clear_game_state();
  const first = dispatchAction(pass, 0);
  try {
    expect(await heldLoss.promise).toMatchObject({ kind: "notApplied", disposition: "lost" });
    const installing = attemptStateRehydrate(binding);
    await entered.promise;
    expect(getLocalGameBinding()).toBeUndefined();
    releaseLoss.resolve();
    await Promise.resolve();
    expect(mutate).toHaveBeenCalledOnce();
    releaseInstall.resolve();
    expect((await installing).kind).toBe("installed");
    await first;
    expect(restoring).toHaveBeenCalledOnce();
    expect(mutate).toHaveBeenCalledTimes(2);
    expect(mutate.mock.calls[1][0].expectedPosition).toBeDefined();
    expect(trusted().state.waiting_for).toEqual({ type: "Priority", data: { player: 1 } });
  } finally {
    releaseLoss.resolve();
    releaseInstall.resolve();
    await first;
  }
}, 30_000);

it("settles the caller of a recovered typed loss as recovery while the real replay advances the board", async () => {
  startMatch();
  await seed("bo3-outcome-loss-replay", trusted());
  const binding = getLocalGameBinding()!;
  const original = adapter.mutateLocal.bind(adapter);
  const heldLoss = defer<LocalMutationResult>();
  const releaseLoss = defer<void>();
  const entered = defer<void>();
  const releaseInstall = defer<void>();
  const mutate = vi.spyOn(adapter, "mutateLocal").mockImplementationOnce(async (request, admission) => {
    const result = await original(request, admission);
    heldLoss.resolve(result);
    await releaseLoss.promise;
    return result;
  });
  const resume = adapter.resumeLocalGame.bind(adapter);
  vi.spyOn(adapter, "resumeLocalGame").mockImplementationOnce(async (...args) => {
    entered.resolve();
    await releaseInstall.promise;
    return resume(...args);
  });
  clear_game_state();
  const settled = vi.fn();
  const first = dispatchActionWithOutcome(pass, 0).then((outcome) => {
    settled(outcome);
    return outcome;
  });
  try {
    expect(await heldLoss.promise).toMatchObject({ kind: "notApplied", disposition: "lost" });
    const installing = attemptStateRehydrate(binding);
    await entered.promise;
    releaseLoss.resolve();
    releaseInstall.resolve();
    expect((await installing).kind).toBe("installed");
    // The original caller learns its action was replaced by the recovery, even
    // though the same action is then replayed against the restored engine.
    await expect(first).resolves.toEqual({ status: "superseded", cause: "recovery" });
    await vi.waitFor(() => expect(isDispatchIdle()).toBe(true));
    expect(mutate).toHaveBeenCalledTimes(2);
    expect(mutate.mock.calls[1][0].expectedPosition).toBeDefined();
    expect(trusted().state.waiting_for).toEqual({ type: "Priority", data: { player: 1 } });
    expect(settled).toHaveBeenCalledOnce();
  } finally {
    releaseLoss.resolve();
    releaseInstall.resolve();
    await first;
  }
}, 30_000);

it.each(["standing-preference", "contest"] as const)(
  "admits an already-sent %s panic into a dispatch-led loss flight",
  async (origin) => {
    if (origin === "standing-preference") {
      startMatch();
      await seed("bo3-held-typed-preference-panic", trusted());
    } else {
      await reachStaringContest();
      vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "performance"] });
    }
    const current = getLocalGameBinding()!;
    const reached = defer<LocalMutationResult>();
    const releaseReport = defer<void>();
    const restoreEntered = defer<void>();
    const releaseRestore = defer<void>();
    const submit = adapter.mutateLocal.bind(adapter);
    const resume = adapter.resumeLocalGame.bind(adapter);
    const panic = new AdapterError(AdapterErrorCode.ENGINE_PANIC, "already-sent local panic", false, "original captured detail");
    const mutation = vi.spyOn(adapter, "mutateLocal").mockImplementationOnce(async (request, admission) => {
      const receipt = await submit(request, { ...admission, settled: () => {} });
      reached.resolve(receipt);
      await releaseReport.promise;
      admission.failed(true);
      throw panic;
    });
    const resumes = vi.spyOn(adapter, "resumeLocalGame").mockImplementationOnce(async (...args) => {
      restoreEntered.resolve();
      await releaseRestore.promise;
      return resume(...args);
    });
    const nonfatal = vi.fn();
    const off = onNonFatalPanic(nonfatal);
    const lost = vi.fn();
    const stop = onEngineLost(lost);
    let reporter: Promise<unknown> = Promise.resolve();
    let dispatching: Promise<unknown> = Promise.resolve();
    try {
      if (origin === "contest") {
        render(createElement(ContestOverlay));
        await act(async () => { await vi.advanceTimersByTimeAsync(150); });
      } else {
        reporter = useGameStore.getState().dispatch({
          type: "SetPhaseStops", data: { stops: [{ phase: "End", scope: "AllTurns" }] },
        });
      }
      expect((await reached.promise).kind).toBe("completed");
      expect(current.submitted.size).toBe(1);
      clear_game_state();
      dispatching = dispatchAction(pass, 0);
      await restoreEntered.promise;
      expect(getLocalGameBinding()).toBeUndefined();
      releaseReport.resolve();
      if (origin === "contest") await act(async () => { await Promise.resolve(); });
      else await reporter;
      expect(nonfatal).not.toHaveBeenCalled();
      expect(lost).not.toHaveBeenCalled();
      releaseRestore.resolve();
      await dispatching;
      expect(nonfatal).toHaveBeenCalledExactlyOnceWith({ reason: `${origin}-panic`, panic: "original captured detail" });
      expect(lost).not.toHaveBeenCalled();
      expect(mutation.mock.calls[0][0].command.kind).toBe(origin === "contest" ? "contest" : "action");
      expect(mutation).toHaveBeenCalledTimes(2);
      // One flight uses one physical read and one trusted reinstall.
      expect(resumes).toHaveBeenCalledTimes(2);
      expect(getLocalGameBinding()?.installation).not.toBe(current.installation);
    } finally {
      off();
      stop();
      releaseReport.resolve();
      releaseRestore.resolve();
      await Promise.allSettled([reporter, dispatching]);
      vi.useRealTimers();
    }
  },
  30_000,
);

it("does not borrow a later exact capture for a queued action selected at an older revision", async () => {
  startMatch();
  await seed("bo3-queued-selection-revision", trusted());
  const binding = getLocalGameBinding()!;
  const selected = binding.position!;
  const priorStops = usePreferencesStore.getState().phaseStops;
  const initialPrompt = useGameStore.getState().waitingFor;
  const offered = useGameStore.getState().gameState?.derived?.pass_submission;
  expect(offered).toBeTruthy();
  const reached = defer<void>();
  const release = defer<void>();
  const real = adapter.mutateLocal.bind(adapter);
  // The engine-issued pass is this test's only interaction answer; the
  // state is lost under the first one the dispatcher posts.
  const passPosts: LocalMutationRequest[] = [];
  vi.spyOn(adapter, "mutateLocal")
    .mockImplementationOnce(async (request, admission) => {
      const result = await real(request, admission);
      reached.resolve();
      await release.promise;
      return result;
    })
    .mockImplementation((request, admission) => {
      if (request.command.kind === "interaction" && passPosts.push(request) === 1) clear_game_state();
      return real(request, admission);
    });
  const resume = vi.spyOn(adapter, "resumeLocalGame");
  const blocker = dispatchAction({ type: "SetPhaseStops", data: { stops: [] } }, 0);
  let queued: Promise<void> = Promise.resolve();
  try {
    await reached.promise;
    expect(useGameStore.getState().localPosition).toEqual(selected);
    queued = dispatchAction(pass, 0);
    const stops = [{ phase: "End", scope: "AllTurns" }] as const;
    usePreferencesStore.setState({ phaseStops: [...stops] });
    await useGameStore.getState().dispatch({
      type: "SetPhaseStops", data: { stops: [...stops] },
    });
    const advanced = binding.position!;
    expect(advanced.position).not.toBe(selected.position);
    expect(useGameStore.getState().waitingFor).toEqual(initialPrompt);
    await waitFor(() => expect(binding.trusted?.context.position).toBe(advanced.position));
    release.resolve();
    await Promise.all([blocker, queued]);
    expect(passPosts).toHaveLength(1);
    expect(passPosts[0]).toMatchObject({
      command: { kind: "interaction", actor: 0, submission: offered },
      expectedPosition: advanced.position,
    });
    expect(resume).toHaveBeenCalledOnce();
    const restored = await resume.mock.results[0].value;
    expect(restored).toMatchObject({ kind: "installed", result: { positionUnchanged: true } });
    expect(trusted().state.waiting_for).toEqual(initialPrompt);
    const reoffered = useGameStore.getState().gameState?.derived?.pass_submission;
    expect(reoffered).toBeTruthy();
    await dispatchAction(pass, 0);
    expect(passPosts).toHaveLength(2);
    expect(passPosts[1].command).toEqual({ kind: "interaction", actor: 0, submission: reoffered });
    expect(trusted().state.waiting_for).toEqual({ type: "Priority", data: { player: 1 } });
  } finally {
    usePreferencesStore.setState({ phaseStops: priorStops });
    release.resolve();
    await Promise.allSettled([blocker, queued]);
  }
}, 30_000);

it("keeps the live binding and stored state when Rust rejects an otherwise valid import envelope", async () => {
  startMatch();
  const gameId = "bo3-invalid-import";
  await seed(gameId, trusted());
  const live = trusted();
  const invalid = invalidImport(live);
  const binding = getLocalGameBinding()!;
  const store = useGameStore.getState();
  const raw = await rawLocalSave(gameId);
  expect(raw.game).toBeDefined();

  await expect(restoreGameState(invalid, { source: "external" })).resolves.toMatch(decoderMessage);
  expect(trusted()).toEqual(live);
  expect(getLocalGameBinding()).toBe(binding);
  expect(useGameStore.getState()).toMatchObject({
    adapter, gameId, gameSessionGeneration: store.gameSessionGeneration, rewindCount: store.rewindCount,
    gameState: store.gameState, stateHistory: store.stateHistory, turnCheckpoints: store.turnCheckpoints,
    eventHistory: store.eventHistory, logHistory: store.logHistory,
  });
  expect(await rawLocalSave(gameId)).toEqual(raw);
  const mutation = vi.spyOn(adapter, "mutateLocal");
  await dispatchAction(pass, 0);
  expect(mutation).toHaveBeenCalledOnce();
  expect(trusted().state.waiting_for).toEqual({ type: "Priority", data: { player: 1 } });
  expect(binding.position?.installation).toBe(binding.installation);
  expect(binding.position?.position).not.toBe(store.localPosition?.position);
}, 30_000);

it("returns repeated real decoder refusals and then publishes a valid owned pair without a board", async () => {
  startMatch();
  const replacement = trusted();
  apply(0, pass);
  const live = export_game_state_json();
  useGameStore.setState({ adapter, gameMode: "local", gameState: null });
  const original = useGameStore.getState();
  const invalid = invalidImport(replacement);
  const restore = vi.spyOn(adapter, "restoreState");
  const snapshots = vi.spyOn(adapter, "getSnapshot");
  const lost = vi.fn();
  const stop = onEngineLost(lost);
  try {
    for (const [attempt, source] of (["external", undefined, "external", "external"] as const).entries()) {
      await expect(restoreGameState(invalid, { source })).resolves.toMatch(decoderMessage);
      await expect(restore.mock.results[attempt].value).rejects.toMatch(decoderMessage);
      expect(export_game_state_json()).toBe(live);
      expect(useGameStore.getState()).toBe(original);
      expect(getLocalGameBinding()).toBeUndefined();
      expect(snapshots).not.toHaveBeenCalled();
      expect(lost).not.toHaveBeenCalled();
    }

    await expect(restoreGameState(replacement, { source: "external" })).resolves.toBeNull();
    expect(restore).toHaveBeenCalledTimes(5);
    expect(snapshots).toHaveBeenCalledOnce();
    const pair = await snapshots.mock.results[0].value;
    const binding = getLocalGameBinding();
    expect(binding?.position).toEqual(pair.localPosition);
    expect(binding?.installation).toEqual(expect.any(String));
    expect(useGameStore.getState().gameState).toBe(pair.state);
    expect(useGameStore.getState().legalActions).toEqual(pair.legalResult.actions);
    expect(trusted().state.waiting_for).toEqual({ type: "Priority", data: { player: 0 } });
    const mutation = vi.spyOn(adapter, "mutateLocal");
    await dispatchAction(pass, 0);
    expect(mutation).toHaveBeenCalledOnce();
    await expect(mutation.mock.results[0].value).resolves.toMatchObject({
      kind: "completed", after: { installation: binding?.installation }, outcome: { status: "applied" },
    });
    expect(trusted().state.waiting_for).toEqual({ type: "Priority", data: { player: 1 } });
    expect(lost).not.toHaveBeenCalled();
  } finally {
    stop();
  }
}, 30_000);

it.each(["older-first", "newer-first"] as const)(
  "keeps the original exact owner when both provisional imports reject (%s)",
  async (delivery) => {
    startMatch();
    const gameId = `bo3-import-two-rejections-${delivery}`;
    const raw = await seedGameOneSave(gameId, trusted());
    const binding = getLocalGameBinding()!;
    const before = useGameStore.getState();
    const invalid = invalidImport(trusted());
    const restore = adapter.restoreState.bind(adapter);
    const older = holdDecoderRejection(restore);
    const newer = holdDecoderRejection(restore);
    const read = vi.spyOn(adapter, "getSnapshot");
    const mutate = vi.spyOn(adapter, "mutateLocal");
    const capture = vi.spyOn(adapter, "captureLocalCheckpoint");
    const writes = vi.spyOn(IDBObjectStore.prototype, "put");
    const a = restoreGameState(invalid, { source: "external" });
    let b: Promise<string | null> | undefined;
    try {
      expect(await older.reached.promise).toMatch(decoderMessage);
      b = restoreGameState(invalid, { source: "external" });
      expect(await newer.reached.promise).toMatch(decoderMessage);
      expect(getLocalGameBinding()).toBeUndefined();
      const sampledOriginal = await read.mock.results[0].value;
      expect(sampledOriginal.localPosition).toEqual(before.localPosition);

      if (delivery === "older-first") {
        older.release.resolve();
        await expect(a).resolves.toBeNull();
        expect(getLocalGameBinding()).toBeUndefined();
        expect(read).toHaveBeenCalledOnce();
        await dispatchAction(pass, 0);
        expect(mutate).not.toHaveBeenCalled();
        expect(capture).not.toHaveBeenCalled();
        expect(writes).not.toHaveBeenCalled();
      }
      newer.release.resolve();
      await expect(b).resolves.toMatch(decoderMessage);
      expect(getLocalGameBinding()).toBe(binding);
      older.release.resolve();
      await expect(a).resolves.toBeNull();
      expect(getLocalGameBinding()).toBe(binding);
      expect(read).toHaveBeenCalledTimes(2);
      await expect(read.mock.results[1].value).resolves.toMatchObject({ localPosition: before.localPosition });
      expect(useGameStore.getState()).toMatchObject({
        adapter, gameId, gameSessionGeneration: before.gameSessionGeneration, rewindCount: before.rewindCount,
        gameState: before.gameState, localPosition: before.localPosition, lastCommittedSeq: before.lastCommittedSeq,
        stateHistory: before.stateHistory, turnCheckpoints: before.turnCheckpoints,
        eventHistory: before.eventHistory, logHistory: before.logHistory,
      });
      expect(await rawLocalSave(gameId)).toEqual(raw);
      expect(writes).not.toHaveBeenCalled();
      await dispatchAction(pass, 0);
      expect(mutate).toHaveBeenCalledOnce();
      expect(trusted().state.waiting_for).toEqual({ type: "Priority", data: { player: 1 } });
      expect(binding.position?.installation).toBe(binding.installation);
      expect(binding.position?.position).not.toBe(before.localPosition?.position);
    } finally {
      older.release.resolve();
      newer.release.resolve();
      await Promise.allSettled([a, b]);
    }
  },
  30_000,
);

it("keeps the latest mounted Debug Panel text and error when two real restores finish newer-first", async () => {
  startMatch();
  await seed("bo3-debug-text-import-order", trusted());
  const realRestore = adapter.restoreState.bind(adapter);
  const older = holdDecoderRejection(realRestore);
  const newer = holdDecoderRejection(realRestore);
  const restore = vi.spyOn(adapter, "restoreState");
  const panel = mountDebugImport();
  const olderText = JSON.stringify(invalidImport(trusted(), "OlderDebugText"));
  const newerText = JSON.stringify(invalidImport(trusted(), "NewerDebugText"));
  const live = export_game_state_json();
  try {
    panel.submit(olderText);
    const oldError = await older.reached.promise;
    expect(oldError).toMatch(/^Failed to deserialize GameState: .*unknown variant `OlderDebugText`/);
    panel.submit(newerText);
    const newError = await newer.reached.promise;
    expect(newError).toMatch(/^Failed to deserialize GameState: .*unknown variant `NewerDebugText`/);
    if (typeof newError !== "string") throw new Error("Expected the real Rust decoder message");
    expect(restore).toHaveBeenCalledTimes(2);
    await act(async () => {
      newer.release.resolve();
      await expect(restore.mock.results[1].value).rejects.toBe(newError);
    });
    expect(await screen.findByText(newError)).toBeInTheDocument();
    await act(async () => {
      older.release.resolve();
      await expect(restore.mock.results[0].value).rejects.toBe(oldError);
    });
    expect(screen.getByText(newError)).toBeInTheDocument();
    expect(screen.queryByText("State restored from import")).not.toBeInTheDocument();
    expect(panel.field).toHaveValue(newerText);
    expect(export_game_state_json()).toBe(live);
  } finally {
    older.release.resolve();
    newer.release.resolve();
    panel.close();
  }
}, 30_000);

it("ignores a mounted Debug Panel file that finishes reading after a newer text import", async () => {
  startMatch();
  const replacement = trusted();
  apply(0, pass);
  await seed("bo3-debug-file-import-order", trusted());
  const starting = await adapter.getSnapshot();
  const live = export_game_state_json();
  const restore = vi.spyOn(adapter, "restoreState");
  const panel = mountDebugImport();
  const payload = JSON.stringify(replacement);
  const file = new File([payload], "older-valid.json", { type: "application/json" });
  const realText = file.text.bind(file);
  const reading = defer<string>();
  const release = defer<void>();
  const fileText = vi.spyOn(file, "text").mockImplementationOnce(async () => {
    const text = await realText();
    reading.resolve(text);
    await release.promise;
    return text;
  });
  try {
    const input = panel.container.querySelector<HTMLInputElement>('input[type="file"]');
    if (!input) throw new Error("Expected the mounted Debug Panel import file control");
    fireEvent.click(screen.getByRole("button", { name: "Import from File" }));
    fireEvent.change(input, { target: { files: [file] } });
    expect(await reading.promise).toBe(payload);
    expect(restore).not.toHaveBeenCalled();

    const newerText = JSON.stringify(invalidImport(trusted(), "NewerThanFile"));
    panel.submit(newerText);
    const error = await screen.findByText(/^Failed to deserialize GameState: .*unknown variant `NewerThanFile`/);
    expect(restore).toHaveBeenCalledOnce();
    await expect(restore.mock.results[0].value).rejects.toBe(error.textContent);
    await act(async () => {
      release.resolve();
      await expect(fileText.mock.results[0].value).resolves.toBe(payload);
    });
    expect(restore).toHaveBeenCalledOnce();
    expect((await adapter.getSnapshot()).localPosition).toEqual(starting.localPosition);
    expect(export_game_state_json()).toBe(live);
    expect(error).toBeInTheDocument();
    expect(panel.field).toHaveValue(newerText);

    panel.submit(payload);
    expect(await screen.findByText("State restored from import")).toBeInTheDocument();
    expect(restore).toHaveBeenCalledTimes(2);
    await expect(restore.mock.results[1].value).resolves.toBeUndefined();
    expect(panel.field).toHaveValue("");
    const installed = await adapter.getSnapshot();
    expect(installed.localPosition?.installation).not.toBe(starting.localPosition?.installation);
    expect(getLocalGameBinding()?.position).toEqual(installed.localPosition);
    expect(trusted().state.waiting_for).toEqual({ type: "Priority", data: { player: 0 } });
  } finally {
    release.resolve();
    panel.close();
  }
}, 30_000);

it("keeps the Debug ring replacement when mounted preferences advance the held import", async () => {
  const gameId = "bo3-debug-save-preference-handoff";
  startMatch();
  const replacement = trusted();
  apply(0, pass);
  const prior = await seedGameOneSave(gameId, trusted());
  const held = holdDebugCapture();
  const releaseSuccessors = defer<void>();
  const captures = new Map<string, LocalCaptureResult>();
  const priorPreferences = usePreferencesStore.getState();
  const panel = mountDebugImport();
  const success = "State restored from import";
  const put = IDBObjectStore.prototype.put;
  const writes: { key: IDBValidKey | undefined; transaction: IDBTransaction }[] = [];
  vi.spyOn(IDBObjectStore.prototype, "put").mockImplementation(function (this: IDBObjectStore, value, key) {
    if (key === GAME_KEY_PREFIX + gameId || key === GAME_CHECKPOINTS_PREFIX + gameId) {
      writes.push({ key, transaction: this.transaction });
    }
    return put.call(this, value, key);
  });
  held.calls.mockImplementation(async (position) => {
    const captured = await held.capture(position);
    if (position) captures.set(position, captured);
    await releaseSuccessors.promise;
    return captured;
  });
  let unmountPreferences: (() => void) | undefined;
  try {
    panel.submit(JSON.stringify(replacement));
    const { binding, position } = await held.reached.promise;
    expect(useGameStore.getState().waitingFor).toEqual(replacement.state.waiting_for);
    expect(await readDebugSavePair(gameId)).toEqual([prior.game, prior.ring]);
    expect(screen.queryByText(success)).not.toBeInTheDocument();

    usePreferencesStore.setState({ phaseStops: [endStop], priorityPassingMode: "Standard" });
    usePreferencesStore.setState({ priorityPassingMode: "Standard" });
    const mutation = vi.spyOn(adapter, "mutateLocal");
    unmountPreferences = renderHook(() => useGameplayPreferencesSync()).unmount;
    await waitFor(() => expect(useGameStore.getState().gameState?.phase_stops?.[0]).toEqual([endStop]));
    await waitFor(() => expect(isDispatchIdle()).toBe(true));
    const latest = useGameStore.getState().localPosition;
    expect(latest?.installation).toBe(binding.installation);
    expect(latest?.position).not.toBe(position);
    const preference = mutation.mock.calls.findIndex(([{ command }]) =>
      command.kind === "action" && command.action.type === "SetPhaseStops");
    expect(preference).toBeGreaterThanOrEqual(0);
    await expect(mutation.mock.results[preference].value).resolves.toMatchObject({
      kind: "completed", outcome: { status: "applied" }, before: { position }, after: { installation: binding.installation },
    });
    await waitFor(() => expect(captures.get(latest!.position)).toMatchObject({ kind: "captured", context: latest }));
    expect(await readDebugSavePair(gameId)).toEqual([prior.game, prior.ring]);
    expect(writes).toEqual([]);
    expect(screen.queryByText(success)).not.toBeInTheDocument();

    held.release.resolve();
    await expect(held.calls.mock.results[0].value).resolves.toEqual({ kind: "stale" });
    releaseSuccessors.resolve();
    expect(await screen.findByText(success)).toBeInTheDocument();
    const saved = captures.get(latest!.position);
    if (saved?.kind !== "captured") throw new Error("Expected exact successor bytes");
    expect(await readDebugSavePair(gameId)).toEqual([saved.state, []]);
    expect(writes.map(({ key }) => key)).toEqual([GAME_KEY_PREFIX + gameId, GAME_CHECKPOINTS_PREFIX + gameId]);
    expect(writes[0].transaction).toBe(writes[1].transaction);
  } finally {
    held.release.resolve();
    releaseSuccessors.resolve();
    unmountPreferences?.();
    usePreferencesStore.setState({
      phaseStops: priorPreferences.phaseStops, priorityPassingMode: priorPreferences.priorityPassingMode,
    });
    panel.close();
  }
}, 30_000);

it.each(["turn", "preference", "animated"] as const)("saves the revealed Debug turn checkpoint with the %s position", async (successor) => {
  const gameId = `bo3-debug-save-revealed-turn-${successor}`;
  const { before, actor } = reachTurnStartingPass(
    successor === "animated" ? Array<string>(60).fill("Summoner's Pact") : undefined,
  );
  const prior = await seedGameOneSave(gameId);
  const held = holdDebugCapture();
  const turnCapture = defer<LocalCaptureResult>();
  const releaseCapture = defer<void>();
  held.calls.mockImplementationOnce(async (position) => {
    const captured = await held.capture(position);
    turnCapture.resolve(captured);
    await releaseCapture.promise;
    return captured;
  });
  const mutate = adapter.mutateLocal.bind(adapter);
  const applied = defer<LocalMutationResult>();
  const releaseDispatch = defer<void>();
  const mutation = vi.spyOn(adapter, "mutateLocal").mockImplementationOnce(async (request, admission) => {
    const receipt = await mutate(request, admission);
    applied.resolve(receipt);
    await releaseDispatch.promise;
    return receipt;
  });
  const lookupReached = defer<void>();
  const releaseLookup = defer<void>();
  const releaseAnimation = defer<void>();
  if (successor !== "turn") {
    const realGet = idb.get;
    vi.spyOn(idb, "get").mockImplementation(async (key, store) => {
      const value = await realGet(key, store);
      if (key === "phase-full-terminal-cleanup:" + gameId) {
        lookupReached.resolve();
        await releaseLookup.promise;
      }
      return value;
    });
  }
  const put = IDBObjectStore.prototype.put;
  const writes: { key: IDBValidKey | undefined; transaction: IDBTransaction }[] = [];
  vi.spyOn(IDBObjectStore.prototype, "put").mockImplementation(function (this: IDBObjectStore, value, key) {
    if (key === GAME_KEY_PREFIX + gameId || key === GAME_CHECKPOINTS_PREFIX + gameId) {
      writes.push({ key, transaction: this.transaction });
    }
    return put.call(this, value, key);
  });
  const panel = mountDebugImport();
  const success = "State restored from import";
  let dispatch: Promise<void> | undefined;
  let animatedDispatch: Promise<void> | undefined;
  let unmountReveal: (() => void) | undefined;
  try {
    panel.submit(JSON.stringify(before));
    const { binding, position } = await held.reached.promise;
    expect(useGameStore.getState().waitingFor).toEqual(before.state.waiting_for);
    expect(useGameStore.getState().turnCheckpoints).toEqual([]);
    const submission = useGameStore.getState().gameState?.derived?.pass_submission;
    expect(submission).toBeTruthy();

    dispatch = dispatchAction(pass, actor);
    const receipt = await applied.promise;
    if (receipt.kind !== "completed" || receipt.outcome.status !== "applied"
      || !receipt.after?.scope || receipt.pair?.kind !== "read") {
      throw new Error("Expected the real turn-starting pass and its paired read");
    }
    const after = receipt.after;
    expect(mutation).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      command: { kind: "interaction", actor, submission },
    }), expect.anything());
    expect(receipt.before).toMatchObject({ position, installation: binding.installation });
    expect(after).toMatchObject({ installation: binding.installation, scope: receipt.before.scope });
    expect(after.position).not.toBe(position);
    expect(receipt.pair.snapshot.localPosition).toEqual(after);
    expect(receipt.outcome.result.events).toContainEqual(expect.objectContaining({
      type: "TurnStarted", data: expect.objectContaining({ turn_number: after.turnNumber }),
    }));
    expect(useGameStore.getState().localPosition?.position).toBe(position);
    expect(held.calls).toHaveBeenCalledExactlyOnceWith(position);

    const reveal = vi.spyOn(adapter, "setDebugHandReveal");
    unmountReveal = renderHook(() => useDebugHandReveal(true)).unmount;
    await waitFor(() => expect(useGameStore.getState().localPosition).toEqual(after));
    expect(reveal).toHaveBeenCalledExactlyOnceWith(true);
    expect(getLocalGameBinding()).toBe(binding);
    const captured = await turnCapture.promise;
    if (captured.kind !== "captured") throw new Error("Expected the exact successor capture");
    expect(captured.context).toEqual(after);
    expect(await readDebugSavePair(gameId)).toEqual([prior.game, prior.ring]);
    expect(writes).toEqual([]);
    expect(screen.queryByText(success)).not.toBeInTheDocument();

    held.release.resolve();
    await expect(held.calls.mock.results[0].value).resolves.toEqual({ kind: "stale" });
    releaseCapture.resolve();
    const checkpoint = { state: captured.state, scope: after.scope };
    const capturePositions = [[position], [after.position]];
    let expectedGame = captured.state;
    if (successor !== "turn") {
      await lookupReached.promise;
      await waitFor(() => expect(useGameStore.getState().turnCheckpoints).toEqual([checkpoint]));
      expect(binding.writing).toMatchObject({ position: after.position, waiting: false });
      releaseDispatch.resolve();
      await dispatch;

      let action: GameAction;
      if (successor === "animated") {
        const turnState = persistedGameStateView(captured.state);
        const caster = waitingPlayer(turnState.waiting_for);
        if (caster === null) throw new Error("Expected priority to cast Summoner's Pact");
        const legal = get_legal_actions_for_viewer_js(caster).actions as GameAction[];
        const cast = legal.find((entry) => entry.type === "CastSpell"
          && turnState.objects[entry.data.object_id]?.name === "Summoner's Pact");
        if (!cast) throw new Error(`Expected a legal Summoner's Pact cast in the new turn (${turnState.phase})`);
        action = cast;
        const animation = defer<DirectorInput>();
        const play = director.play.bind(director);
        usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
        vi.spyOn(director, "play").mockImplementationOnce(async (input) => {
          const playing = play(input);
          animation.resolve(input);
          await releaseAnimation.promise;
          director.skip("all");
          await playing;
        });
        animatedDispatch = dispatchAction(action, caster);
        const input = await animation.promise;
        expect(input.steps.flatMap(({ effects }) => effects.map(({ event }) => event))).toContainEqual(
          expect.objectContaining({ type: "SpellCast" }),
        );
      } else {
        action = { type: "SetPhaseStops", data: { stops: [endStop] } };
        await useGameStore.getState().dispatch(action);
      }
      expect(mutation.mock.calls[1]?.[0].command).toMatchObject({ kind: "action", action });
      const receipt = await mutation.mock.results[1].value;
      if (receipt.kind !== "completed" || receipt.outcome.status !== "applied" || !receipt.after) {
        throw new Error("Expected an applied action at a new position");
      }
      expect(receipt.before).toEqual(after);
      const latest = receipt.after;
      expect(latest).toMatchObject({ installation: after.installation, scope: after.scope, gameNumber: after.gameNumber });
      expect(latest.position).not.toBe(after.position);
      expect(receipt.outcome.result.events).not.toContainEqual(expect.objectContaining({ type: "TurnStarted" }));
      await waitFor(() => expect(binding.writing).toMatchObject({
        position: latest.position, waiting: successor === "animated",
      }));
      const current = await held.calls.mock.results[2].value;
      if (current.kind !== "captured") throw new Error("Expected the exact successor capture");
      expect(current.context).toEqual(latest);
      if (successor === "animated") {
        expect(useGameStore.getState().localPosition).toEqual(after);
        expect(persistedGameStateView(captured.state).stack).toHaveLength(0);
        expect(persistedGameStateView(current.state).stack).toHaveLength(1);
      } else {
        expect(persistedGameStateView(captured.state).phase_stops?.[0]).not.toEqual([endStop]);
        expect(persistedGameStateView(current.state).phase_stops?.[0]).toEqual([endStop]);
      }
      expect(await readDebugSavePair(gameId)).toEqual([prior.game, prior.ring]);
      expect(writes).toEqual([]);
      expect(screen.queryByText(success)).not.toBeInTheDocument();
      releaseAnimation.resolve();
      await animatedDispatch;
      expect(useGameStore.getState().localPosition).toEqual(latest);
      expect(binding.writing).toMatchObject({ position: latest.position, waiting: false });
      expect(writes).toEqual([]);
      expect(screen.queryByText(success)).not.toBeInTheDocument();
      capturePositions.push([latest.position]);
      expectedGame = current.state;
      releaseLookup.resolve();
    }
    expect(await screen.findByText(success)).toBeInTheDocument();
    const [savedGame, savedRing] = await readDebugSavePair(gameId);
    expect(savedGame).toEqual(expectedGame);
    expect(savedRing).toHaveLength(1);
    expect(savedRing).toEqual([captured.state]);

    releaseDispatch.resolve();
    await dispatch;
    expect(held.calls.mock.calls).toEqual(capturePositions);
    expect(writes.map(({ key }) => key)).toEqual([GAME_KEY_PREFIX + gameId, GAME_CHECKPOINTS_PREFIX + gameId]);
    expect(writes[0].transaction).toBe(writes[1].transaction);
    expect(useGameStore.getState().turnCheckpoints).toEqual([checkpoint]);
  } finally {
    held.release.resolve();
    releaseCapture.resolve();
    releaseDispatch.resolve();
    releaseLookup.resolve();
    releaseAnimation.resolve();
    await dispatch;
    await animatedDispatch;
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    unmountReveal?.();
    panel.close();
  }
}, 30_000);

it("wakes the parked Debug writer after a real ordered no-effect refusal", async () => {
  const gameId = "bo3-debug-save-refused-tail";
  startMatch();
  const replacement = trusted();
  apply(0, pass);
  const prior = await seedGameOneSave(gameId, trusted());
  const held = holdDebugCapture();
  const tailReady = defer<LocalMutationResult>();
  const releaseTail = defer<void>();
  const panel = mountDebugImport();
  let tail: Promise<LocalMutationResult> | undefined;
  try {
    panel.submit(JSON.stringify(replacement));
    const { binding, position } = await held.reached.promise;
    const mutate = adapter.mutateLocal.bind(adapter);
    vi.spyOn(adapter, "mutateLocal").mockImplementationOnce(async (request, admission) => {
      const receipt = await mutate(request, { ...admission, settled: tailReady.resolve });
      await releaseTail.promise;
      admission.settled(receipt);
      return receipt;
    });
    tail = submitLocalMutation(binding, {
      kind: "action", actor: 0, action: { type: "SetPhaseStops", data: { stops: [endStop] } },
    }, false, "stale test tail position");
    expect(await tailReady.promise).toMatchObject({
      kind: "notApplied", disposition: "stale", before: { position },
    });
    held.release.resolve();
    await waitFor(() => expect(binding.writing).toMatchObject({ position, waiting: true }));
    expect(await readDebugSavePair(gameId)).toEqual([prior.game, prior.ring]);
    expect(screen.queryByText("State restored from import")).not.toBeInTheDocument();

    releaseTail.resolve();
    await tail;
    expect(await screen.findByText("State restored from import")).toBeInTheDocument();
    const saved = await held.calls.mock.results[0].value;
    if (saved.kind !== "captured") throw new Error("Expected exact import bytes");
    expect(await readDebugSavePair(gameId)).toEqual([saved.state, []]);
    expect(held.calls).toHaveBeenCalledExactlyOnceWith(position);
  } finally {
    held.release.resolve();
    releaseTail.resolve();
    await tail;
    panel.close();
  }
}, 30_000);

it.each([
  { input: "paste", continuation: "resume", failure: false },
  { input: "file", continuation: "resume", failure: false },
  { input: "paste", continuation: "resume", failure: true },
  { input: "paste", continuation: "takeover", failure: false },
  { input: "file", continuation: "unmount", failure: false },
  { input: "paste", continuation: "newer file", failure: false },
  { input: "file", continuation: "newer paste", failure: false },
] as const)("delivers ready Debug $input only to an eligible consumer ($continuation, failure $failure)", async ({
  input, continuation, failure,
}) => {
  const gameId = `bo3-debug-result-${input}-${continuation}-${failure}`;
  startMatch();
  const replacement = trusted();
  apply(0, pass);
  const later = trusted();
  const prior = await seedGameOneSave(gameId, later);
  const held = holdDebugCapture();
  const panel = mountDebugImport();
  const success = input === "paste" ? "State restored from import" : "State restored from original.json";
  const message = i18n.t("game:gameProvider.toasts.localSaveFailed");
  const payload = JSON.stringify(replacement);
  const originalText = input === "paste" ? payload : "Keep this textarea";
  const put = IDBObjectStore.prototype.put;
  vi.spyOn(IDBObjectStore.prototype, "put").mockImplementation(function (this: IDBObjectStore, value, key) {
    if (failure && key === GAME_KEY_PREFIX + gameId) throw new Error("Targeted Debug save refusal");
    return put.call(this, value, key);
  });
  const notices = vi.spyOn(useAppNotificationStore.getState(), "showNotification");
  const request = adapter.restoreState.bind(adapter);
  let contender: Promise<string | null> | undefined;
  let parked: ReturnType<typeof holdDecoderRejection> | undefined;
  const takeoverReached = defer<void>();
  const releaseTakeover = defer<void>();
  const suspended = defer<void>();
  const unsubscribe = useGameStore.subscribe((current, previous) => {
    if (current.gameSessionGeneration === previous.gameSessionGeneration) return;
    const intent = getLocalGameBinding()?.replacementSave;
    if (!intent) return;
    unsubscribe();
    // Yield past dispatch's ready-result check but start the contender before
    // the mounted handler's own continuation.
    void intent.outcome.then(() => queueMicrotask(() => {
      if (continuation === "takeover") {
        vi.spyOn(adapter, "restoreState").mockImplementationOnce(async (...args) => {
          takeoverReached.resolve();
          await releaseTakeover.promise;
          return request(...args);
        });
        contender = restoreGameState(later, { source: "external" });
      } else {
        parked = holdDecoderRejection(request);
        contender = restoreGameState(invalidImport(later), { source: "external" });
      }
      suspended.resolve();
    }));
  });
  let closed = false;
  try {
    if (input === "paste") panel.submit(payload);
    else {
      fireEvent.change(panel.field, { target: { value: originalText } });
      panel.upload(payload, "original.json");
    }
    const { binding, position } = await held.reached.promise;
    const intent = binding.replacementSave!;
    expect(useGameStore.getState().waitingFor).toEqual(replacement.state.waiting_for);
    expect(await readDebugSavePair(gameId)).toEqual([prior.game, prior.ring]);
    expect(screen.queryByText(success)).not.toBeInTheDocument();
    held.release.resolve();
    await suspended.promise;
    if (continuation === "takeover") await takeoverReached.promise;
    else expect(await parked!.reached.promise).toMatch(decoderMessage);
    const captured = await held.calls.mock.results[0].value;
    if (captured.kind !== "captured") throw new Error("Expected the real import capture");
    expect(captured.context.position).toBe(position);
    expect(intent.ready).toBe(failure ? "failed" : "applied");
    expect(retainsLocalGameBinding(binding)).toBe(true);
    expect(getLocalGameBinding()).toBeUndefined();
    expect(await readDebugSavePair(gameId)).toEqual(failure ? [prior.game, prior.ring] : [captured.state, []]);
    expect(screen.queryByText(success)).not.toBeInTheDocument();
    expect(screen.queryByText(message)).not.toBeInTheDocument();
    expect(panel.field).toHaveValue(originalText);

    const newerText = "{";
    if (continuation === "newer file") panel.upload(newerText, "newer-invalid.json");
    if (continuation === "newer paste") panel.submit(newerText);
    if (continuation === "unmount") {
      panel.close();
      closed = true;
    }
    await act(async () => {
      parked?.release.resolve();
      releaseTakeover.resolve();
      if (continuation === "takeover") await expect(contender).resolves.toBeNull();
      else await expect(contender).resolves.toMatch(decoderMessage);
    });
    if (continuation === "takeover") {
      expect(retainsLocalGameBinding(binding)).toBe(false);
      expect(getLocalGameBinding()?.installation).not.toBe(binding.installation);
      expect(useGameStore.getState().waitingFor).toEqual(later.state.waiting_for);
    } else {
      expect(getLocalGameBinding()).toBe(binding);
    }
    if (continuation === "resume") {
      expect(await screen.findByText(failure ? message : success)).toBeInTheDocument();
      expect(screen.getAllByText(failure ? message : success)).toHaveLength(1);
      expect(panel.field).toHaveValue(failure ? originalText : "");
    } else {
      expect(screen.queryByText(success)).not.toBeInTheDocument();
      if (!closed) expect(panel.field).toHaveValue(continuation === "newer paste" ? newerText : originalText);
      if (continuation === "newer file" || continuation === "newer paste") {
        const decoderError = gameStateFromImportText(newerText);
        if (typeof decoderError !== "string") throw new Error("Expected the malformed newer import's error");
        expect(await screen.findByText(decoderError)).toBeInTheDocument();
      }
    }
    if (failure) expect(notices).toHaveBeenCalledExactlyOnceWith({ title: message, description: "" });
    await waitFor(() => expect(binding.replacementSave).toBeUndefined());
  } finally {
    unsubscribe();
    held.release.resolve();
    parked?.release.resolve();
    releaseTakeover.resolve();
    if (!closed) panel.close();
    await contender;
  }
}, 30_000);

it.each(["stale capture", "missing capture", "write refusal"] as const)(
  "reports a current installed Debug save failure after %s",
  async (failure) => {
    const gameId = `bo3-debug-terminal-save-${failure}`;
    startMatch();
    const replacement = trusted();
    apply(0, pass);
    const prior = await seedGameOneSave(gameId, trusted());
    const capture = adapter.captureLocalCheckpoint.bind(adapter);
    const published = defer<LocalCaptureResult>();
    const release = defer<void>();
    const panel = mountDebugImport();
    const cleanupKey = `phase-full-terminal-cleanup:${gameId}`;
    const notices = vi.spyOn(useAppNotificationStore.getState(), "showNotification");
    const attempts = vi.spyOn(adapter, "captureLocalCheckpoint").mockImplementationOnce(async (position) => {
      expect(position).toBe(useGameStore.getState().localPosition?.position);
      const saved = await capture(position);
      published.resolve(saved);
      await release.promise;
      if (failure === "stale capture") return { kind: "stale" };
      if (failure === "missing capture") return undefined as never;
      return saved;
    });
    try {
      panel.submit(JSON.stringify(replacement));
      expect(await published.promise).toMatchObject({ kind: "captured", context: useGameStore.getState().localPosition });
      expect(useGameStore.getState().waitingFor).toEqual(replacement.state.waiting_for);
      if (failure === "write refusal") await idb.set(cleanupKey, {}, rawGameStore);
      release.resolve();
      const message = i18n.t("game:gameProvider.toasts.localSaveFailed");
      expect(await screen.findByText(message)).toBeInTheDocument();
      expect(screen.queryByText("State restored from import")).not.toBeInTheDocument();
      expect(panel.field).toHaveValue(JSON.stringify(replacement));
      expect(await readDebugSavePair(gameId)).toEqual([prior.game, prior.ring]);
      expect(attempts).toHaveBeenCalledOnce();
      expect(notices).toHaveBeenCalledExactlyOnceWith({ title: message, description: "" });
    } finally {
      release.resolve();
      if (failure === "write refusal") await idb.del(cleanupKey, rawGameStore);
      panel.close();
    }
  },
  30_000,
);

it.each([
  { delivery: "restore result", advance: false, readFailures: 0 },
  { delivery: "installed pair", advance: false, readFailures: 0 },
  { delivery: "installed pair", advance: true, readFailures: 0 },
  { delivery: "installed pair", advance: false, readFailures: 1 },
  { delivery: "installed pair", advance: false, readFailures: 2 },
])(
  "resolves a newer Rust rejection ($delivery held, position advanced $advance, predecessor read failures $readFailures)",
  async ({ delivery, advance, readFailures }) => {
    const gameId = `bo3-surviving-import-${delivery}-${advance}-${readFailures}`;
    startMatch();
    const replacement = trusted();
    const raw = await seedGameOneSave(gameId);
    const before = useGameStore.getState();
    const original = getLocalGameBinding()!;
    const realGet = idb.get;
    const lookupReached = defer<void>();
    const releaseLookup = defer<void>();
    vi.spyOn(idb, "get").mockImplementation(async (key, store) => {
      const value = await realGet(key, store);
      if (key === "phase-full-terminal-cleanup:" + gameId) {
        lookupReached.resolve();
        await releaseLookup.promise;
      }
      return value;
    });
    const capture = vi.spyOn(adapter, "captureLocalCheckpoint");
    const mutate = vi.spyOn(adapter, "mutateLocal");
    await dispatchAction(pass, 0);
    await lookupReached.promise;
    const oldReceipt = forwardReceipt(await mutate.mock.results[0].value);
    const oldCapture = await capture.mock.results[0].value;
    if (oldCapture.kind !== "captured") throw new Error("Expected exact bytes for the held old game-two writer");
    const writer = original.writing;
    expect(writer).toMatchObject({ position: oldReceipt.after?.position, waiting: false });
    expect(await rawLocalSave(gameId)).toEqual(raw);
    const originalDisplay = useGameStore.getState();

    const read = adapter.getSnapshot.bind(adapter);
    const realRestore = adapter.restoreState.bind(adapter);
    const heldA = defer<EngineSnapshot>();
    const releaseA = defer<void>();
    const restore = vi.spyOn(adapter, "restoreState").mockImplementationOnce(async (...args) => {
      await realRestore(...args);
      if (delivery === "restore result") {
        heldA.resolve(await read());
        await releaseA.promise;
      }
    });
    const rejectB = holdDecoderRejection(realRestore);
    const snapshots = vi.spyOn(adapter, "getSnapshot");
    if (delivery === "installed pair") {
      snapshots.mockImplementationOnce(async () => {
        const pair = await read();
        heldA.resolve(pair);
        await releaseA.promise;
        return pair;
      });
    }
    const puts = vi.spyOn(IDBObjectStore.prototype, "put");
    const published: number[] = [];
    const unsubscribe = useGameStore.subscribe((state, previous) => {
      if (state.gameSessionGeneration !== previous.gameSessionGeneration) published.push(state.lastCommittedSeq);
    });
    const lost = vi.fn();
    const stop = onEngineLost(lost);
    const a = restoreGameState(replacement, { source: "external" });
    let b: Promise<string | null> | undefined;
    try {
      const installedA = await heldA.promise;
      expect(installedA.localPosition?.installation).toEqual(expect.any(String));
      expect(installedA.localPosition?.installation).not.toBe(original.installation);
      expect(installedA.state.waiting_for).toEqual({ type: "Priority", data: { player: 0 } });
      expect(getLocalGameBinding()).toBeUndefined();
      expect(useGameStore.getState().gameState).toBe(originalDisplay.gameState);
      const firstBRead = snapshots.mock.calls.length;
      const installedBytes = export_game_state_json();
      const readError = new Error("Predecessor snapshot unavailable");
      for (let failure = 0; failure < readFailures; failure++) {
        snapshots.mockRejectedValueOnce(readError);
      }
      b = restoreGameState(invalidImport(replacement), { source: "external" });
      const refusal = await rejectB.reached.promise;
      expect(refusal).toMatch(decoderMessage);
      expect(restore).toHaveBeenCalledTimes(2);
      const readExhausted = readFailures === 2;
      const preReadCount = readExhausted ? 2 : readFailures + 1;
      expect(snapshots).toHaveBeenCalledTimes(firstBRead + preReadCount);
      for (const result of snapshots.mock.results.slice(firstBRead, firstBRead + readFailures)) {
        await expect(result.value).rejects.toBe(readError);
      }
      if (!readExhausted) {
        const sampled = await snapshots.mock.results[firstBRead + readFailures].value;
        expect(sampled.localPosition).toEqual(installedA.localPosition);
      }
      expect(export_game_state_json()).toBe(installedBytes);

      releaseLookup.resolve();
      if (delivery === "restore result") {
        await waitFor(() => expect(writer?.waiting).toBe(true));
        expect(original.writing).toBe(writer);
      } else {
        expect(original.writing).toBeUndefined();
      }
      expect(capture).toHaveBeenCalledOnce();
      expect(puts).not.toHaveBeenCalled();
      expect(await rawLocalSave(gameId)).toEqual(raw);

      if (advance) apply(0, pass);
      rejectB.release.resolve();
      await expect(b).resolves.toBe(refusal);
      const firstPostRead = firstBRead + preReadCount;
      if (advance || readExhausted) {
        const survivor = await read();
        expect(survivor.localPosition?.installation).toBe(installedA.localPosition?.installation);
        if (advance) {
          expect(survivor.localPosition?.position).not.toBe(installedA.localPosition?.position);
          expect(survivor.state.waiting_for).toEqual({ type: "Priority", data: { player: 1 } });
          expect(snapshots).toHaveBeenCalledTimes(firstPostRead + 2);
          for (const entry of snapshots.mock.results.slice(firstPostRead)) {
            const observed = await entry.value;
            expect(observed.localPosition).toEqual(survivor.localPosition);
          }
        } else {
          expect(survivor.localPosition).toEqual(installedA.localPosition);
          expect(export_game_state_json()).toBe(installedBytes);
          expect(snapshots).toHaveBeenCalledTimes(firstPostRead);
        }
        expect(published).toEqual([]);
        expect(getLocalGameBinding()).toBeUndefined();
        expect(original.writing).toBeUndefined();
        expect(useGameStore.getState().gameState).toBe(originalDisplay.gameState);
        expect(useGameStore.getState().commitEngineSnapshot(survivor)).toBe(false);
        await dispatchAction(pass, advance ? 1 : 0);
        expect(mutate).toHaveBeenCalledOnce();
        releaseA.resolve();
        await expect(a).resolves.toBeNull();
        expect(lost).toHaveBeenCalledExactlyOnceWith({ reason: "restore-getSnapshot", panic: undefined });
        expect(capture).toHaveBeenCalledOnce();
        expect(puts).not.toHaveBeenCalled();
        expect(await rawLocalSave(gameId)).toEqual(raw);
        return;
      }

      expect(snapshots).toHaveBeenCalledTimes(firstPostRead + 1);
      const adopted = await snapshots.mock.results[firstPostRead].value;
      expect(adopted.localPosition).toEqual(installedA.localPosition);
      expect(published).toEqual([adopted.seq]);
      const owner = getLocalGameBinding()!;
      const live = useGameStore.getState();
      expect(owner.position).toEqual(adopted.localPosition);
      expect(original.writing).toBeUndefined();
      expect(live.gameSessionGeneration).toBeGreaterThan(before.gameSessionGeneration);
      expect(live.gameState).toBe(adopted.state);
      expect(live.legalActions).toEqual(adopted.legalResult.actions);
      expect(capture).toHaveBeenCalledTimes(2);
      expect(capture).toHaveBeenNthCalledWith(2, adopted.localPosition?.position);
      const saved = await capture.mock.results[1].value;
      if (saved.kind !== "captured") throw new Error("Expected exact bytes for the surviving import");
      expect(saved.state).toEqual(JSON.parse(installedBytes));
      await waitFor(async () => expect(await rawLocalSave(gameId)).toEqual({ game: saved.state, ring: [] }));
      expect(puts.mock.calls).toEqual([[saved.state, GAME_KEY_PREFIX + gameId], [[], GAME_CHECKPOINTS_PREFIX + gameId]]);
      const [gameWrite, ringWrite] = puts.mock.contexts as IDBObjectStore[];
      expect(gameWrite.transaction).toBe(ringWrite.transaction);
      expect(gameWrite.transaction.mode).toBe("readwrite");
      expect(puts.mock.calls.some(([value]) => value === oldCapture.state)).toBe(false);

      releaseA.resolve();
      await expect(a).resolves.toBeNull();
      expect(useGameStore.getState()).toBe(live);
      expect(published).toEqual([adopted.seq]);
      expect(capture).toHaveBeenCalledTimes(2);
      expect(puts).toHaveBeenCalledTimes(2);
      expect(lost).not.toHaveBeenCalled();
      await dispatchAction(pass, 0);
      expect(mutate).toHaveBeenCalledTimes(2);
      await expect(mutate.mock.results[1].value).resolves.toMatchObject({
        kind: "completed", after: { installation: owner.installation }, outcome: { status: "applied" },
      });
      expect(owner.position?.position).not.toBe(adopted.localPosition?.position);
      expect(trusted().state.waiting_for).toEqual({ type: "Priority", data: { player: 1 } });
      await waitFor(async () => expect(await rawLocalSave(gameId)).toEqual({ game: trusted(), ring: [] }));
    } finally {
      releaseLookup.resolve();
      releaseA.resolve();
      rejectB.release.resolve();
      await Promise.allSettled([a, b]);
      unsubscribe();
      stop();
    }
  },
  30_000,
);

it.each(["rejected", "superseded", "installed-pair-fault"] as const)(
  "a %s explicit import resolves the old exact writer at the real IndexedDB gate",
  async (disposition) => {
    startMatch();
    const successor = trusted();
    const gameId = `bo3-import-writer-${disposition}`;
    const raw = await seedGameOneSave(gameId);
    const binding = getLocalGameBinding()!;
    const realGet = idb.get;
    const lookupReached = defer<void>();
    const releaseLookup = defer<void>();
    vi.spyOn(idb, "get").mockImplementation(async (key, store) => {
      const value = await realGet(key, store);
      if (key === "phase-full-terminal-cleanup:" + gameId) {
        lookupReached.resolve();
        await releaseLookup.promise;
      }
      return value;
    });
    const puts = vi.spyOn(IDBObjectStore.prototype, "put");
    const targetPuts = () => puts.mock.calls.filter(([, key]) =>
      key === GAME_KEY_PREFIX + gameId || key === GAME_CHECKPOINTS_PREFIX + gameId,
    );
    const capture = vi.spyOn(adapter, "captureLocalCheckpoint");
    const submit = vi.spyOn(adapter, "mutateLocal");
    await dispatchAction(pass, 0);
    await lookupReached.promise;
    const receipt = forwardReceipt(await submit.mock.results[0].value);
    const writer = binding.writing;
    const captured = await capture.mock.results[0].value;
    expect(writer).toMatchObject({ position: receipt.after?.position, waiting: false });
    expect(captured).toMatchObject({
      kind: "captured", context: receipt.after,
      state: { state: { game_number: 2, match_score: { p0_wins: 1 }, waiting_for: { type: "BetweenGamesSideboard" } } },
    });
    if (captured.kind !== "captured") throw new Error("Expected captured game-two bytes");

    if (disposition === "installed-pair-fault") {
      const read = adapter.getSnapshot.bind(adapter);
      const installed = defer<EngineSnapshot>();
      const releasePair = defer<void>();
      const snapshots = vi.spyOn(adapter, "getSnapshot").mockImplementationOnce(async () => {
        installed.resolve(await read());
        await releasePair.promise;
        throw new Error("pair unavailable after real import");
      });
      const restore = vi.spyOn(adapter, "restoreState");
      const published: number[] = [];
      const stop = useGameStore.subscribe((state, previous) => {
        if (state.gameSessionGeneration !== previous.gameSessionGeneration) published.push(state.lastCommittedSeq);
      });
      const importing = restoreGameState(successor, { source: "external" });
      try {
        const pair = await installed.promise;
        expect(pair.localPosition?.installation).not.toBe(binding.installation);
        expect(pair.state.waiting_for).toEqual({ type: "Priority", data: { player: 0 } });
        expect(getLocalGameBinding()).toBeUndefined();
        releaseLookup.resolve();
        await waitFor(() => expect(binding.writing).toBeUndefined());
        expect(targetPuts()).toEqual([]);
        expect(await rawLocalSave(gameId)).toEqual(raw);
        releasePair.resolve();
        await expect(importing).resolves.toBeNull();
        expect(restore).toHaveBeenCalledOnce();
        expect(snapshots).toHaveBeenCalledTimes(2);
        const retried = await snapshots.mock.results[1].value;
        expect(retried.localPosition).toEqual(pair.localPosition);
        expect(published).toEqual([retried.seq]);
        expect(useGameStore.getState().gameState).toBe(retried.state);
        expect(useGameStore.getState().legalActions).toEqual(retried.legalResult.actions);
        const owner = getLocalGameBinding()!;
        expect(owner.position).toEqual(retried.localPosition);
        expect(capture).toHaveBeenNthCalledWith(2, owner.position?.position);
        const imported = await capture.mock.results[1].value;
        if (imported.kind !== "captured") throw new Error("Expected exact imported bytes");
        await waitFor(async () => expect(await rawLocalSave(gameId)).toEqual({ game: imported.state, ring: [] }));
        expect(targetPuts()).toEqual([[imported.state, GAME_KEY_PREFIX + gameId], [[], GAME_CHECKPOINTS_PREFIX + gameId]]);

        await dispatchAction(pass, 0);
        expect(submit).toHaveBeenCalledTimes(2);
        await expect(submit.mock.results[1].value).resolves.toMatchObject({
          kind: "completed", after: { installation: owner.installation }, outcome: { status: "applied" },
        });
        expect(owner.position?.position).not.toBe(retried.localPosition?.position);
        expect(trusted().state.waiting_for).toEqual({ type: "Priority", data: { player: 1 } });
        await waitFor(async () => {
          expect(await rawLocalSave(gameId)).toEqual({ game: trusted(), ring: [] });
        });
        expect(targetPuts().some(([value]) => value === captured.state)).toBe(false);
      } finally {
        stop();
        releaseLookup.resolve();
        releasePair.resolve();
        await Promise.allSettled([importing]);
      }
      return;
    }

    const rejection = holdDecoderRejection();
    const importing = restoreGameState(invalidImport(trusted()), { source: "external" });
    try {
      expect(await rejection.reached.promise).toMatch(decoderMessage);
      expect(getLocalGameBinding()).toBeUndefined();
      releaseLookup.resolve();
      await waitFor(() => expect(writer?.waiting).toBe(true));
      expect(binding.writing).toBe(writer);
      expect(targetPuts()).toEqual([]);
      expect(await rawLocalSave(gameId)).toEqual(raw);

      if (disposition === "superseded") {
        await expect(restoreGameState(successor, { source: "external" })).resolves.toBeNull();
        const installed = getLocalGameBinding()!;
        expect(installed.installation).not.toBe(binding.installation);
        expect(installed.position).toEqual(useGameStore.getState().localPosition);
        const imported = await capture.mock.results[1].value;
        if (imported.kind !== "captured") throw new Error("Expected exact successor bytes");
        await waitFor(async () => expect(await rawLocalSave(gameId)).toEqual({ game: imported.state, ring: [] }));
        const published = useGameStore.getState();
        rejection.release.resolve();
        await expect(importing).resolves.toBeNull();
        expect(getLocalGameBinding()).toBe(installed);
        expect(useGameStore.getState()).toBe(published);
        expect(await rawLocalSave(gameId)).toEqual({ game: imported.state, ring: [] });
        expect(targetPuts()).toEqual([[imported.state, GAME_KEY_PREFIX + gameId], [[], GAME_CHECKPOINTS_PREFIX + gameId]]);
        await dispatchAction(pass, 0);
        expect(submit).toHaveBeenCalledTimes(2);
        await expect(submit.mock.results[1].value).resolves.toMatchObject({
          kind: "completed", after: { installation: installed.installation }, outcome: { status: "applied" },
        });
        expect(trusted().state.waiting_for).toEqual({ type: "Priority", data: { player: 1 } });
        return;
      }

      rejection.release.resolve();
      await expect(importing).resolves.toMatch(decoderMessage);
      expect(getLocalGameBinding()).toBe(binding);
      expect(binding.producer).toBe(receipt);
      expect(binding.position).toEqual(receipt.after);
      await waitFor(async () => {
        expect(await rawLocalSave(gameId)).toEqual({ game: captured.state, ring: [] });
      });
      expect(targetPuts()).toEqual([[captured.state, GAME_KEY_PREFIX + gameId], [[], GAME_CHECKPOINTS_PREFIX + gameId]]);
      await useGameStore.getState().dispatch(sideboard);
      expect(binding.position?.installation).toBe(binding.installation);
      expect(binding.position?.position).not.toBe(receipt.after?.position);
    } finally {
      releaseLookup.resolve();
      rejection.release.resolve();
    }
  },
  30_000,
);

it("lets a posted final pass settle during provisional import and releases its exact receipt on rejection", async () => {
  const gameId = "bo3-import-posted-receipt";
  const raw = await seedGameOneSave(gameId);
  const binding = getLocalGameBinding()!;
  const capture = vi.spyOn(adapter, "captureLocalCheckpoint");
  const realMutate = adapter.mutateLocal.bind(adapter);
  const accepted = defer<LocalMutationResult>();
  const releaseSettlement = defer<void>();
  const settled = defer<void>();
  const submit = vi.spyOn(adapter, "mutateLocal").mockImplementationOnce(async (request, admission) => {
    const result = await realMutate(request, { ...admission, settled: accepted.resolve });
    await releaseSettlement.promise;
    admission.settled(result);
    settled.resolve();
    return result;
  });
  const pending = dispatchAction(pass, 0);
  const receipt = forwardReceipt(await accepted.promise);
  expect(binding.submitted.size).toBe(1);
  expect(trusted().state.waiting_for.type).toBe("BetweenGamesSideboard");
  const rejection = holdDecoderRejection();
  const importing = restoreGameState(invalidImport(trusted()), { source: "external" });
  try {
    expect(await rejection.reached.promise).toMatch(decoderMessage);
    releaseSettlement.resolve();
    await settled.promise;
    expect(binding.submitted.size).toBe(0);
    expect(binding.producer).toBe(receipt);
    expect(binding.position).toEqual(receipt.after);
    expect(getLocalGameBinding()).toBeUndefined();
    expect(useGameStore.getState().waitingFor?.type).toBe("Priority");
    expect(useGameStore.getState().eventHistory).toEqual([]);
    expect(capture).not.toHaveBeenCalled();
    expect(await rawLocalSave(gameId)).toEqual(raw);
    rejection.release.resolve();
    await expect(importing).resolves.toMatch(decoderMessage);
    await pending;
    expectReceiptSidecars(receipt);
    expect(getLocalGameBinding()).toBe(binding);
    expect(submit).toHaveBeenCalledOnce();
    expect(capture).toHaveBeenCalledExactlyOnceWith(receipt.after?.position);
    await waitFor(async () => {
      expect(await rawLocalSave(gameId)).toMatchObject({
        game: { state: { game_number: 2, match_score: { p0_wins: 1 }, waiting_for: { type: "BetweenGamesSideboard" } } },
        ring: [],
      });
    });
  } finally {
    releaseSettlement.resolve();
    rejection.release.resolve();
  }
}, 30_000);

it.each(["transient", "persistent"] as const)(
  "bounds a %s rejection-pair read failure after a genuine Rust refusal",
  async (fault) => {
    startMatch();
    const live = trusted();
    const gameId = `bo3-rejection-pair-${fault}`;
    const raw = await seedGameOneSave(gameId, live);
    const original = getLocalGameBinding()!;
    const before = useGameStore.getState();
    const rejection = holdDecoderRejection();
    const restore = vi.spyOn(adapter, "restoreState");
    const read = adapter.getSnapshot.bind(adapter);
    const observed: EngineSnapshot[] = [];
    const secondRead = defer<void>();
    const releaseSecondRead = defer<void>();
    const panic = new AdapterError(AdapterErrorCode.ENGINE_PANIC, "retry rejection pair unavailable", false, "rejection pair panic detail");
    const snapshots = vi.spyOn(adapter, "getSnapshot")
      .mockImplementationOnce(async () => {
        observed.push(await read());
        throw new Error("first rejection pair unavailable");
      })
      .mockImplementationOnce(async () => {
        const pair = await read();
        observed.push(pair);
        secondRead.resolve();
        await releaseSecondRead.promise;
        if (fault === "persistent") throw panic;
        return pair;
      });
    const capture = vi.spyOn(adapter, "captureLocalCheckpoint");
    const recover = vi.spyOn(adapter, "resumeLocalGame");
    const mutate = vi.spyOn(adapter, "mutateLocal");
    const writes = vi.spyOn(IDBObjectStore.prototype, "put");
    const lost = vi.fn();
    const stop = onEngineLost(lost);
    const importing = restoreGameState(invalidImport(live), { source: "external" });
    try {
      const refusal = await rejection.reached.promise;
      expect(refusal).toMatch(decoderMessage);
      expect(snapshots).not.toHaveBeenCalled();
      rejection.release.resolve();
      await secondRead.promise;
      expect(getLocalGameBinding()).toBeUndefined();
      expect(observed.map(({ localPosition }) => localPosition)).toEqual([before.localPosition, before.localPosition]);
      expect(lost).not.toHaveBeenCalled();
      releaseSecondRead.resolve();
      await expect(importing).resolves.toBe(refusal);
      expect(restore).toHaveBeenCalledOnce();
      expect(snapshots).toHaveBeenCalledTimes(2);
      expect(recover).not.toHaveBeenCalled();
      expect(capture).not.toHaveBeenCalled();
      expect(writes).not.toHaveBeenCalled();
      expect(await rawLocalSave(gameId)).toEqual(raw);
      expect(useGameStore.getState()).toMatchObject({
        gameSessionGeneration: before.gameSessionGeneration, rewindCount: before.rewindCount,
        gameState: before.gameState, localPosition: before.localPosition,
        stateHistory: before.stateHistory, turnCheckpoints: before.turnCheckpoints,
        eventHistory: before.eventHistory, logHistory: before.logHistory,
      });

      if (fault === "persistent") {
        expect(lost).toHaveBeenCalledExactlyOnceWith({ reason: "restore-getSnapshot-panic", panic: panic.panic });
        expect(getLocalGameBinding()).toBeUndefined();
        expect(useGameStore.getState().commitEngineSnapshot(observed[1])).toBe(false);
        await dispatchAction(pass, 0);
        expect(mutate).not.toHaveBeenCalled();
        expect(capture).not.toHaveBeenCalled();
        expect(await rawLocalSave(gameId)).toEqual(raw);
      } else {
        expect(lost).not.toHaveBeenCalled();
        expect(getLocalGameBinding()).toBe(original);
        expect(original.position).toEqual(before.localPosition);
        await dispatchAction(pass, 0);
        expect(mutate).toHaveBeenCalledOnce();
        await expect(mutate.mock.results[0].value).resolves.toMatchObject({
          kind: "completed", after: { installation: original.installation }, outcome: { status: "applied" },
        });
        expect(original.position?.position).not.toBe(before.localPosition?.position);
        expect(trusted().state.waiting_for).toEqual({ type: "Priority", data: { player: 1 } });
        await waitFor(async () => expect((await rawLocalSave(gameId)).game).toEqual(trusted()));
      }
    } finally {
      rejection.release.resolve();
      releaseSecondRead.resolve();
      await Promise.allSettled([importing]);
      stop();
    }
  },
  30_000,
);

it("keeps the old save and reports one engine loss when the installed import pair stays unreadable", async () => {
  const gameId = "bo3-import-pair-persistent";
  startMatch();
  const replacement = trusted();
  const raw = await seedGameOneSave(gameId);
  const binding = getLocalGameBinding()!;
  const before = useGameStore.getState();
  const read = adapter.getSnapshot.bind(adapter);
  const oldPair = await read();
  const restore = vi.spyOn(adapter, "restoreState");
  const recover = vi.spyOn(adapter, "resumeLocalGame");
  const capture = vi.spyOn(adapter, "captureLocalCheckpoint");
  const mutation = vi.spyOn(adapter, "mutateLocal");
  const lost = vi.fn();
  const stop = onEngineLost(lost);
  const panic = new AdapterError(AdapterErrorCode.ENGINE_PANIC, "retry pair unavailable", false, "pair panic detail");
  const installed: EngineSnapshot[] = [];
  const snapshots = vi.spyOn(adapter, "getSnapshot")
    .mockImplementationOnce(async () => {
      installed.push(await read());
      return oldPair;
    })
    .mockImplementationOnce(async () => {
      installed.push(await read());
      throw panic;
    });
  try {
    await expect(restoreGameState(replacement, { source: "external" })).resolves.toBe(
      i18n.t("game:gameProvider.resumeReset.restoreFailed", { error: panic.message }),
    );
    expect(snapshots).toHaveBeenCalledTimes(2);
    expect(restore).toHaveBeenCalledOnce();
    expect(installed).toHaveLength(2);
    expect(installed[0].localPosition?.installation).not.toBe(binding.installation);
    expect(installed[1].localPosition).toEqual(installed[0].localPosition);
    expect(lost).toHaveBeenCalledExactlyOnceWith({ reason: "restore-getSnapshot-panic", panic: panic.panic });
    expect(getLocalGameBinding()).toBeUndefined();
    expect(useGameStore.getState()).toMatchObject({
      gameState: before.gameState, localPosition: before.localPosition, lastCommittedSeq: before.lastCommittedSeq,
      gameSessionGeneration: before.gameSessionGeneration, rewindCount: before.rewindCount,
      stateHistory: before.stateHistory, turnCheckpoints: before.turnCheckpoints,
      restoredStackAutomation: before.restoredStackAutomation,
    });
    expect(useGameStore.getState().commitEngineSnapshot(installed[1])).toBe(false);
    expect(recover).not.toHaveBeenCalled();
    expect(capture).not.toHaveBeenCalled();
    expect(mutation).not.toHaveBeenCalled();
    expect(await rawLocalSave(gameId)).toEqual(raw);
  } finally {
    stop();
  }
}, 30_000);

it("denies Show AI Hand's independent pair for a newer import with no retained owner", async () => {
  const gameId = "bo3-import-successor-pair-projection";
  startMatch();
  const first = trusted();
  // Both seats pass, so the newer import hands priority back to the local seat.
  apply(0, pass);
  apply(1, pass);
  const second = trusted();
  const raw = await seedGameOneSave(gameId);
  const before = useGameStore.getState();
  const binding = getLocalGameBinding()!;
  const read = adapter.getSnapshot.bind(adapter);
  const aFirst = defer<EngineSnapshot>();
  const aRetry = defer<EngineSnapshot>();
  const bPredecessor = defer<EngineSnapshot>();
  const bPair = defer<EngineSnapshot>();
  const releaseA = defer<void>();
  const releaseB = defer<void>();
  const snapshots = vi.spyOn(adapter, "getSnapshot")
    .mockImplementationOnce(async () => {
      aFirst.resolve(await read());
      throw new Error("first accepted import pair unavailable");
    })
    .mockImplementationOnce(async () => {
      aRetry.resolve(await read());
      await releaseA.promise;
      throw new Error("late retry error from the displaced import");
    })
    .mockImplementationOnce(async () => {
      const snapshot = await read();
      bPredecessor.resolve(snapshot);
      return snapshot;
    })
    .mockImplementationOnce(async () => {
      const snapshot = await read();
      bPair.resolve(snapshot);
      await releaseB.promise;
      return snapshot;
    });
  const restore = vi.spyOn(adapter, "restoreState");
  const capture = vi.spyOn(adapter, "captureLocalCheckpoint");
  const reveal = vi.spyOn(adapter, "setDebugHandReveal");
  const writes = vi.spyOn(IDBObjectStore.prototype, "put");
  const lost = vi.fn();
  const stop = onEngineLost(lost);
  const commit = before.commitEngineSnapshot;
  const attempts: { snapshot: EngineSnapshot; owned: boolean; accepted: boolean }[] = [];
  useGameStore.setState({
    commitEngineSnapshot(snapshot, opts) {
      const accepted = commit(snapshot, opts);
      attempts.push({ snapshot, owned: !!opts?.localInstall, accepted });
      return accepted;
    },
  });
  const a = restoreGameState(first, { source: "external" });
  let b: Promise<string | null> | undefined;
  let unmount: (() => void) | undefined;
  try {
    const acceptedA = await aFirst.promise;
    expect(acceptedA.localPosition?.installation).not.toBe(binding.installation);
    expect((await aRetry.promise).localPosition).toEqual(acceptedA.localPosition);
    expect(getLocalGameBinding()).toBeUndefined();
    b = restoreGameState(second, { source: "external" });
    expect((await bPredecessor.promise).localPosition).toEqual(acceptedA.localPosition);
    const acceptedB = await bPair.promise;
    expect(acceptedB.localPosition?.installation).not.toBe(acceptedA.localPosition?.installation);
    expect(acceptedB.localPosition?.scope).toEqual(expect.any(String));
    expect(acceptedB.localPosition?.scope).not.toBe(before.localPosition?.scope);
    expect(acceptedB.state.waiting_for).toEqual({ type: "Priority", data: { player: 0 } });
    expect(acceptedB.state.phase).not.toBe(first.state.phase);
    expect(restore).toHaveBeenCalledTimes(2);

    unmount = renderHook(() => useDebugHandReveal(true)).unmount;
    await waitFor(() => expect(attempts).toHaveLength(1));
    expect(reveal).toHaveBeenCalledExactlyOnceWith(true);
    expect(snapshots).toHaveBeenCalledTimes(5);
    expect(attempts[0]).toEqual({ snapshot: await snapshots.mock.results[4].value, owned: false, accepted: false });
    expect(attempts[0].snapshot.localPosition).toEqual(acceptedB.localPosition);
    expect(attempts[0].snapshot.seq).toBeGreaterThan(acceptedB.seq);
    expect(useGameStore.getState()).toMatchObject({
      gameState: before.gameState, localPosition: before.localPosition, lastCommittedSeq: before.lastCommittedSeq,
      legalActions: before.legalActions, gameSessionGeneration: before.gameSessionGeneration,
      rewindCount: before.rewindCount, stateHistory: before.stateHistory, turnCheckpoints: before.turnCheckpoints,
      eventHistory: before.eventHistory, logHistory: before.logHistory,
    });
    expect(getLocalGameBinding()).toBeUndefined();
    expect(await rawLocalSave(gameId)).toEqual(raw);
    expect(capture).not.toHaveBeenCalled();
    expect(writes).not.toHaveBeenCalled();

    unmount();
    unmount = undefined;
    await waitFor(() => expect(attempts).toHaveLength(2));
    expect(attempts[1]).toMatchObject({ owned: false, accepted: false });
    releaseB.resolve();
    await expect(b).resolves.toBeNull();
    expect(attempts.map(({ owned, accepted }) => [owned, accepted])).toEqual([[false, false], [false, false], [true, true]]);
    expect(attempts[2].snapshot).toBe(acceptedB);
    const published = useGameStore.getState();
    const owner = getLocalGameBinding()!;
    expect(owner.position).toEqual(acceptedB.localPosition);
    expect(published.gameSessionGeneration).toBeGreaterThan(before.gameSessionGeneration);
    expect(published.gameState).toBe(acceptedB.state);
    expect(published.legalActions).toEqual(acceptedB.legalResult.actions);
    expect(capture).toHaveBeenCalledExactlyOnceWith(acceptedB.localPosition?.position);
    const saved = await capture.mock.results[0].value;
    if (saved.kind !== "captured") throw new Error("Expected exact B import bytes");
    await waitFor(async () => expect(await rawLocalSave(gameId)).toEqual({ game: saved.state, ring: [] }));
    expect(writes.mock.calls).toEqual([[saved.state, GAME_KEY_PREFIX + gameId], [[], GAME_CHECKPOINTS_PREFIX + gameId]]);

    releaseA.resolve();
    await expect(a).resolves.toBeNull();
    expect(lost).not.toHaveBeenCalled();
    expect(useGameStore.getState()).toBe(published);
    expect(getLocalGameBinding()).toBe(owner);
    expect(writes).toHaveBeenCalledTimes(2);
    const mutate = vi.spyOn(adapter, "mutateLocal");
    const submission = published.gameState?.derived?.pass_submission;
    expect(submission).toBeTruthy();
    await dispatchAction(pass, 0);
    expect(mutate).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      command: { kind: "interaction", actor: 0, submission },
    }), expect.anything());
    await expect(mutate.mock.results[0].value).resolves.toMatchObject({
      kind: "completed", after: { installation: owner.installation }, outcome: { status: "applied" },
    });
  } finally {
    unmount?.();
    releaseA.resolve();
    releaseB.resolve();
    await Promise.allSettled([a, b]);
    useGameStore.setState({ commitEngineSnapshot: commit });
    stop();
  }
}, 30_000);

it.each(["save", "storage-failure", "later-position"] as const)(
  "keeps the failed pair's exact capture after Show AI Hand delivers the sidecars (%s)",
  async (result) => {
    const gameId = `bo3-failed-pair-projection-${result}`;
    const raw = await seedGameOneSave(gameId);
    const binding = getLocalGameBinding()!;
    const retryRead = defer<EngineSnapshot>();
    const releaseRetry = defer<void>();
    const getSnapshot = adapter.getSnapshot.bind(adapter);
    vi.spyOn(adapter, "getSnapshot").mockImplementationOnce(async () => {
      const snapshot = await getSnapshot();
      retryRead.resolve(snapshot);
      await releaseRetry.promise;
      return snapshot;
    });
    const capture = vi.spyOn(adapter, "captureLocalCheckpoint");
    const realMutate = adapter.mutateLocal.bind(adapter);
    const mutate = vi.spyOn(adapter, "mutateLocal").mockImplementationOnce(async (request, admission) => {
      let failedPair: CompletedMutation | undefined;
      await realMutate(request, {
        ...admission,
        settled(receipt) {
          expect(receipt).toMatchObject({ kind: "completed", pair: { kind: "read" } });
          failedPair = { ...forwardReceipt(receipt), pair: { kind: "failed", message: "one injected pair fault" } };
          admission.settled(failedPair);
        },
      });
      if (!failedPair) throw new Error("Expected one normalized failed pair");
      return failedPair;
    });
    useAppNotificationStore.getState().clearNotification();
    const notifications = vi.spyOn(useAppNotificationStore.getState(), "showNotification");
    const actualPut = IDBObjectStore.prototype.put;
    const writes: { transaction: IDBTransaction; key: IDBValidKey; value: unknown }[] = [];
    vi.spyOn(IDBObjectStore.prototype, "put").mockImplementation(function (this: IDBObjectStore, value, key) {
      if (key === GAME_KEY_PREFIX + gameId || key === GAME_CHECKPOINTS_PREFIX + gameId) {
        writes.push({ transaction: this.transaction, key, value });
        if (key === GAME_KEY_PREFIX + gameId) {
          expect(value).toMatchObject({
            state: { game_number: 2, match_score: { p0_wins: 1 }, waiting_for: { type: "BetweenGamesSideboard" } },
          });
          if (result === "storage-failure") throw new Error("targeted game-two put rejection");
        }
      }
      return actualPut.call(this, value, key);
    });

    const pendingDispatch = dispatchAction(pass, 0);
    try {
      const reading = await retryRead.promise;
      expect(mutate).toHaveBeenCalledOnce();
      const receipt = forwardReceipt(await mutate.mock.results[0].value);
      expect(receipt.pair?.kind).toBe("failed");
      expect(reading.localPosition).toEqual(receipt.after);
      expect(trusted().state.waiting_for.type).toBe("BetweenGamesSideboard");
      expect(useGameStore.getState().waitingFor?.type).toBe("Priority");
      const reveal = vi.spyOn(adapter, "setDebugHandReveal");
      renderHook(() => useDebugHandReveal(true));
      await waitFor(() => expect(useGameStore.getState().lastCommittedSeq).toBeGreaterThan(reading.seq));
      expect(reveal).toHaveBeenCalledExactlyOnceWith(true);
      expect(useGameStore.getState().localPosition).toEqual(receipt.after);
      await pendingDispatch;
      expectReceiptSidecars(receipt);
      expect(await rawLocalSave(gameId)).toEqual(raw);
      expect(capture).not.toHaveBeenCalled();
      expect(writes).toEqual([]);

      if (result === "later-position") {
        const later = await submitLocalMutation(binding, { kind: "action", actor: 0, action: sideboard });
        expect(later).toMatchObject({
          kind: "completed", after: { installation: receipt.after?.installation }, outcome: { status: "applied" },
        });
        expect(binding.position?.position).not.toBe(receipt.after?.position);
        releaseRetry.resolve();
        await waitFor(() => expect(binding.readingForward).toBe(false));
        expect(capture).not.toHaveBeenCalled();
        expect(writes).toEqual([]);
        expect(await rawLocalSave(gameId)).toEqual(raw);
        expectReceiptSidecars(receipt);
        return;
      }

      releaseRetry.resolve();
      if (result === "storage-failure") {
        await waitFor(() => expect(notifications).toHaveBeenCalledExactlyOnceWith({
          title: i18n.t("game:gameProvider.toasts.localSaveFailed"), description: "",
        }));
        expect(writes).toHaveLength(1);
        expect(await rawLocalSave(gameId)).toEqual(raw);
        expect(useGameStore.getState().gameState).toMatchObject({
          game_number: 2, match_score: { p0_wins: 1 }, waiting_for: { type: "BetweenGamesSideboard" },
        });
      } else {
        await waitFor(() => expect(writes).toHaveLength(2));
        expect(writes[1]).toMatchObject({ key: GAME_CHECKPOINTS_PREFIX + gameId, value: [] });
        expect(writes[1].transaction).toBe(writes[0].transaction);
        await waitFor(async () => {
          expect(await rawLocalSave(gameId)).toEqual({ game: writes[0].value, ring: [] });
        });
        expect(notifications).not.toHaveBeenCalled();
      }
      expect(capture).toHaveBeenCalledExactlyOnceWith(receipt.after?.position);
      await expect(capture.mock.results[0].value).resolves.toMatchObject({
        kind: "captured", context: receipt.after, state: writes[0].value,
      });
      expect(writes[0].key).toBe(GAME_KEY_PREFIX + gameId);
      expect(mutate).toHaveBeenCalledOnce();
      expectReceiptSidecars(receipt);
      if (result === "save") await expectSideboard(gameId);
    } finally {
      releaseRetry.resolve();
    }
  },
  30_000,
);

const endStop = { phase: "End", scope: "AllTurns" } as const;

it.each(["fresh", "resumed"] as const)(
  "a hook mounted before %s publication delivers phase stops to the local engine",
  async (route) => {
    useGameStore.setState({ gameMode: "local" });
    usePreferencesStore.setState({ phaseStops: [endStop] });
    usePreferencesStore.setState({ priorityPassingMode: "Standard" });
    const mutation = vi.spyOn(adapter, "mutateLocal");
    renderHook(() => useGameplayPreferencesSync());
    if (route === "fresh") {
      const deck = { main_deck: Array<string>(60).fill("Forest"), sideboard: ["Island"], commander: [] };
      await expect(useGameStore.getState().initGame(
        "bo3-preferences-fresh", adapter, { player: deck, opponent: deck, ai_decks: [] },
        undefined, 2, { match_type: "Bo3" }, 0,
      )).resolves.toBe("installed");
    } else {
      startMatch();
      const saved = trusted();
      expect(saved.state.phase_stops?.[0]).not.toEqual([endStop]);
      await expect(useGameStore.getState().resumeGame("bo3-preferences-resume", adapter, saved)).resolves.toBe("installed");
    }
    await waitFor(() => expect(trusted().state.phase_stops?.[0]).toEqual([endStop]));
    await waitFor(() => expect(isDispatchIdle()).toBe(true));
    const stopCall = mutation.mock.calls.findIndex(([{ command }]) =>
      command.kind === "action" && command.action.type === "SetPhaseStops",
    );
    expect(stopCall).toBeGreaterThanOrEqual(0);
    const binding = getLocalGameBinding()!;
    await expect(mutation.mock.results[stopCall].value).resolves.toMatchObject({
      kind: "completed", after: { installation: binding.installation }, outcome: { status: "applied" },
    });
  },
  30_000,
);

it.each(["undo", "debug"] as const)(
  "declines a replacement while the real %s holds its coherent pair and admits a later retry",
  async (origin) => {
    startMatch();
    apply(0, pass);
    const replacement = trusted();
    const forest = startAtMainWithForest();
    await seed(`bo3-import-during-${origin}`, trusted());
    await dispatchAction(await manaAction(forest), 0);
    const before = useGameStore.getState();
    const binding = getLocalGameBinding()!;
    const checkpoint = before.stateHistory.at(-1);
    if (!checkpoint) throw new Error("Expected a real playable checkpoint");
    expect(before.waitingFor).toEqual({ type: "Priority", data: { player: 0 } });
    expect(trusted().state.objects[forest].tapped).toBe(true);

    const restored = defer<EngineSnapshot>();
    const releasePair = defer<void>();
    const read = adapter.getSnapshot.bind(adapter);
    vi.spyOn(adapter, "getSnapshot").mockImplementationOnce(async () => {
      const snapshot = await read();
      restored.resolve(snapshot);
      await releasePair.promise;
      return snapshot;
    });
    const restore = vi.spyOn(adapter, "restoreState");
    const mutate = vi.spyOn(adapter, "mutateLocal");
    const importReplacement = () => origin === "debug"
      ? restoreGameState(replacement, { source: "external" })
      : restoreGameState(replacement.state);
    const rewinding = origin === "debug"
      ? restoreGameState(checkpoint, { preserveCheckpoints: true })
      : undoLastAction();
    try {
      const rewound = await restored.promise;
      expect(rewound.state.waiting_for).toEqual({ type: "Priority", data: { player: 0 } });
      expect(rewound.localPosition?.installation).toBe(binding.installation);
      expect(rewound.localPosition?.position).not.toBe(before.localPosition?.position);
      expect(rewound.legalResult.actions).toContainEqual(pass);
      const pending = useGameStore.getState();
      expect(pending.pendingUndoId).not.toBeNull();

      await expect(importReplacement()).resolves.toBe(i18n.t("game:gameProvider.resumeReset.restoreFailed", {
        error: i18n.t("common:help.prompt.starting"),
      }));
      expect(restore).not.toHaveBeenCalled();
      expect(useGameStore.getState()).toBe(pending);
      expect(getLocalGameBinding()).toBe(binding);
      expect((await read()).localPosition).toEqual(rewound.localPosition);

      releasePair.resolve();
      await rewinding;
      expect(useGameStore.getState()).toMatchObject({
        gameState: rewound.state, legalActions: rewound.legalResult.actions, localPosition: rewound.localPosition,
        gameSessionGeneration: before.gameSessionGeneration, rewindCount: before.rewindCount + 1, pendingUndoId: null,
      });
      const owner = getLocalGameBinding()!;
      expect(owner).not.toBe(binding);
      expect(owner.position).toEqual(rewound.localPosition);
      await dispatchAction(pass, 0);
      expect(mutate).toHaveBeenCalledOnce();
      await expect(mutate.mock.results[0].value).resolves.toMatchObject({
        kind: "completed", after: { installation: owner.installation }, outcome: { status: "applied" },
      });
      await expect(importReplacement()).resolves.toBeNull();
      expect(restore).toHaveBeenCalledOnce();
      expect(getLocalGameBinding()?.installation).not.toBe(owner.installation);
      expect(useGameStore.getState().waitingFor).toEqual(replacement.state.waiting_for);
      expect(useGameStore.getState().pendingUndoId).toBeNull();
    } finally {
      releasePair.resolve();
      await Promise.allSettled([rewinding]);
    }
  },
  30_000,
);

it.each(["undo", "debug"] as const)(
  "sends Full Control after the real %s pair commits and the local input fence clears",
  async (origin) => {
    const forest = startAtMainWithForest();
    await seed(`bo3-preferences-rewind-${origin}`, trusted());
    usePreferencesStore.setState({ phaseStops: [endStop], priorityPassingMode: "Standard" });
    usePreferencesStore.setState({ priorityPassingMode: "Standard" });
    renderHook(() => useGameplayPreferencesSync());
    await waitFor(() => expect(trusted().state.phase_stops?.[0]).toEqual([endStop]));
    await waitFor(() => expect(isDispatchIdle()).toBe(true));
    await dispatchAction(await manaAction(forest), 0);
    const before = useGameStore.getState();
    const checkpoint = before.stateHistory.at(-1);
    if (!checkpoint) throw new Error("Expected the real tap to have captured its pre-action state");
    expect(persistedGameStateView(checkpoint.state).priority_passing_modes?.[0]).not.toBe("FullControl");
    expect(before.waitingFor).toEqual({ type: "Priority", data: { player: 0 } });
    act(() => usePreferencesStore.setState({ priorityPassingMode: "FullControl" }));
    await waitFor(() => expect(trusted().state.priority_passing_modes?.[0]).toBe("FullControl"));
    await waitFor(() => expect(isDispatchIdle()).toBe(true));

    const restored = defer<EngineSnapshot>();
    const releasePair = defer<void>();
    const getSnapshot = adapter.getSnapshot.bind(adapter);
    vi.spyOn(adapter, "getSnapshot").mockImplementationOnce(async () => {
      const snapshot = await getSnapshot();
      restored.resolve(snapshot);
      await releasePair.promise;
      return snapshot;
    });
    const mutation = vi.spyOn(adapter, "mutateLocal");
    const rewinding = origin === "debug"
      ? restoreGameState(checkpoint, { preserveCheckpoints: true })
      : undoLastAction();
    try {
      const read = await restored.promise;
      expect(read.state.waiting_for).toEqual({ type: "Priority", data: { player: 0 } });
      // The restore keeps the live preference: the engine already holds Full Control
      // before the snapshot is published, and the checkpoint's older mode does not return.
      expect(trusted().state.priority_passing_modes?.[0]).toBe("FullControl");
      expect(get_legal_actions_for_viewer_js(0).actions).toContainEqual(pass);
      expect(useGameStore.getState().rewindCount).toBe(before.rewindCount);
      expect(useGameStore.getState().pendingUndoId).not.toBeNull();
      await dispatchAction(pass, 0);
      expect(mutation).not.toHaveBeenCalled();
      expect(trusted().state.waiting_for).toEqual({ type: "Priority", data: { player: 0 } });

      const publications: { owned: boolean; fenced: boolean; waiting: string | undefined }[] = [];
      const unsubscribe = useGameStore.subscribe((state) => {
        if (state.rewindCount !== before.rewindCount + 1) return;
        publications.push({
          owned: !!getLocalGameBinding(), fenced: state.pendingUndoId !== null, waiting: state.waitingFor?.type,
        });
      });
      try {
        releasePair.resolve();
        await rewinding;
        expect(publications[0]).toEqual({ owned: true, fenced: true, waiting: "Priority" });
      } finally {
        unsubscribe();
      }
      expect(useGameStore.getState().pendingUndoId).toBeNull();
      await waitFor(() => expect(trusted().state.priority_passing_modes?.[0]).toBe("FullControl"));
      await waitFor(() => expect(isDispatchIdle()).toBe(true));
      const modeCall = mutation.mock.calls.findIndex(([{ command }]) => command.kind === "action"
        && command.action.type === "SetPriorityPassingMode" && command.action.data.mode === "FullControl");
      expect(modeCall).toBeGreaterThanOrEqual(0);
      const binding = getLocalGameBinding()!;
      expect(binding.rewindCount).toBe(before.rewindCount + 1);
      await expect(mutation.mock.results[modeCall].value).resolves.toMatchObject({
        kind: "completed", after: { installation: binding.installation }, outcome: { status: "applied" },
      });
    } finally {
      releasePair.resolve();
      act(() => usePreferencesStore.setState({ priorityPassingMode: "Standard" }));
      await rewinding;
      await waitFor(() => expect(isDispatchIdle()).toBe(true));
    }
  },
  30_000,
);

it("retries a held WASM refusal on the next notification without caching it", async () => {
  startMatch();
  await seed("bo3-preferences-unapplied", trusted());
  usePreferencesStore.setState({ phaseStops: [], priorityPassingMode: "Standard" });
  usePreferencesStore.setState({ priorityPassingMode: "Standard" });
  renderHook(() => useGameplayPreferencesSync());
  await waitFor(() => expect(isDispatchIdle()).toBe(true));
  const realMutate = adapter.mutateLocal.bind(adapter);
  const refused = defer<LocalMutationResult>();
  const deliver = defer<void>();
  const refresh = defer<EngineSnapshot>();
  const releaseRefresh = defer<void>();
  const read = adapter.getSnapshot.bind(adapter);
  vi.spyOn(adapter, "getSnapshot").mockImplementationOnce(async () => {
    const snapshot = await read();
    refresh.resolve(snapshot);
    await releaseRefresh.promise;
    return snapshot;
  });
  const mutation = vi.spyOn(adapter, "mutateLocal").mockImplementationOnce(async (request, admission) => {
    const result = await realMutate({ ...request, expectedPosition: "prior preference position" }, admission);
    refused.resolve(result);
    await deliver.promise;
    return result;
  });
  try {
    act(() => usePreferencesStore.setState({ priorityPassingMode: "FullControl" }));
    expect(await refused.promise).toMatchObject({ kind: "notApplied", disposition: "stale" });
    expect(trusted().state.priority_passing_modes?.[0]).not.toBe("FullControl");
    deliver.resolve();
    const snapshot = await refresh.promise;
    expect(mutation).toHaveBeenCalledOnce();
    expect(snapshot.state.priority_passing_modes?.[0]).not.toBe("FullControl");
    expect(useGameStore.getState().lastCommittedSeq).toBeLessThan(snapshot.seq);
    releaseRefresh.resolve();
    await waitFor(() => expect(trusted().state.priority_passing_modes?.[0]).toBe("FullControl"));
    expect(mutation).toHaveBeenCalledTimes(2);
    await expect(mutation.mock.results[1].value).resolves.toMatchObject({
      kind: "completed", outcome: { status: "applied" },
    });
  } finally {
    deliver.resolve();
    releaseRefresh.resolve();
    act(() => usePreferencesStore.setState({ priorityPassingMode: "Standard" }));
    await waitFor(() => expect(isDispatchIdle()).toBe(true));
  }
}, 30_000);
