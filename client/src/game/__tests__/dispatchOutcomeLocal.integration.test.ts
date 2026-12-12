import "fake-indexeddb/auto";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import init, { clear_game_state, export_game_state_json, initialize_game, submit_action } from "@wasm/engine";
import { WasmAdapter } from "../../adapter/wasm-adapter";
import type { GameAction, LocalMutationResult, TrustedGameStateEnvelope } from "../../adapter/types";
import * as gameStoreModule from "../../stores/gameStore";
import { getLocalGameBinding, submitLocalMutation, useGameStore } from "../../stores/gameStore";
import { attemptStateRehydrate } from "../engineRecovery";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { readIntegrationCards } from "../../test/helpers/integrationCards";
import { abandonPendingDispatches, dispatchActionForGameSession, dispatchActionWithOutcome, isDispatchIdle } from "../dispatch";

// The typed local path: a real engine behind `mutateLocal`, so a pass is
// submitted as the engine's own interaction and published as a typed pair.
const pass: GameAction = { type: "PassPriority" };
const keep: GameAction = { type: "MulliganDecision", data: { choice: { type: "Keep" } } };
let adapter: WasmAdapter;
let checkpoint: TrustedGameStateEnvelope;
let mulliganCheckpoint: TrustedGameStateEnvelope;

function defer<T>() {
  let resolveValue!: (value: T) => void;
  const promise = new Promise<T>((done) => { resolveValue = done; });
  return { promise, resolve: resolveValue };
}

beforeAll(async () => {
  const bytes = await readFile(resolve(__dirname, "../../wasm/engine_wasm_bg.wasm"));
  await init({ module_or_path: await WebAssembly.compile(bytes) });
  const faces = await readIntegrationCards();
  const cards = JSON.stringify({ forest: faces["forest"], island: faces["island"] });
  vi.stubGlobal("Worker", undefined);
  vi.stubGlobal("fetch", async () => new Response(cards));
  adapter = new WasmAdapter();
  await adapter.initialize();
  await adapter.warmCardDatabase();
  const deck = { main_deck: Array<string>(60).fill("Forest"), sideboard: ["Island"], commander: [] };
  initialize_game({ player: deck, opponent: deck, ai_decks: [] }, 7, null, { match_type: "Bo3" }, 2, 0);
  mulliganCheckpoint = JSON.parse(export_game_state_json()) as TrustedGameStateEnvelope;
  for (const actor of [0, 1]) {
    const outcome = submit_action(actor, keep);
    if (outcome.status !== "applied") throw new Error(JSON.stringify(outcome));
  }
  checkpoint = JSON.parse(export_game_state_json()) as TrustedGameStateEnvelope;
}, 120_000);

afterEach(() => {
  abandonPendingDispatches();
  vi.restoreAllMocks();
  useGameStore.setState({ adapter: null });
  useGameStore.getState().reset();
  clear_game_state();
});

afterAll(() => {
  adapter?.dispose();
  vi.unstubAllGlobals();
});

async function seed(gameId: string, from = checkpoint, prompt = "Priority"): Promise<void> {
  usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
  useGameStore.setState({ gameMode: "local" });
  await expect(useGameStore.getState().resumeGame(gameId, adapter, from)).resolves.toBe("installed");
  expect(useGameStore.getState().waitingFor?.type).toBe(prompt);
}

/** Hold the engine's answer after the real reducer applied the action. */
function holdMutation() {
  const submit = adapter.mutateLocal.bind(adapter);
  const reached = defer<void>();
  const release = defer<void>();
  const held = vi.spyOn(adapter, "mutateLocal").mockImplementationOnce(async (request, admit) => {
    const result: LocalMutationResult = await submit(request, admit);
    reached.resolve();
    await release.promise;
    return result;
  });
  return { held, reached, release };
}

it("reports applied for a pass the typed local path published", async () => {
  await seed("outcome-local-applied");
  const before = useGameStore.getState().localPosition?.position;
  await expect(dispatchActionWithOutcome(pass, 0)).resolves.toEqual({ status: "applied" });
  expect(useGameStore.getState().localPosition?.position).not.toBe(before);
  expect(isDispatchIdle()).toBe(true);
});

it("settles a typed dispatch caller at an undo boundary, with the undo as its cause", async () => {
  await seed("outcome-local-undo");
  const { reached, release } = holdMutation();
  const settled = vi.fn();
  const result = dispatchActionWithOutcome(pass, 0).then((outcome) => {
    settled(outcome);
    return outcome;
  });
  await reached.promise;
  expect(settled).not.toHaveBeenCalled();

  abandonPendingDispatches({ cause: "undo" });
  await expect(result).resolves.toEqual({ status: "superseded", cause: "undo" });
  release.resolve();
  await vi.waitFor(() => expect(isDispatchIdle()).toBe(true));
  expect(settled).toHaveBeenCalledExactlyOnceWith({ status: "superseded", cause: "undo" });
});

it("drops a queued typed dispatch whose prompt moved on, and settles a duplicate separately", async () => {
  await seed("outcome-local-queue");
  const { reached, release } = holdMutation();
  const first = dispatchActionWithOutcome(pass, 0);
  await reached.promise;
  await expect(dispatchActionWithOutcome(pass, 0)).resolves.toEqual({ status: "superseded", cause: "duplicate" });
  release.resolve();
  await expect(first).resolves.toEqual({ status: "applied" });
});

it("reports applied for a pass the store accepted, even when a subscriber queues a clear as it sees the new position", async () => {
  await seed("outcome-local-accepted-then-cleared");
  const before = useGameStore.getState().localPosition?.position;
  const unsubscribe = useGameStore.subscribe((state) => {
    if (state.localPosition?.position === before) return;
    unsubscribe();
    // The clear runs before the dispatch resumes from its publication promise.
    queueMicrotask(() => abandonPendingDispatches());
  });
  await expect(dispatchActionWithOutcome(pass, 0)).resolves.toEqual({ status: "applied" });
  expect(useGameStore.getState().localPosition?.position).not.toBe(before);
});

it("tells the preference sender its preference was taken when a clear lands between the store's acceptance and the dispatch's resume", async () => {
  await seed("outcome-local-preference-accepted");
  const generation = useGameStore.getState().gameSessionGeneration;
  const epoch = useGameStore.getState().engineCommitEpoch;
  const unsubscribe = useGameStore.subscribe((state) => {
    if (state.engineCommitEpoch === epoch) return;
    unsubscribe();
    queueMicrotask(() => abandonPendingDispatches());
  });
  await expect(dispatchActionForGameSession({ type: "SetPhaseStops", data: { stops: [] } }, adapter, generation, 0))
    .resolves.toBe(true);
  expect(useGameStore.getState().engineCommitEpoch).not.toBe(epoch);
});

it("drops a queued typed choice that was legal when chosen, once the first choice moved the prompt on", async () => {
  await seed("outcome-local-dequeue", mulliganCheckpoint, "MulliganDecision");
  const promptBefore = useGameStore.getState().waitingFor as { data: { player: number } };
  const actor = promptBefore.data.player;
  const mulligan: GameAction = { type: "MulliganDecision", data: { choice: { type: "Mulligan" } } };
  // Both choices are offered on the prompt they were chosen from, so only the dequeue revalidation can refuse the second.
  expect(useGameStore.getState().legalActions).toContainEqual(keep);
  expect(useGameStore.getState().legalActions).toContainEqual(mulligan);
  const { held, reached, release } = holdMutation();
  const first = dispatchActionWithOutcome(keep, actor);
  await reached.promise;
  const queued = dispatchActionWithOutcome(mulligan, actor);
  release.resolve();

  await expect(first).resolves.toEqual({ status: "applied" });
  await expect(queued).resolves.toEqual({ status: "superseded", cause: "queue-dropped" });
  // It never reached the engine, and the first choice really did move the prompt on.
  expect(held).toHaveBeenCalledOnce();
  expect(useGameStore.getState().waitingFor).not.toEqual(promptBefore);
});

/** The engine applies the pass, but its pair is reported unreadable on the very receipt the store tracks. */
function failPairOnTheTrackedReceipt() {
  const submit = adapter.mutateLocal.bind(adapter);
  vi.spyOn(adapter, "mutateLocal").mockImplementationOnce(async (request, admit) => {
    const result: LocalMutationResult = await submit(request, admit);
    // The receipt object itself is changed, not copied: the store matches receipts by identity.
    (result as { pair: unknown }).pair = { kind: "failed", message: "pair unreadable" };
    return result;
  });
}

describe("a typed pass whose pair was unreadable", () => {
  it("is published by the fallback readback of the same receipt, and reports applied", async () => {
    await seed("outcome-local-fallback-published");
    const before = useGameStore.getState().localPosition?.position;
    failPairOnTheTrackedReceipt();
    const readback = vi.spyOn(adapter, "getSnapshot");

    await expect(dispatchActionWithOutcome(pass, 0)).resolves.toEqual({ status: "applied" });

    expect(readback).toHaveBeenCalled();
    expect(useGameStore.getState().localPosition?.position).not.toBe(before);
  });

  it("reports a fallback publication the store refused, while the dispatch still owns its binding", async () => {
    await seed("outcome-local-refused");
    const binding = getLocalGameBinding()!;
    const before = useGameStore.getState().localPosition?.position;
    failPairOnTheTrackedReceipt();
    // The fallback read answers with a board that names no installation, so the store must refuse it.
    const read = adapter.getSnapshot.bind(adapter);
    const readback = vi.spyOn(adapter, "getSnapshot").mockImplementation(async () => ({ ...(await read()), localPosition: undefined }));

    await expect(dispatchActionWithOutcome(pass, 0)).resolves.toEqual({ status: "superseded", cause: "stale-commit" });

    // The same failed-pair receipt reached the fallback: the readback was attempted and refused.
    expect(readback).toHaveBeenCalled();
    expect(getLocalGameBinding()).toBe(binding);
    expect(useGameStore.getState().localPosition?.position).toBe(before);
  });
});

describe("a typed pass whose board was accepted only as part of a later receipt's", () => {
  /**
   * The pass is held after the engine applied it, a later preference is applied, and recovery publishes
   * the later receipt's board while it waits. Where it waits decides which store branch settles it:
   * `adapter-return` holds `mutateLocal`'s return, so the publication happens before the dispatch registers
   * its watcher (the already-delivered branch); `after-registration` holds the first await after the watcher
   * is registered (a pass has nothing to animate), so the batch commit's own acceptance callback settles it.
   */
  async function publishLaterReceiptOnly(gameId: string, pausePoint: "adapter-return" | "after-registration") {
    await seed(gameId);
    const binding = getLocalGameBinding()!;
    let reached: Promise<void>;
    let release: () => void;
    if (pausePoint === "adapter-return") {
      const held = holdMutation();
      reached = held.reached.promise;
      release = held.release.resolve;
    } else {
      const hold = defer<void>();
      const at = defer<void>();
      const capture = gameStoreModule.captureLocalMutation;
      vi.spyOn(gameStoreModule, "captureLocalMutation").mockImplementationOnce(async (...args) => {
        at.resolve();
        await hold.promise;
        return capture(...args);
      });
      reached = at.promise;
      release = hold.resolve;
    }
    const pending = dispatchActionWithOutcome(pass, 0);
    await Promise.race([reached, pending.then(() => { throw new Error("The pass finished without pausing"); })]);
    // Which branch the later publication will meet: no acceptor before the watcher, one after it.
    expect(binding.publicationAcceptors.size).toBe(pausePoint === "adapter-return" ? 0 : 1);
    const later = await submitLocalMutation(binding, {
      kind: "action", actor: 0, action: { type: "SetPhaseStops", data: { stops: [{ phase: "End", scope: "AllTurns" }] } },
    });
    if (later.kind !== "completed" || !later.after) throw new Error("Expected a real preference receipt");
    // Recovery publishes the engine's current board: the later receipt's position.
    await expect(attemptStateRehydrate(binding)).resolves.toMatchObject({ kind: "current" });
    expect(useGameStore.getState().localPosition).toEqual(later.after);
    return { pending, release };
  }

  it.each(["adapter-return", "after-registration"] as const)(
    "resolves the earlier dispatch as superseded, not applied (paused at %s)",
    async (pausePoint) => {
      const { pending, release } = await publishLaterReceiptOnly(`outcome-local-batched-${pausePoint}`, pausePoint);
      release();
      await expect(pending).resolves.toEqual({ status: "superseded", cause: "stale-commit" });
    },
  );
});

it("reports applied for a typed pass when a subscriber clears the generation synchronously on the new board", async () => {
  await seed("outcome-local-sync-clear");
  const before = useGameStore.getState().localPosition?.position;
  const unsubscribe = useGameStore.subscribe((state) => {
    if (state.localPosition?.position === before) return;
    unsubscribe();
    abandonPendingDispatches();
  });
  await expect(dispatchActionWithOutcome(pass, 0)).resolves.toEqual({ status: "applied" });
  expect(useGameStore.getState().localPosition?.position).not.toBe(before);
});

it("tells the preference sender true when a subscriber clears the generation synchronously on the new board", async () => {
  await seed("outcome-local-sync-clear-preference");
  const generation = useGameStore.getState().gameSessionGeneration;
  const epoch = useGameStore.getState().engineCommitEpoch;
  const unsubscribe = useGameStore.subscribe((state) => {
    if (state.engineCommitEpoch === epoch) return;
    unsubscribe();
    abandonPendingDispatches();
  });
  await expect(dispatchActionForGameSession({ type: "SetPhaseStops", data: { stops: [] } }, adapter, generation, 0))
    .resolves.toBe(true);
  expect(useGameStore.getState().engineCommitEpoch).not.toBe(epoch);
});
