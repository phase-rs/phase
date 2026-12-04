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
import { formatMetadata } from "../../data/formatRegistry";
import { WasmAdapter } from "../../adapter/wasm-adapter";
import { AdapterErrorCode, persistedGameStateView } from "../../adapter/types";
import type { ActionResult, GameAction, GameState, LocalMutationResult, LocalResumeInstall, TrustedGameStateEnvelope } from "../../adapter/types";
import { ContestOverlay } from "../../components/contest/ContestOverlay";
import { BetweenGamesSideboardModal } from "../../components/multiplayer/BetweenGamesSideboardModal";
import { useDebugHandReveal } from "../../hooks/useDebugHandReveal";
import { useKeyboardShortcuts } from "../../hooks/useKeyboardShortcuts";
import { waitingPlayer } from "../../hooks/usePlayerId";
import { loadGameStrict } from "../../services/gamePersistence";
import i18n from "../../i18n";
import { useAppNotificationStore } from "../../stores/appToastStore";
import { GAME_KEY_PREFIX } from "../../constants/storage";
import { useContestStore } from "../../stores/contestStore";
import { getLocalGameBinding, submitLocalMutation, useGameStore } from "../../stores/gameStore";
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
  const names = ["forest", "island", "mountain", "lightning bolt", "eye to eye", "memnite"];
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
  const scope = useGameStore.getState().localPosition?.scope;
  if (!scope) throw new Error("Expected a playable local checkpoint scope");
  useGameStore.setState({
    stateHistory: [{ state: checkpoint, scope, logSeq: 0 }],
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
  const inFlight = dispatchAction(pass, 0);
  await reached.promise;
  expect(held).toHaveBeenCalledWith(expect.objectContaining({
    command: { kind: "action", action: pass, actor: 0 },
  }), expect.anything());
  expect(trusted().state.match_score?.p0_wins).toBe(1);
  expect(trusted().state.waiting_for.type).toBe("BetweenGamesSideboard");
  expect(useGameStore.getState().gameState?.game_number ?? 1).toBe(1);
  const saved = await loadGameStrict(gameId);
  expect(saved && (persistedGameStateView(saved).game_number ?? 1)).toBe(1);
  return async () => { release.resolve(); await inFlight; };
}

it("retires finished-game history before Z can rewind, then undoes a real game-two pass", async () => {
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
  await act(async () => { await useGameStore.getState().dispatch(pass); });
  expect(trusted().state.waiting_for).toMatchObject({ type: "Priority", data: { player: 1 } });
  await act(async () => { await undoLastAction(); });
  expect(restore).toHaveBeenCalledWith(expect.objectContaining({ state: expect.anything(), scope: expect.any(String) }));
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
  const restore = vi.spyOn(adapter, "undoToCheckpoint");
  const scope = useGameStore.getState().localPosition?.scope;
  if (!scope) throw new Error("Expected rendered game-one scope");
  await act(async () => {
    if (origin === "debug") await restoreGameState({ state: beforeLoss, scope }, { preserveCheckpoints: true });
    else await undoLastAction();
  });
  expect(restore).toHaveBeenCalledWith(expect.objectContaining({ state: beforeLoss, scope }));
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
    await dispatchAction(pass, actor);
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
    if (request.command.kind === "action") {
      preferenceReady.resolve(result);
      await release.promise;
    } else if (request.command.kind === "contest") ticks.push(result);
    return result;
  });
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "performance"] });
  render(createElement(ContestOverlay));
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
  release.resolve();
  await pendingPreference;
  expect(capture).not.toHaveBeenCalled();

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
