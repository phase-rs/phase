import "fake-indexeddb/auto";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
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
import type { GameAction, GameState, LocalMutationResult, TrustedGameStateEnvelope } from "../../adapter/types";
import { persistedGameStateView } from "../../adapter/types";
import { UndoButton } from "../../components/board/UndoButton";
import { formatMetadata } from "../../data/formatRegistry";
import { loadGameStrict } from "../../services/gamePersistence";
import { bindLocalGame, claimLocalInstallation, getLocalGameBinding, useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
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
  const names = ["lightning bolt", "mountain"];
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
 */
function startAtFirstMain(): number {
  const config = { ...formatMetadata("Limited")!.default_config, starting_life: 3 };
  let state: GameState | undefined;
  for (let seed = 1; seed <= 50; seed += 1) {
    const result = initialize_game(
      { player: { main_deck: DECK }, opponent: { main_deck: DECK } },
      seed,
      config,
      null,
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
