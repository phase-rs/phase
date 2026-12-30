import "fake-indexeddb/auto";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { afterAll, beforeAll, expect, it, vi } from "vitest";

import init, { export_game_state_json, initialize_game, submit_action } from "@wasm/engine";
import { formatMetadata } from "../../data/formatRegistry";
import { WasmAdapter } from "../../adapter/wasm-adapter";
import type { GameAction, LocalMutationResult, TrustedGameStateEnvelope } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { readIntegrationCards } from "../../test/helpers/integrationCards";
import { getAmountAssignmentView } from "../../viewmodel/gameStateView";
import { actionsEqual, dispatchAction, dispatchActionForGameSession, dispatchInteraction, isDispatchIdle } from "../dispatch";

let adapter: WasmAdapter;
type KeyEdge = Extract<GameAction, { type: "SetLoopRecordingKey" }>;
const HELD: KeyEdge = { type: "SetLoopRecordingKey", data: { key: { Held: { scope: "AllTurns" } } } };
const RELEASED: KeyEdge = { type: "SetLoopRecordingKey", data: { key: "Released" } };
const pass: GameAction = { type: "PassPriority" };
const trusted = () => JSON.parse(export_game_state_json()) as TrustedGameStateEnvelope;

function apply(actor: number, action: GameAction) {
  const outcome = submit_action(actor, action);
  if (outcome.status !== "applied") throw new Error(JSON.stringify({ action, outcome }));
}

function debug(data: object) {
  apply(0, { type: "Debug", data } as GameAction);
}

function deferred() {
  let resolveIt!: () => void;
  const promise = new Promise<void>((done) => { resolveIt = done; });
  return { promise, resolve: resolveIt };
}

async function within<T>(promise: Promise<T>, what: string): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error(`timed out: ${what}`)), 5_000);
  });
  try {
    return await Promise.race([promise, timeout]);
  } finally {
    clearTimeout(timer);
  }
}

/** A Tournament two-player game at player 0's first precombat main phase. */
function startTournamentMain() {
  const deck = { main_deck: Array<string>(40).fill("Plains"), sideboard: [], commander: [] };
  const config = { ...formatMetadata("Freeform")!.default_config, allow_debug_actions: true };
  initialize_game({ player: deck, opponent: deck, ai_decks: [] }, 42, config,
    { match_type: "Bo1", loop_detection: { type: "Tournament" } }, 2, 0);
  apply(0, { type: "MulliganDecision", data: { choice: { type: "Keep" } } });
  apply(1, { type: "MulliganDecision", data: { choice: { type: "Keep" } } });
  for (let i = 0; i < 10; i++) {
    const s = trusted().state;
    if (s.phase === "PreCombatMain" && s.waiting_for.type === "Priority" && s.waiting_for.data.player === 0) return;
    apply((s.waiting_for as { data: { player: number } }).data.player, pass);
  }
  throw new Error("never reached player 0's main phase");
}

/** Holds the press's engine reply until released, recording every local mutation and the viewer's decision ids at its send. */
function holdThePress() {
  const sent: string[] = [];
  const idsAtSend: Array<string[] | undefined> = [];
  const submit = adapter.mutateLocal.bind(adapter);
  const reached = deferred();
  const release = deferred();
  let first = true;
  const spy = vi.spyOn(adapter, "mutateLocal").mockImplementation(async (request, admit) => {
    const command = (request as unknown as { command: { kind: string; action?: GameAction } }).command;
    sent.push(command.kind === "action" ? command.action!.type === "SetLoopRecordingKey"
      ? JSON.stringify(command.action) : command.action!.type : command.kind);
    idsAtSend.push(useGameStore.getState().viewerInteraction?.interactionIds);
    const result: LocalMutationResult = await submit(request, admit);
    if (first && command.kind === "action") {
      first = false;
      reached.resolve();
      await release.promise;
    }
    return result;
  });
  return { sent, idsAtSend, reached: reached.promise, release: release.resolve, restore: () => spy.mockRestore() };
}

beforeAll(async () => {
  const bytes = await readFile(resolve(__dirname, "../../wasm/engine_wasm_bg.wasm"));
  await init({ module_or_path: await WebAssembly.compile(bytes) });
  const faces = await readIntegrationCards();
  const cards = JSON.stringify(Object.fromEntries(
    ["plains", "rhys, the evermore", "walking ballista", "shock"].map((name) => [name, faces[name]]),
  ));
  vi.stubGlobal("Worker", undefined);
  vi.stubGlobal("fetch", async () => new Response(cards));
  adapter = new WasmAdapter();
  await adapter.initialize();
  await adapter.warmCardDatabase();
  usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
  useGameStore.setState({ gameMode: "local" });
}, 120_000);

afterAll(() => {
  adapter?.dispose();
  vi.unstubAllGlobals();
});

it("sends a counter choice made after the key's release behind that release", async () => {
  startTournamentMain();
  for (const card_name of ["Rhys, the Evermore", "Walking Ballista"]) {
    debug({ type: "CreateCard", data: { card_name, owner: 0, zone: "Battlefield", run_etb: false, nonlegendary: false, creation_kind: "Card", count: 1 } });
  }
  let s = trusted().state;
  const rhys = s.battlefield.find((id: number) => s.objects[id].name === "Rhys, the Evermore")!;
  const ballista = s.battlefield.find((id: number) => s.objects[id].name === "Walking Ballista")!;
  debug({ type: "SetSummoningSickness", data: { object_id: rhys, sick: false } });
  debug({ type: "ModifyCounters", data: { object_id: ballista, counter_type: "P1P1", delta: 3 } });
  debug({ type: "AddMana", data: { player_id: 0, mana: ["White"] } });
  apply(0, { type: "ActivateAbility", data: { source_id: rhys, ability_index: 0 } });
  apply(0, { type: "ChooseTarget", data: { target: { Object: ballista } } } as GameAction);
  for (let i = 0; i < 6 && trusted().state.waiting_for.type === "Priority"; i++) {
    apply((trusted().state.waiting_for as { data: { player: number } }).data.player, pass);
  }
  s = trusted().state;
  expect(s.waiting_for.type).toBe("RemoveCountersChoice");
  await expect(useGameStore.getState().resumeGame("key-edge-counters", adapter, trusted())).resolves.toBe("installed");
  const view = getAmountAssignmentView(useGameStore.getState().viewerInteraction);
  expect(view).not.toBeNull();

  const press = holdThePress();
  try {
    const { gameSessionGeneration } = useGameStore.getState();
    const held = dispatchActionForGameSession(HELD, adapter, gameSessionGeneration);
    await within(press.reached, "the press reaching the engine");
    const released = dispatchActionForGameSession(RELEASED, adapter, gameSessionGeneration);
    const answer = dispatchInteraction({
      interactionId: view!.interactionId,
      response: { type: "assignAmounts", data: { assignments: [{ choiceId: view!.rows[0].choiceId, amount: 1 }] } },
    });
    press.release();
    await within(Promise.all([held, released]), "both key edges settling");
    expect(await within(answer, "the counter choice settling")).toEqual({ status: "applied" });
    await vi.waitFor(() => expect(isDispatchIdle()).toBe(true), { timeout: 8_000 });

    expect(press.sent).toEqual([JSON.stringify(HELD), JSON.stringify(RELEASED), "interaction"]);
    expect(press.idsAtSend[2]).toEqual([view!.interactionId]);
    const end = trusted().state;
    expect(end.objects[ballista].counters).toEqual({ P1P1: 2 });
    expect(end.loop_keys_held ?? {}).toEqual({});
  } finally {
    press.restore();
  }
}, 60_000);

it("sends a pool pin answered under an unchanged decision behind two key edges", async () => {
  startTournamentMain();
  debug({ type: "CreateCard", data: { card_name: "Shock", owner: 0, zone: "Hand", run_etb: false, nonlegendary: false, creation_kind: "Card", count: 1 } });
  debug({ type: "AddMana", data: { player_id: 0, mana: ["Red"] } });
  const s = trusted().state;
  const shock = s.players[0].hand.find((id: number) => s.objects[id].name === "Shock")!;
  apply(0, { type: "CastSpell", data: { object_id: shock, card_id: shock, targets: [], payment_mode: { type: "Manual" } } } as GameAction);
  apply(0, { type: "ChooseTarget", data: { target: { Player: 1 } } } as GameAction);
  await expect(useGameStore.getState().resumeGame("key-edge-pool-pin", adapter, trusted())).resolves.toBe("installed");
  const before = useGameStore.getState();
  expect(before.waitingFor?.type).toBe("ManaPayment");
  const pip = (before.gameState as unknown as { players: { mana_pool: { mana: { pip_id: number }[] } }[] })
    .players[0].mana_pool.mana[0].pip_id;
  const pin = { type: "SpendPoolMana", data: { pip_id: pip } } as GameAction;
  expect(before.legalActions.some((action) => actionsEqual(action, pin))).toBe(false);
  const ids = before.viewerInteraction?.interactionIds;
  expect(ids?.length).toBeGreaterThan(0);

  const press = holdThePress();
  try {
    const { gameSessionGeneration } = useGameStore.getState();
    const held = dispatchActionForGameSession(HELD, adapter, gameSessionGeneration);
    await within(press.reached, "the press reaching the engine");
    const released = dispatchActionForGameSession(RELEASED, adapter, gameSessionGeneration);
    const pinned = dispatchAction(pin);
    press.release();
    await within(Promise.all([held, released, pinned]), "the edges and the pin settling");
    await vi.waitFor(() => expect(isDispatchIdle()).toBe(true), { timeout: 8_000 });

    expect(press.sent).toEqual([JSON.stringify(HELD), JSON.stringify(RELEASED), "SpendPoolMana"]);
    expect(press.idsAtSend[2]).toEqual(ids);
    // The engine accepted the pin: an answer rotates the decision ids.
    expect(useGameStore.getState().viewerInteraction?.interactionIds).not.toEqual(ids);
  } finally {
    press.restore();
  }
}, 60_000);
