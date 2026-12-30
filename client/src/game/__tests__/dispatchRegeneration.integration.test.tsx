import "fake-indexeddb/auto";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { act, cleanup, render, waitFor } from "@testing-library/react";
import { afterAll, afterEach, beforeAll, expect, it, vi } from "vitest";
import init, { clear_game_state, export_game_state_json, initialize_game, submit_action } from "@wasm/engine";
import type { GameAction, GameEvent, TrustedGameStateEnvelope } from "../../adapter/types";
import { WasmAdapter } from "../../adapter/wasm-adapter";
import { getRegenerationRingsSnapshot, subscribeRegenerationRings } from "../../animation/regenerationRings";
import { RegenerationRingLayer } from "../../components/animation/RegenerationRingLayer";
import { formatMetadata } from "../../data/formatRegistry";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { readIntegrationCards } from "../../test/helpers/integrationCards";
import { abandonPendingDispatches, dispatchActionWithOutcome, isDispatchIdle } from "../dispatch";

const KEEP: GameAction = { type: "MulliganDecision", data: { choice: { type: "Keep" } } };
const PASS: GameAction = { type: "PassPriority" };
const saved = () => JSON.parse(export_game_state_json()) as TrustedGameStateEnvelope;
let adapter: WasmAdapter;

function apply(actor: number, action: GameAction): void {
  const outcome = submit_action(actor, action);
  if (outcome.status !== "applied") throw new Error(JSON.stringify({ action, outcome }));
}

function create(card_name: string, zone: "Battlefield" | "Hand") {
  apply(0, { type: "Debug", data: { type: "CreateCard", data: {
    card_name, owner: 0, zone, count: 1, run_etb: false, nonlegendary: false, creation_kind: "Card",
  } } });
  const card = Object.values(saved().state.objects).find((object) => object.name === card_name && object.zone === zone);
  if (!card) throw new Error(`Missing ${card_name} in ${zone}`);
  return card;
}

beforeAll(async () => {
  const bytes = await readFile(resolve(__dirname, "../../wasm/engine_wasm_bg.wasm"));
  await init({ module_or_path: await WebAssembly.compile(bytes) });
  const cards = await readIntegrationCards();
  const database = JSON.stringify(Object.fromEntries(
    ["plains", "river boa", "lightning bolt", "cloudshift"].map((name) => [name, cards[name]]),
  ));
  vi.stubGlobal("Worker", undefined);
  vi.stubGlobal("fetch", async () => new Response(database));
  adapter = new WasmAdapter();
  await adapter.initialize();
  await adapter.warmCardDatabase();
}, 120_000);

afterEach(() => {
  cleanup();
  abandonPendingDispatches();
  useGameStore.setState({ adapter: null });
  useGameStore.getState().reset();
  clear_game_state();
  vi.restoreAllMocks();
});

afterAll(() => {
  adapter?.dispose();
  vi.unstubAllGlobals();
});

// River Boa: "{G}: Regenerate this creature."
// Lightning Bolt: "Lightning Bolt deals 3 damage to any target."
// Cloudshift: "Exile target creature you control, then return that card to the battlefield under your control."
function stackForResolveAll(blink: boolean): number {
  const deck = { main_deck: Array<string>(40).fill("Plains"), sideboard: [], commander: [] };
  const format = { ...formatMetadata("Freeform")!.default_config, allow_debug_actions: true };
  initialize_game({ player: deck, opponent: deck, ai_decks: [] }, 42, format, null, 2, 0);
  apply(0, KEEP);
  apply(1, KEEP);
  for (let i = 0; i < 10; i++) {
    const state = saved().state;
    if (state.waiting_for.type !== "Priority") throw new Error("Expected priority before the first main phase");
    if (state.phase === "PreCombatMain" && state.waiting_for.data.player === 0) break;
    apply(state.waiting_for.data.player, PASS);
  }
  expect(saved().state.phase).toBe("PreCombatMain");

  const boa = create("River Boa", "Battlefield");
  const bolt = create("Lightning Bolt", "Hand");
  const cloudshift = blink ? create("Cloudshift", "Hand") : undefined;
  apply(0, { type: "Debug", data: { type: "AddMana", data: { player_id: 0, mana: ["Green", "Red", "White"] } } });
  apply(0, { type: "SetPriorityPassingMode", data: { mode: "FullControl" } });
  apply(0, { type: "ActivateAbility", data: { source_id: boa.id, ability_index: 0, payment_mode: { type: "Auto" } } });
  for (let i = 0; i < 4 && saved().state.stack.length > 0; i++) {
    const { waiting_for } = saved().state;
    if (waiting_for.type !== "Priority") throw new Error("Expected priority over River Boa's activated ability");
    apply(waiting_for.data.player, PASS);
  }
  expect(saved().state.stack).toHaveLength(0);

  for (const spell of cloudshift ? [cloudshift, bolt] : [bolt]) {
    apply(0, { type: "CastSpell", data: { object_id: spell.id, card_id: spell.card_id, targets: [], payment_mode: { type: "Auto" } } });
    if (saved().state.waiting_for.type === "TargetSelection") {
      apply(0, { type: "ChooseTarget", data: { target: { Object: boa.id } } });
    }
  }
  apply(0, { type: "SetPriorityPassingMode", data: { mode: "Standard" } });
  apply(1, { type: "SetPriorityPassingMode", data: { mode: "AutoPass", boundary: saved().state.players[1].auto_pass_boundary ?? 0 } });
  expect(saved().state.stack.map((entry) => entry.source_id)).toEqual(cloudshift ? [cloudshift.id, bolt.id] : [bolt.id]);
  expect(saved().state.waiting_for).toEqual({ type: "Priority", data: { player: 0 } });
  return boa.id;
}

it.each([false, true])("presents Resolve All's regeneration only for the same River Boa (Cloudshift: %s)", async (blink) => {
  const boa = stackForResolveAll(blink);
  const checkpoint = saved();
  usePreferencesStore.setState({ animationSpeedMultiplier: 1, priorityPassingMode: "Standard", phaseStops: [] });
  useGameStore.setState({ gameMode: "local" });
  await expect(useGameStore.getState().resumeGame(`regeneration-resolve-all-${blink}`, adapter, checkpoint)).resolves.toBe("installed");
  const before = useGameStore.getState().gameState!;
  expect(before.stack).toHaveLength(blink ? 2 : 1);
  expect(saved().state.priority_passing_modes?.[1]).toBe("AutoPass");

  const { container } = render(<><div data-permanent-card={boa} /><RegenerationRingLayer reduceMotion /></>);
  const card = container.querySelector<HTMLElement>("[data-permanent-card]")!;
  card.getBoundingClientRect = () => new DOMRect(100, 100, 100, 140);
  Object.defineProperties(card, { offsetWidth: { value: 100 }, offsetHeight: { value: 140 } });
  const mutations = vi.spyOn(adapter, "mutateLocal");
  const published: number[] = [];
  const unsubscribe = subscribeRegenerationRings(() => {
    for (const cue of getRegenerationRingsSnapshot()) published.push(cue.objectId);
  });
  try {
    await act(async () => {
      // The action sent by the Resolve All control, through typed local dispatch.
      await expect(dispatchActionWithOutcome({
        type: "BeginResolveAll", data: { max_resolutions: 0, scope: { type: "Own" } },
      }, 0)).resolves.toEqual({ status: "applied" });
      await vi.waitFor(() => expect(isDispatchIdle()).toBe(true));
    });
    expect(mutations).toHaveBeenCalledTimes(1);
    const receipt = await mutations.mock.results[0].value;
    if (receipt.kind !== "completed" || receipt.outcome.status !== "applied") throw new Error("No applied engine receipt");
    const events: GameEvent[] = receipt.outcome.result.events;
    expect(events.filter((event) => (event.type === "Regenerated" || event.type === "ZoneChanged")
      && event.data.object_id === boa)
      .map((event) => event.type === "ZoneChanged" ? [event.data.from, event.data.to] : event.type))
      .toEqual(blink ? ["Regenerated", ["Battlefield", "Exile"], ["Exile", "Battlefield"]] : ["Regenerated"]);
    const end = useGameStore.getState().gameState!;
    const shown = end.objects[boa];
    const originalIncarnation = checkpoint.state.objects[boa].incarnation ?? 0;
    expect(end.stack).toHaveLength(0);
    expect(shown).toMatchObject({ name: "River Boa", zone: "Battlefield", tapped: !blink, damage_marked: 0 });
    if (blink) {
      expect(shown.incarnation).toBeGreaterThan(originalIncarnation);
      expect(published).toEqual([]);
      expect(container.querySelector("[data-regeneration-ring]")).toBeNull();
    } else {
      expect(shown.incarnation ?? 0).toBe(originalIncarnation);
      expect(published).toEqual([boa]);
      await waitFor(() => expect(container.querySelector("[data-regeneration-ring]")).toBeInTheDocument());
    }
  } finally {
    unsubscribe();
  }
}, 30_000);
