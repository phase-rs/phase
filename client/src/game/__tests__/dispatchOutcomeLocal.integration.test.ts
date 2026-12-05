import "fake-indexeddb/auto";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { afterAll, afterEach, beforeAll, expect, it, vi } from "vitest";
import init, { clear_game_state, export_game_state_json, initialize_game, submit_action } from "@wasm/engine";
import { WasmAdapter } from "../../adapter/wasm-adapter";
import type { GameAction, LocalMutationResult, TrustedGameStateEnvelope } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { readIntegrationCards } from "../../test/helpers/integrationCards";
import { abandonPendingDispatches, dispatchActionForGameSession, dispatchActionWithOutcome, isDispatchIdle } from "../dispatch";

// The typed local path: a real engine behind `mutateLocal`, so a pass is
// submitted as the engine's own interaction and published as a typed pair.
const pass: GameAction = { type: "PassPriority" };
const keep: GameAction = { type: "MulliganDecision", data: { choice: { type: "Keep" } } };
let adapter: WasmAdapter;
let checkpoint: TrustedGameStateEnvelope;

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

async function seed(gameId: string): Promise<void> {
  usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
  useGameStore.setState({ gameMode: "local" });
  await expect(useGameStore.getState().resumeGame(gameId, adapter, checkpoint)).resolves.toBe("installed");
  expect(useGameStore.getState().waitingFor?.type).toBe("Priority");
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
