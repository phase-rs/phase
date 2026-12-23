import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { afterAll, beforeAll, expect, it, vi } from "vitest";
import init, {
  clear_game_state, export_game_state_json, initialize_game, local_game_position, submit_action,
} from "@wasm/engine";
import { INTEGRATION_CARDS_PATH } from "../../test/helpers/integrationCards";
import type { GameAction, LocalGamePosition, TrustedGameStateEnvelope } from "../types";
import { WasmAdapter } from "../wasm-adapter";

const RUNADI = "Runadi, Behemoth Caller";
const PLACEHOLDER_TAG = '{"$u64":"18446744073709551615"}';

let adapter: WasmAdapter;

/** One card of the fixture as raw text: parsing it here would round its large integers. */
async function readRawCard(name: string): Promise<string> {
  const key = name.toLowerCase();
  const text = await readFile(resolve(INTEGRATION_CARDS_PATH, `${key[0]}.jsonl`), "utf8");
  const prefix = `{"key":${JSON.stringify(key)},"card":`;
  const line = text.split("\n").find((record) => record.startsWith(prefix));
  if (!line) throw new Error(`${name} is not in the card fixture`);
  return `${JSON.stringify(key)}:${line.trimEnd().slice(prefix.length, -1)}`;
}

beforeAll(async () => {
  const bytes = await readFile(resolve(__dirname, "../../wasm/engine_wasm_bg.wasm"));
  await init({ module_or_path: await WebAssembly.compile(bytes) });
  const cards = `{${(await Promise.all(["Forest", RUNADI].map(readRawCard))).join(",")}}`;
  vi.stubGlobal("Worker", undefined);
  vi.stubGlobal("fetch", async () => new Response(cards));
  adapter = new WasmAdapter();
  await adapter.initialize();
  await adapter.warmCardDatabase();
}, 300_000);

afterAll(() => {
  adapter?.dispose();
  clear_game_state();
  vi.unstubAllGlobals();
});

function snapshot(): TrustedGameStateEnvelope {
  return JSON.parse(export_game_state_json()) as TrustedGameStateEnvelope;
}

function act(action: GameAction, actor = 0) {
  expect(submit_action(actor, action).status, action.type).toBe("applied");
}

it("undoes a pass with a card that holds the triggering-spell placeholder in hand", async () => {
  const deck = { main_deck: Array<string>(60).fill("Forest"), sideboard: [], commander: [] };
  initialize_game({ player: deck, opponent: deck, ai_decks: [] }, 42, null, null, 2, 0);
  const keep: GameAction = { type: "MulliganDecision", data: { choice: { type: "Keep" } } };
  act(keep);
  act(keep, 1);
  act({ type: "Debug", data: { type: "SetPhase", data: { phase: "PreCombatMain", active_player: 0 } } });
  act({ type: "Debug", data: { type: "CreateCard", data: {
    card_name: RUNADI, owner: 0, zone: "Hand", run_etb: false, nonlegendary: false, creation_kind: "Card", count: 1,
  } } });
  const before = snapshot().state;
  const runadi = before.players[0].hand.find((id) => before.objects[id].name === RUNADI);
  if (runadi === undefined) throw new Error("Expected Runadi in hand");
  expect(before.waiting_for).toEqual({ type: "Priority", data: { player: 0 } });
  expect(before.stack).toHaveLength(0);
  expect(before.pending_replacement ?? null).toBeNull();

  const position = local_game_position() as LocalGamePosition;
  const receipt = await adapter.mutateLocal({
    command: { kind: "action", actor: 0, action: { type: "PassPriority" } },
    installation: position.installation,
    captureBefore: true,
  }, { admit: () => true, posted() {}, settled() {}, failed() {} });
  if (receipt.kind !== "completed" || !receipt.checkpoint) throw new Error("Expected an Undo checkpoint");
  expect(receipt.outcome.status).toBe("applied");
  expect(JSON.stringify(receipt.checkpoint.state)).toContain(PLACEHOLDER_TAG);
  expect(snapshot().state.waiting_for).not.toEqual(before.waiting_for);

  await expect(adapter.undoToCheckpoint(receipt.checkpoint)).resolves.toEqual({ status: "restored" });
  const restored = snapshot().state;
  expect(restored.waiting_for).toEqual(before.waiting_for);
  expect(restored.players[0].hand).toEqual(before.players[0].hand);
  const definitions = restored.objects[runadi].trigger_definitions;
  expect(JSON.stringify(definitions)).toContain(PLACEHOLDER_TAG);
  expect(definitions).toEqual(before.objects[runadi].trigger_definitions);
}, 60_000);
