import "fake-indexeddb/auto";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { act as reactAct, cleanup, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { afterAll, afterEach, beforeAll, expect, it, vi } from "vitest";
import init, {
  clear_game_state,
  clear_replay_playback,
  export_game_state_json,
  export_replay_log,
  has_replay_recording,
  initialize_game,
  load_replay_for_playback,
  replay_seek_js,
  submit_action,
} from "@wasm/engine";

import { WasmAdapter } from "../../adapter/wasm-adapter";
import type {
  GameAction,
  GameState,
  LocalMutationResult,
  LoopDetectionMode,
  TrustedGameStateEnvelope,
  PersistedGameState,
} from "../../adapter/types";
import { AdapterErrorCode, persistedGameStateView } from "../../adapter/types";
import { UndoButton } from "../../components/board/UndoButton";
import { formatMetadata } from "../../data/formatRegistry";
import { loadGameStrict } from "../../services/gamePersistence";
import { bindLocalGame, claimLocalInstallation, getLocalGameBinding, useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { selectPriorityMode, useEffectivePriorityPassingMode } from "../../stores/effectivePriorityPassingMode";
import { useGameplayPreferencesSync } from "../../hooks/useGameplayPreferencesSync";
import { useMultiplayerDraftStore } from "../../stores/multiplayerDraftStore";
import { readIntegrationCards } from "../../test/helpers/integrationCards";
import i18n from "../../i18n";
import {
  abandonPendingDispatches,
  dispatchAction,
  dispatchActionWithOutcome,
  dispatchAiActionProposal,
  isDispatchIdle,
  restoreGameState,
} from "../dispatch";
import { attemptStateRehydrate } from "../engineRecovery";

/**
 * The draft-match resume test hosts a pod and its match with no network: the pod
 * and the room are stand-ins, and the match adapter is this file's real engine.
 */
const draftMatch = vi.hoisted(() => ({
  adapter: null as unknown,
  podEvents: null as ((event: unknown) => void) | null,
}));
vi.mock("../../adapter/p2p-adapter", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../adapter/p2p-adapter")>()),
  P2PHostAdapter: vi.fn(function () { return draftMatch.adapter; }),
}));
vi.mock("../../network/connection", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../network/connection")>()),
  hostRoom: vi.fn(async () => ({
    roomCode: "MATCH", peer: { id: "host" }, onGuestConnected: vi.fn(), destroy: vi.fn(),
  })),
}));
vi.mock("../../adapter/draftPodHostAdapter", () => ({
  UnreadableSavedDraftError: class UnreadableSavedDraftError extends Error {},
  DraftPodHostAdapter: vi.fn(function () {
    return {
      onEvent: (handler: (event: unknown) => void) => { draftMatch.podEvents = handler; return () => {}; },
      initialize: async (
        config: { preferredRoomCode?: string },
        installation: {
          enter(): Promise<() => void>;
          isPreparingCurrent(): boolean;
          prepare(pub: { roomCode: string; status: string; view: null; workspaceState: null }): {
            locator: null;
            commit(): () => void;
          };
          isPublishedCurrent(locator: null): boolean;
        },
      ) => {
        const release = await installation.enter();
        try {
          if (!installation.isPreparingCurrent()) throw new Error("superseded");
          const prepared = installation.prepare({
            roomCode: config.preferredRoomCode ?? "MATCH",
            status: "lobby",
            view: null,
            workspaceState: null,
          });
          if (!installation.isPublishedCurrent(prepared.locator)) throw new Error("superseded");
          prepared.commit()();
        } finally {
          release();
        }
      },
      dispose: async () => {},
      updateWorkspace: async () => {},
      roomCode: null,
    };
  }),
}));
vi.mock("../../services/deckSubmission", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../services/deckSubmission")>()),
  submitDeckList: vi.fn(async (deck: unknown) => deck),
}));
vi.mock("../controllers/gameLoopController", () => ({
  createGameLoopController: () => ({ start: vi.fn(), stop: vi.fn(), dispose: vi.fn() }),
}));

/**
 * Ordinary Undo against the real engine, through the store, the dispatch
 * pipeline and the `WasmAdapter`. The adapter runs its main-thread fallback
 * (happy-dom has no module Worker): the same `undo_to_checkpoint` and
 * `submit_action` exports the worker calls, in the same call order.
 */

const AI_SEAT = 1;
/** A 40-card Limited deck: every card a Lightning Bolt or a Mountain. */
const DECK = [...Array<string>(20).fill("Lightning Bolt"), ...Array<string>(20).fill("Mountain")];

let adapter: WasmAdapter;

beforeAll(async () => {
  const bytes = await readFile(resolve(__dirname, "../../wasm/engine_wasm_bg.wasm"));
  await init({ module_or_path: await WebAssembly.compile(bytes) });
  const faces = await readIntegrationCards();
  const names = ["lightning bolt", "mountain", "spike feeder", "archangel of thune"];
  const cards = JSON.stringify(Object.fromEntries(names.map((name) => [name, faces[name]])));
  vi.stubGlobal("Worker", undefined);
  vi.stubGlobal("fetch", async () => new Response(cards));
  adapter = new WasmAdapter();
  await adapter.initialize();
  await adapter.warmCardDatabase();
}, 300_000);

afterEach(() => {
  cleanup();
  abandonPendingDispatches();
  // `reset` disposes the store's adapter, which every test here shares.
  useGameStore.setState({ adapter: null });
  useGameStore.getState().reset();
  vi.restoreAllMocks();
  vi.useRealTimers();
  clear_replay_playback();
});

afterAll(() => {
  adapter?.dispose();
  clear_game_state();
  vi.unstubAllGlobals();
});

function act(action: GameAction, actor: number) {
  expect(submit_action(actor, action).status, action.type).toBe("applied");
}

/** The engine's installed game, whatever the store presents. */
function engine(): GameState {
  return (JSON.parse(export_game_state_json()) as { state: GameState }).state;
}

function cardInHand(state: GameState, name: string): number | undefined {
  return state.players[0].hand.find((id) => state.objects[id].name === name);
}

/**
 * A Limited duel at 3 life, P0 on the play holding Lightning Bolt with a
 * Mountain played, at P0's priority in its first main phase with the stack
 * empty. Returns the Bolt.
 *
 * Setup calls `submit_action`, the export the adapter's `submitAction` calls
 * too, and never a Debug action, so the replay recording `initialize_game`
 * starts records every move of the game.
 *
 * `loopDetection` opts the match into the live combo detector (CR 733.2a), which
 * a real loop offer needs.
 */
function startAtFirstMain(loopDetection?: LoopDetectionMode): number {
  const config = { ...formatMetadata("Limited")!.default_config, starting_life: 3 };
  const matchConfig = loopDetection ? { match_type: "Bo1", loop_detection: loopDetection } : null;
  let state: GameState | undefined;
  for (let seed = 1; seed <= 50; seed += 1) {
    const result = initialize_game(
      { player: { main_deck: DECK }, opponent: { main_deck: DECK } },
      seed,
      config,
      matchConfig,
      2,
      0,
    ) as { error?: boolean; reasons?: string[] };
    expect(result.error, result.reasons?.join("; ")).toBeFalsy();
    const dealt = engine();
    if (cardInHand(dealt, "Lightning Bolt") !== undefined && cardInHand(dealt, "Mountain") !== undefined) {
      state = dealt;
      break;
    }
  }
  if (!state) throw new Error("No seed in 1..=50 dealt P0 a Lightning Bolt and a Mountain");

  while (state.waiting_for.type === "MulliganDecision") {
    act({ type: "MulliganDecision", data: { choice: { type: "Keep" } } }, state.waiting_for.data.pending[0].player);
    state = engine();
  }
  for (let passes = 0; ; passes += 1) {
    const { waiting_for: waitingFor } = state;
    if (waitingFor.type !== "Priority") throw new Error(`Expected priority, got ${waitingFor.type}`);
    if (waitingFor.data.player === 0 && state.phase === "PreCombatMain" && state.stack.length === 0) break;
    expect(passes, "passes to P0's first main phase").toBeLessThan(8);
    act({ type: "PassPriority" }, waitingFor.data.player);
    state = engine();
  }

  const mountain = cardInHand(state, "Mountain")!;
  act({ type: "PlayLand", data: { object_id: mountain, card_id: state.objects[mountain].card_id } }, 0);
  return cardInHand(state, "Lightning Bolt")!;
}

/** A debug-created permanent, entered through the real ETB pipeline. */
function createPermanent(name: string, owner: number): number {
  const before = new Set(engine().battlefield);
  act({ type: "Debug", data: { type: "CreateCard", data: {
    card_name: name,
    owner,
    zone: "Battlefield",
    run_etb: true,
    nonlegendary: false,
    creation_kind: "Card",
    count: 1,
  } } }, 0);
  const created = engine().battlefield.filter((id) => !before.has(id));
  expect(created, `${name} enters`).toHaveLength(1);
  expect(engine().objects[created[0]].name).toBe(name);
  return created[0];
}

/**
 * Spike Feeder and Archangel of Thune, the board the maintainer named: each
 * repetition removes a +1/+1 counter for 2 life and the Archangel's trigger puts
 * it back. Returns the Feeder.
 */
function createSpikeFeederBoard(owner: number): number {
  const feeder = createPermanent("Spike Feeder", owner);
  createPermanent("Archangel of Thune", owner);
  expect(engine().objects[feeder].counters.P1P1).toBe(2);
  return feeder;
}

/**
 * Drives the Feeder's own life-gain ability until the engine's CR 733.2a detector
 * offers the loop to its controller, as `loop_shortcut_representable_count.rs` does.
 */
function driveSpikeFeederLoop(feeder: number, controller: number): void {
  const opened = engine();
  // "Remove a +1/+1 counter from this creature: You gain 2 life." — the index is
  // the position in the object's serialized abilities.
  const ability = opened.objects[feeder].abilities.findIndex((candidate) =>
    candidate.effect?.type === "GainLife" && candidate.cost?.type === "RemoveCounter");
  expect(ability).toBeGreaterThanOrEqual(0);
  for (let activation = 0; activation < 6; activation += 1) {
    const window = engine().waiting_for;
    if (window.type === "Priority" && window.data.player !== controller) {
      act({ type: "PassPriority" }, window.data.player);
    }
    act({
      type: "ActivateAbility",
      data: { source_id: feeder, ability_index: ability, payment_mode: { type: "Auto" } },
    }, controller);
    for (let pass = 0; pass < 20; pass += 1) {
      const current = engine();
      if (current.waiting_for.type === "LoopShortcut") return;
      if (current.waiting_for.type !== "Priority") {
        throw new Error(`unexpected prompt while driving the loop: ${current.waiting_for.type}`);
      }
      if (current.stack.length === 0) break;
      act({ type: "PassPriority" }, current.waiting_for.data.player);
    }
  }
  throw new Error(`the Spike Feeder loop was never offered: ${JSON.stringify(engine().waiting_for)}`);
}

/**
 * Present the installed game in a solo AI game's store, then pass P0's
 * priority through the dispatch pipeline, which checkpoints that pass: P1
 * holds priority with one checkpoint on the undo ring.
 */
async function present(): Promise<void> {
  vi.useFakeTimers();
  // A real animation window, which is where an in-flight play waits.
  usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
  abandonPendingDispatches();
  claimLocalInstallation(adapter);
  useGameStore.setState({ adapter, gameMode: "ai", aiSeatIds: [AI_SEAT] });
  const snapshot = await adapter.getSnapshot();
  useGameStore.getState().commitEngineSnapshot(snapshot);
  expect(bindLocalGame(adapter, snapshot.localPosition)).toBeDefined();

  const pass = dispatchAction({ type: "PassPriority" }, 0);
  await vi.advanceTimersByTimeAsync(30_000);
  await pass;
  expect(useGameStore.getState().stateHistory).toHaveLength(1);
  expect(engine().waiting_for).toEqual({ type: "Priority", data: { player: AI_SEAT } });
}

it.each(["undo", "debug"] as const)("preserves the game ended by a lethal Bolt during a %s rewind attempt", async (origin) => {
  const bolt = startAtFirstMain();
  await present();

  // P1's pass on the empty stack moves the turn on; P0 holds priority again.
  act({ type: "PassPriority" }, AI_SEAT);
  const before = engine();
  expect(before.waiting_for).toEqual({ type: "Priority", data: { player: 0 } });
  expect(before.stack).toHaveLength(0);
  expect(before.turn_number).toBe(1);

  // Lightning Bolt: "Lightning Bolt deals 3 damage to any target." P0 aims it at P1.
  act({ type: "CastSpell", data: { object_id: bolt, card_id: before.objects[bolt].card_id, targets: [] } }, 0);
  while (engine().waiting_for.type === "TargetSelection") {
    act({ type: "ChooseTarget", data: { target: { Player: AI_SEAT } } }, 0);
  }
  expect(engine().stack).toHaveLength(1);
  act({ type: "PassPriority" }, 0);
  useGameStore.getState().commitEngineSnapshot(await adapter.getSnapshot());

  const undo = vi.spyOn(adapter, "undoToCheckpoint");
  // P1's pass resolves the Bolt. CR 120.3a: its 3 damage takes P1 from 3 life
  // to 0. CR 704.5a: P1 loses the game. CR 104.2a: P0, the only player left,
  // wins.
  // The AI seat's pass goes through the production AI path: the engine issues
  // the proposal and the dispatcher submits it. A human pass needs the bound
  // offer a viewer-scoped snapshot carries; this proof's snapshot is P0's.
  const proposal = await adapter.getAiActionProposal("Medium", AI_SEAT);
  expect(proposal).toMatchObject({ actor: AI_SEAT, action: { type: "PassPriority" } });
  const lethal = dispatchAiActionProposal(proposal!);
  await vi.advanceTimersByTimeAsync(0);

  // The engine has ended the game while the store still presents the board
  // before it: the damage is animating and the Undo button is there to press.
  expect(engine().waiting_for).toEqual({ type: "GameOver", data: { winner: 0 } });
  expect(engine().players[AI_SEAT].life).toBe(0);
  expect(useGameStore.getState().waitingFor).toEqual({ type: "Priority", data: { player: AI_SEAT } });
  expect(isDispatchIdle()).toBe(false);
  expect(useGameStore.getState().stateHistory).toHaveLength(1);

  const rewindCount = useGameStore.getState().rewindCount;
  const ring = useGameStore.getState().stateHistory;
  if (origin === "undo") {
    render(<UndoButton />);
    fireEvent.click(screen.getByRole("button", { name: /undo/i }));
    await vi.advanceTimersByTimeAsync(0);
  } else {
    const language = i18n.language;
    await i18n.changeLanguage("de");
    try {
      const checkpoint = ring[ring.length - 1];
      await expect(restoreGameState(checkpoint, { preserveCheckpoints: true }))
        .resolves.toBe("Dieser Speicherpunkt geh\u00f6rt nicht zum aktuellen Spiel.");
    } finally {
      await i18n.changeLanguage(language);
    }
  }
  expect(undo).toHaveBeenCalledOnce();
  await expect(undo.mock.results[0].value).resolves.toEqual({ status: "gameEnded" });
  expect(useGameStore.getState().stateHistory).toBe(ring);
  expect(useGameStore.getState().rewindCount).toBe(rewindCount);

  // The engine kept the ended game, so the pass that ended it commits.
  await vi.advanceTimersByTimeAsync(30_000);
  await lethal;
  expect(isDispatchIdle()).toBe(true);
  const store = useGameStore.getState();
  expect(store.waitingFor).toEqual({ type: "GameOver", data: { winner: 0 } });
  expect(store.stateHistory).toHaveLength(0);
  expect(store.pendingUndoId).toBeNull();
  expect(store.eventHistory.filter((event) => event.type === "GameOver")).toHaveLength(1);
  expect(store.logHistory.length).toBeGreaterThan(0);

  // The recording still holds the game, its last action the pass that ended it.
  expect(has_replay_recording()).toBe(true);
  const json = export_replay_log();
  const log = JSON.parse(json) as { actions: { actor: number; action: GameAction }[] };
  expect(log.actions.at(-1)).toMatchObject({ actor: AI_SEAT, action: { type: "PassPriority" } });
  const recorded = load_replay_for_playback(json);
  expect(recorded).toBe(log.actions.length);
  const ended = (replay_seek_js(recorded) as { state: GameState }).state;
  expect(ended.waiting_for).toEqual({ type: "GameOver", data: { winner: 0 } });
  const beforeLethal = (replay_seek_js(recorded - 1) as { state: GameState }).state;
  expect(beforeLethal.waiting_for).toEqual({ type: "Priority", data: { player: AI_SEAT } });
  expect(beforeLethal.stack).toHaveLength(1);
}, 60_000);

it("types the engine's refusal of an earlier version's save, and no other restore failure", async () => {
  startAtFirstMain();
  const installed = export_game_state_json();
  const older = JSON.parse(installed) as TrustedGameStateEnvelope;
  // Earlier versions saved one total for the previous turn, without saying who cast the spells.
  Object.assign(older.state, { spells_cast_last_turn: 1 });
  await expect(adapter.restoreState(older)).rejects.toMatchObject({
    code: AdapterErrorCode.RESTORE_INCOMPATIBLE,
    message: expect.stringContaining("restore a save taken after a turn in which no spell was cast"),
  });

  const damaged = JSON.parse(installed) as TrustedGameStateEnvelope;
  Object.assign(damaged.state, { phase: "NoSuchPhase" });
  await expect(adapter.restoreState(damaged)).rejects.toEqual(expect.stringContaining("NoSuchPhase"));
  expect(export_game_state_json()).toBe(installed);
}, 60_000);

it("restores the checkpoint of a game in progress", async () => {
  startAtFirstMain();
  await present();
  const checkpoint = persistedGameStateView(useGameStore.getState().stateHistory[0].state);
  expect(engine().waiting_for).toEqual({ type: "Priority", data: { player: AI_SEAT } });

  const undo = vi.spyOn(adapter, "undoToCheckpoint");
  render(<UndoButton />);
  fireEvent.click(screen.getByRole("button", { name: /undo/i }));
  await vi.advanceTimersByTimeAsync(30_000);
  expect(undo).toHaveBeenCalledOnce();
  await expect(undo.mock.results[0].value).resolves.toEqual({ status: "restored" });

  const restored = engine();
  expect(restored.waiting_for).toEqual(checkpoint.waiting_for);
  expect(restored.phase).toBe(checkpoint.phase);
  expect(restored.turn_number).toBe(checkpoint.turn_number);
  expect(restored.battlefield).toEqual(checkpoint.battlefield);
  expect(restored.players[0].hand).toEqual(checkpoint.players[0].hand);
  const store = useGameStore.getState();
  expect(store.waitingFor).toEqual({ type: "Priority", data: { player: 0 } });
  expect(store.stateHistory).toEqual([]);
  expect(has_replay_recording()).toBe(false);
}, 60_000);

function defer<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => { resolve = done; });
  return { promise, resolve };
}

/**
 * The production recovery path, against the real engine: the engine is lost under
 * a one-shot Auto-pass pick, a recovery installs the trusted save, and the pick is
 * not sent again on the restored board. The player may have picked another mode
 * while the recovery ran, and an older Auto-pass the engine then held would
 * outrank the newer pick.
 *
 * The fault being guarded is the recovery path sending the lost pick again, which
 * the unit test of the `replaysAfterRecovery` predicate alone cannot show: it
 * stays green if the path stops calling the predicate.
 */
it("does not send a lost Auto-pass pick again once recovery restored the engine", async () => {
  startAtFirstMain();
  const checkpoint = JSON.parse(export_game_state_json()) as TrustedGameStateEnvelope;
  usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
  useGameStore.setState({ gameMode: "local" });
  await expect(useGameStore.getState().resumeGame("autopass-recovery-pick", adapter, checkpoint)).resolves.toBe("installed");
  const scope = useGameStore.getState().localPosition?.scope;
  if (!scope) throw new Error("Expected a playable local checkpoint scope");
  useGameStore.setState({
    stateHistory: [{ state: checkpoint, scope, logSeq: 0 }],
    turnCheckpoints: [{ state: checkpoint, scope }],
  });
  await waitFor(async () => {
    expect(await loadGameStrict("autopass-recovery-pick")).toMatchObject({
      state: { waiting_for: checkpoint.state.waiting_for },
    });
  });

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
  // The pick names the boundary of the board it was made on, read before the engine is lost.
  const boundary = engine().players[0].auto_pass_boundary ?? 0;
  clear_game_state();
  const first = dispatchActionWithOutcome({ type: "SetPriorityPassingMode", data: { mode: "AutoPass", boundary } }, 0);
  try {
    expect(await heldLoss.promise).toMatchObject({ kind: "notApplied", disposition: "lost" });
    const installing = attemptStateRehydrate(binding);
    await entered.promise;
    releaseLoss.resolve();
    releaseInstall.resolve();
    expect((await installing).kind).toBe("installed");
    await first;
    await waitFor(() => expect(isDispatchIdle()).toBe(true));
    // The pick went to the engine once, and not again on the restored board.
    expect(mutate).toHaveBeenCalledOnce();
    expect(engine().priority_passing_modes?.[0]).not.toBe("AutoPass");
  } finally {
    releaseLoss.resolve();
    releaseInstall.resolve();
    await first;
  }
}, 60_000);

/**
 * F1 (maintainer review 3): one Normal selection settles the engine and the chip
 * on Normal after a REAL checkpoint recovery. The pick is lost with the engine,
 * the recovery installs a trusted save that still holds the Auto-pass the pick
 * was leaving, and only the preference sync's retry (`remakeUnmetExit`) can make
 * the exit good. Delete that retry and the engine and the chip both stay on
 * Auto-pass.
 */
it("settles one Normal pick on Normal after a real recovery restores the Auto-pass it left", async () => {
  usePreferencesStore.setState({ priorityPassingMode: "Standard", phaseStops: [] });
  startAtFirstMain();
  // The save holds a live Auto-pass: the recovery gives it back.
  const boundary = engine().players[0].auto_pass_boundary ?? 0;
  act({ type: "SetPriorityPassingMode", data: { mode: "AutoPass", boundary } }, 0);
  const checkpoint = JSON.parse(export_game_state_json()) as TrustedGameStateEnvelope;
  expect(checkpoint.state.priority_passing_modes?.[0]).toBe("AutoPass");
  usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
  useGameStore.setState({ gameMode: "local" });
  await expect(useGameStore.getState().resumeGame("autopass-normal-recovery", adapter, checkpoint)).resolves.toBe("installed");
  const scope = useGameStore.getState().localPosition?.scope;
  if (!scope) throw new Error("Expected a playable local checkpoint scope");
  useGameStore.setState({
    stateHistory: [{ state: checkpoint, scope, logSeq: 0 }],
    turnCheckpoints: [{ state: checkpoint, scope }],
  });
  await waitFor(async () => {
    expect(await loadGameStrict("autopass-normal-recovery")).toMatchObject({
      state: { waiting_for: checkpoint.state.waiting_for },
    });
  });

  // The real hook is what makes the lost exit good, so nothing else sends a mode.
  renderHook(() => useGameplayPreferencesSync());
  const chip = renderHook(() => useEffectivePriorityPassingMode());
  await waitFor(() => expect(isDispatchIdle()).toBe(true));

  const binding = getLocalGameBinding()!;
  const original = adapter.mutateLocal.bind(adapter);
  const heldLoss = defer<LocalMutationResult>();
  const releaseLoss = defer<void>();
  const entered = defer<void>();
  const releaseInstall = defer<void>();
  vi.spyOn(adapter, "mutateLocal").mockImplementationOnce(async (request, admission) => {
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

  // The engine is lost under the one Normal selection the player makes.
  clear_game_state();
  try {
    reactAct(() => selectPriorityMode("Standard"));
    expect(await heldLoss.promise).toMatchObject({ kind: "notApplied", disposition: "lost" });
    const installing = attemptStateRehydrate(binding);
    await entered.promise;
    releaseLoss.resolve();
    releaseInstall.resolve();
    const recovered = await installing;
    if (recovered.kind !== "installed") throw new Error(`Expected an installed recovery, got ${recovered.kind}`);
    // The restored board holds the Auto-pass the pick was leaving.
    expect(recovered.snapshot.state.priority_passing_modes?.[0]).toBe("AutoPass");

    // No second click: the sync makes the exit good once the restored board is live.
    await waitFor(() => expect(engine().priority_passing_modes?.[0]).toBeUndefined());
    await waitFor(() => expect(isDispatchIdle()).toBe(true));
    // The retry's own dispatch publishes the board: engine and chip both read Normal.
    await waitFor(() => expect(chip.result.current).toBe("Standard"));
    expect(useGameStore.getState().gameState?.priority_passing_modes?.[0]).toBeUndefined();
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("Standard");
  } finally {
    releaseLoss.resolve();
    releaseInstall.resolve();
  }
}, 60_000);

/**
 * The same one Normal selection, handed off while the board still looks free; the
 * Feeder/Archangel loop then opens the engine's own CR 733.2a offer before the
 * write reaches it, and the engine takes the write while the offer is open.
 */
it("takes one Normal pick that reaches the engine while the real offer is open", async () => {
  usePreferencesStore.setState({ priorityPassingMode: "Standard", phaseStops: [] });
  startAtFirstMain({ type: "Interactive" });
  const boundary = engine().players[0].auto_pass_boundary ?? 0;
  act({ type: "SetPriorityPassingMode", data: { mode: "AutoPass", boundary } }, 0);
  expect(engine().priority_passing_modes?.[0]).toBe("AutoPass");
  // The loop is the opponent's: a seat on Auto-pass cannot drive one of its own.
  const feeder = createSpikeFeederBoard(1);

  // Present the free board at P0's priority. The wire-authority mode keeps the
  // engine, the dispatch and the hook real; only the transport path differs.
  usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
  abandonPendingDispatches();
  useGameStore.setState({ adapter, gameMode: "native-ai" });
  const presented = await adapter.getSnapshot();
  expect(presented.state.waiting_for).toEqual({ type: "Priority", data: { player: 0 } });
  expect(useGameStore.getState().commitEngineSnapshot(presented)).toBe(true);
  expect(useGameStore.getState().gameState?.priority_passing_modes?.[0]).toBe("AutoPass");

  renderHook(() => useGameplayPreferencesSync());
  await waitFor(() => expect(isDispatchIdle()).toBe(true));
  // The board's Auto-pass is the player's; nothing was sent over it.
  expect(usePreferencesStore.getState().priorityPassingMode).toBe("Standard");

  // The pick hands off while the store still shows the free board: hold it in the
  // adapter, then let the engine open the offer before the write reaches it.
  const original = adapter.submitAction.bind(adapter);
  const entered = defer<void>();
  const release = defer<void>();
  let heldAction: GameAction | undefined;
  let refusal: unknown;
  vi.spyOn(adapter, "submitAction").mockImplementationOnce(async (action, actor) => {
    heldAction = action;
    entered.resolve();
    await release.promise;
    try {
      return await original(action, actor);
    } catch (error) {
      refusal = error;
      throw error;
    }
  });
  const chip = renderHook(() => useEffectivePriorityPassingMode());
  try {
    reactAct(() => selectPriorityMode("Standard"));
    await entered.promise;
    expect(heldAction).toEqual({ type: "SetPriorityPassingMode", data: { mode: "Standard" } });

    driveSpikeFeederLoop(feeder, 1);
    const offer = await adapter.getSnapshot();
    expect(offer.state.waiting_for.type).toBe("LoopShortcut");
    // The client learns the offer is open only after the write was handed off.
    reactAct(() => {
      expect(useGameStore.getState().commitEngineSnapshot(offer)).toBe(true);
    });
  } finally {
    // A held write left suspended would wedge the sync for the tests that follow.
    release.resolve();
  }

  await waitFor(() => expect(isDispatchIdle()).toBe(true));
  expect(useGameStore.getState().priorityModeRequest).toBeNull();
  expect(refusal).toBeUndefined();
  expect(engine().waiting_for.type).toBe("LoopShortcut");
  expect(engine().priority_passing_modes?.[0]).toBeUndefined();
  await waitFor(() => expect(chip.result.current).toBe("Standard"));
}, 60_000);

/**
 * F2 (maintainer review 3): a duel saved on Auto-pass over Full Control and
 * resumed after Normal was chosen elsewhere gives back Full Control at its next
 * turn, and the engine and the chip say so at the first decision after it.
 */
it("resumes a saved Auto-pass with the mode it gives back", async () => {
  usePreferencesStore.setState({ priorityPassingMode: "FullControl", phaseStops: [] });
  startAtFirstMain();
  act({ type: "SetPriorityPassingMode", data: { mode: "FullControl" } }, 0);
  const boundary = engine().players[0].auto_pass_boundary ?? 0;
  act({ type: "SetPriorityPassingMode", data: { mode: "AutoPass", boundary } }, 0);
  const saved = JSON.parse(export_game_state_json()) as PersistedGameState;

  // Another duel: the player chooses Normal there. Then this one is resumed.
  usePreferencesStore.setState({ priorityPassingMode: "Standard", animationSpeedMultiplier: 0 });
  clear_game_state();
  // As above, the wire-authority mode: the other seat is driven on the engine and
  // its board committed directly.
  useGameStore.setState({ gameMode: "native-ai" });
  await useGameStore.getState().resumeGame("autopass-resume", adapter, saved);
  expect(useGameStore.getState().gameState?.priority_passing_modes?.[0]).toBe("AutoPass");
  renderHook(() => useGameplayPreferencesSync());
  const chip = renderHook(() => useEffectivePriorityPassingMode());

  // Play on to the turn that ends the Auto-pass.
  for (let step = 0; step < 200 && engine().priority_passing_modes?.[0] === "AutoPass"; step += 1) {
    const window = engine().waiting_for;
    if (window.type === "Priority") act({ type: "PassPriority" }, window.data.player);
    else if (window.type === "DiscardToHandSize") {
      const cards = window.data.cards.slice(0, window.data.count);
      act({ type: "SelectCards", data: { cards } }, window.data.player);
    } else throw new Error(`unexpected prompt on the way to the next turn: ${window.type}`);
  }
  expect(engine().priority_passing_modes?.[0]).toBe("FullControl");
  const expired = await adapter.getSnapshot();
  reactAct(() => {
    expect(useGameStore.getState().commitEngineSnapshot(expired)).toBe(true);
  });
  await waitFor(() => expect(isDispatchIdle()).toBe(true));

  expect(engine().priority_passing_modes?.[0]).toBe("FullControl");
  expect(chip.result.current).toBe("FullControl");
}, 60_000);

/** The pairing of a reserved Bo1 room that this seat hosts. */
function hostedDraftPairing() {
  const matchId = "r1-t0";
  const binding = {
    podId: "autopass-pod", matchId, round: 1, sessionKey: crypto.randomUUID(),
    lease: crypto.randomUUID(), nonce: crypto.randomUUID(), revision: 0, matchAuthoritySeat: 0,
  };
  const deck = { main_deck: DECK, sideboard: [], commander: [] };
  return {
    type: "HumanHost" as const, matchId, round: 1, localSeat: 0, opponentSeat: 1,
    matchRoomCode: "MATCH", matchHostPeerId: "phase2-MATCH", opponentName: "Opponent",
    matchConfig: { match_type: "Bo1" as const }, binding,
    deckPayload: { player: deck, opponent: deck, ai_decks: [] },
    roomAdmission: {
      binding: {
        route: "OrdinaryLimited" as const, match: binding, roomCode: "MATCH",
        lifetime: crypto.randomUUID(), minimumDeckSize: 40,
        hostEndpoint: { roomId: `draft-endpoint-${crypto.randomUUID()}`, proofKey: crypto.randomUUID() },
        gameToPod: [0, 1] as [number, number],
        podToGame: { 0: 0 as const, 1: 1 as const },
      },
      guestVerifier: crypto.randomUUID(),
      registrations: [null, null] as [null, null],
    },
  };
}

/**
 * F2 (maintainer review 4): a draft-pod match saved on Auto-pass over Full
 * Control and resumed by its host after Normal was chosen elsewhere gives back
 * Full Control at its next turn, on the engine and on the chip.
 */
it("resumes a saved draft-match Auto-pass with the mode it gives back", async () => {
  usePreferencesStore.setState({ priorityPassingMode: "FullControl", phaseStops: [] });
  startAtFirstMain();
  act({ type: "SetPriorityPassingMode", data: { mode: "FullControl" } }, 0);
  const boundary = engine().players[0].auto_pass_boundary ?? 0;
  act({ type: "SetPriorityPassingMode", data: { mode: "AutoPass", boundary } }, 0);
  const saved = JSON.parse(export_game_state_json()) as PersistedGameState;

  usePreferencesStore.setState({ priorityPassingMode: "Standard", animationSpeedMultiplier: 0 });
  clear_game_state();

  // What the match host does on a resume: it installs the saved board as it
  // initializes and hands the restored transition over once. Everything else is
  // the real engine adapter.
  const hostOnly: Record<string, unknown> = {
    onEvent: () => () => {},
    initialize: () => adapter.restoreState(saved),
    isDraftRoomUnavailable: () => false,
    terminateGame: async () => {},
    dispose: () => {},
  };
  draftMatch.adapter = new Proxy(adapter, {
    get(target, property) {
      if (typeof property === "string" && property in hostOnly) return hostOnly[property];
      const value: unknown = Reflect.get(target, property);
      return typeof value === "function" ? value.bind(target) : value;
    },
  });

  const draft = useMultiplayerDraftStore.getState();
  try {
    await draft.hostDraft({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier", podSize: 8, hostDisplayName: "Host",
      tournamentFormat: "Swiss", podPolicy: "Competitive",
    });
    draftMatch.podEvents!({ type: "matchStart", launch: hostedDraftPairing() });
    expect(await useMultiplayerDraftStore.getState().startMatch()).not.toBeNull();
    expect(useGameStore.getState().gameMode).toBe("draft-match");
    expect(useGameStore.getState().gameState?.priority_passing_modes?.[0]).toBe("AutoPass");
    renderHook(() => useGameplayPreferencesSync());
    const chip = renderHook(() => useEffectivePriorityPassingMode());

    // The other seat's windows are driven on the engine, up to the turn that ends
    // the Auto-pass.
    for (let step = 0; step < 200 && engine().priority_passing_modes?.[0] === "AutoPass"; step += 1) {
      const window = engine().waiting_for;
      if (window.type === "Priority") act({ type: "PassPriority" }, window.data.player);
      else if (window.type === "DiscardToHandSize") {
        const cards = window.data.cards.slice(0, window.data.count);
        act({ type: "SelectCards", data: { cards } }, window.data.player);
      } else throw new Error(`unexpected prompt on the way to the next turn: ${window.type}`);
    }
    expect(engine().priority_passing_modes?.[0]).toBe("FullControl");
    const expired = await adapter.getSnapshot();
    reactAct(() => {
      expect(useGameStore.getState().commitEngineSnapshot(expired)).toBe(true);
    });
    await waitFor(() => expect(isDispatchIdle()).toBe(true));

    expect(engine().priority_passing_modes?.[0]).toBe("FullControl");
    expect(chip.result.current).toBe("FullControl");
  } finally {
    useMultiplayerDraftStore.getState().reset();
    draftMatch.adapter = null;
  }
}, 60_000);
