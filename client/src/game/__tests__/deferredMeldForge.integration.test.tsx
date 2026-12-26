import "fake-indexeddb/auto";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { act as reactAct, cleanup, render } from "@testing-library/react";
import { afterAll, afterEach, beforeAll, expect, it, vi } from "vitest";
import init, {
  clear_game_state,
  export_game_state_json,
  initialize_game,
  submit_action,
} from "@wasm/engine";

import { WasmAdapter } from "../../adapter/wasm-adapter";
import type { GameAction, GameState } from "../../adapter/types";
import { AnimationOverlay } from "../../components/animation/AnimationOverlay";
import { formatMetadata } from "../../data/formatRegistry";
import { bindLocalGame, claimLocalInstallation, useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { readIntegrationCards } from "../../test/helpers/integrationCards";
import { abandonPendingDispatches, dispatchAction, dispatchAiActionProposal } from "../dispatch";

/**
 * The deferred meld through the real engine, the store, the dispatch pipeline
 * and the real animation overlay. With two opponents to attack, the engine puts
 * Mishra, Lost to Phyrexia onto the battlefield, asks which of them it attacks
 * (CR 508.4) and only reports `Melded` with the answer. The forge plays with the
 * update that shows the permanent, and not again with the answer.
 */

vi.mock("../../hooks/useCardImage.ts", () => ({
  useCardBackImage: () => ({ src: null, isLoading: false }),
  useCardImage: () => ({ src: null, isLoading: false, isRotated: false, isFlip: false }),
}));
vi.mock("../../components/animation/ParticleCanvas.tsx", () => ({ ParticleCanvas: () => null }));
vi.mock("../controllers/gameLoopController", () => ({
  createGameLoopController: () => ({ start: vi.fn(), stop: vi.fn(), dispose: vi.fn() }),
}));

const MISHRA = "Mishra, Claimed by Gix";
const DRAGON_ENGINE = "Phyrexian Dragon Engine";
const RESULT = "Mishra, Lost to Phyrexia";
const DECK = Array<string>(60).fill("Mountain");

let adapter: WasmAdapter;

beforeAll(async () => {
  const bytes = await readFile(resolve(__dirname, "../../wasm/engine_wasm_bg.wasm"));
  await init({ module_or_path: await WebAssembly.compile(bytes) });
  const faces = await readIntegrationCards();
  // The meld result also stands under one key per meld card, which carries the
  // meld layout the engine's pair registry is built from.
  const names = Object.keys(faces).filter((key) =>
    key === "mountain" || key === MISHRA.toLowerCase() || key === DRAGON_ENGINE.toLowerCase()
    || key.startsWith(RESULT.toLowerCase()));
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
  useGameStore.setState({ adapter: null });
  useGameStore.getState().reset();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

afterAll(() => {
  adapter?.dispose();
  clear_game_state();
  vi.unstubAllGlobals();
});

function act(action: GameAction, actor: number) {
  expect(submit_action(actor, action).status, action.type).toBe("applied");
}

function engine(): GameState {
  return (JSON.parse(export_game_state_json()) as { state: GameState }).state;
}

/** Passes priority on the engine until `done` holds. */
function passUntil(done: (state: GameState) => boolean) {
  for (let passes = 0; passes < 16; passes += 1) {
    const state = engine();
    if (done(state)) return;
    const { waiting_for: waitingFor } = state;
    if (waitingFor.type !== "Priority") throw new Error(`Expected priority, got ${waitingFor.type}`);
    act({ type: "PassPriority" }, waitingFor.data.player);
  }
  throw new Error(`never got there: ${JSON.stringify(engine().waiting_for)}`);
}

function createCreature(name: string): number {
  const before = new Set(engine().battlefield);
  act({ type: "Debug", data: { type: "CreateCard", data: {
    card_name: name,
    owner: 0,
    zone: "Battlefield",
    run_etb: true,
    nonlegendary: false,
    creation_kind: "Card",
    count: 1,
  } } }, 0);
  const created = engine().battlefield.filter((id) => !before.has(id));
  expect(created, `${name} enters`).toHaveLength(1);
  act({ type: "Debug", data: { type: "SetSummoningSickness", data: { object_id: created[0], sick: false } } }, 0);
  return created[0];
}

/** A three-player game at P0's declare attackers step, Mishra and the Dragon Engine ready. */
function startAtDeclareAttackers(): { mishra: number; dragon: number } {
  const config = { ...formatMetadata("FreeForAll")!.default_config, allow_debug_actions: true };
  const result = initialize_game(
    { player: { main_deck: DECK }, opponent: { main_deck: DECK }, ai_decks: [{ main_deck: DECK }] },
    1,
    config,
    null,
    3,
    0,
  ) as { error?: boolean; reasons?: string[] };
  expect(result.error, result.reasons?.join("; ")).toBeFalsy();
  for (let keeps = 0; keeps < 3; keeps += 1) {
    const { waiting_for: waitingFor } = engine();
    if (waitingFor.type !== "MulliganDecision") break;
    act({ type: "MulliganDecision", data: { choice: { type: "Keep" } } }, waitingFor.data.pending[0].player);
  }
  passUntil((state) => state.phase === "PreCombatMain" && state.stack.length === 0
    && state.waiting_for.type === "Priority" && state.waiting_for.data.player === 0);
  const mishra = createCreature(MISHRA);
  const dragon = createCreature(DRAGON_ENGINE);
  passUntil((state) => state.waiting_for.type === "DeclareAttackers");
  return { mishra, dragon };
}

/** Every forge the overlay has mounted, however briefly, and the most at once. */
const forges = new Set<Element>();
let forgesAtOnce = 0;

function lookForForges() {
  const mounted = document.querySelectorAll('[data-testid="meld-forge-animation"]');
  for (const forge of mounted) forges.add(forge);
  forgesAtOnce = Math.max(forgesAtOnce, mounted.length);
}

/** Runs one update to its commit, and on until anything it started has played. */
async function playOut(update: () => Promise<unknown>) {
  let settled = false;
  let dispatched!: Promise<unknown>;
  await reactAct(async () => {
    dispatched = update().finally(() => { settled = true; });
  });
  lookForForges();
  for (let slice = 0, after = 0; slice < 1200 && after < 200; slice += 1) {
    await reactAct(() => vi.advanceTimersByTimeAsync(50));
    lookForForges();
    if (settled) after += 1;
  }
  expect(settled, "the update settles").toBe(true);
  await dispatched;
}

async function passForAi(seat: number) {
  const proposal = await adapter.getAiActionProposal("Medium", seat);
  expect(proposal).toMatchObject({ actor: seat, action: { type: "PassPriority" } });
  await playOut(() => dispatchAiActionProposal(proposal!));
}

it("forges a deferred meld once, with the attack destination prompt, and not again with the answer", async () => {
  const { mishra, dragon } = startAtDeclareAttackers();

  vi.useFakeTimers();
  usePreferencesStore.setState({ animationSpeedMultiplier: 1, vfxQuality: "minimal" });
  abandonPendingDispatches();
  claimLocalInstallation(adapter);
  useGameStore.setState({ adapter, gameMode: "ai", aiSeatIds: [1, 2] });
  const snapshot = await adapter.getSnapshot();
  useGameStore.getState().commitEngineSnapshot(snapshot);
  expect(bindLocalGame(adapter, snapshot.localPosition)).toBeDefined();
  render(<AnimationOverlay containerRef={{ current: null }} />);

  await playOut(() => dispatchAction({
    type: "DeclareAttackers",
    data: { attacks: [[mishra, { type: "Player", data: 1 }], [dragon, { type: "Player", data: 1 }]] },
  }, 0));
  // Mishra's attack trigger is on the stack; all three players pass to resolve it.
  expect(engine().stack).toHaveLength(1);
  await playOut(() => dispatchAction({ type: "PassPriority" }, 0));
  await passForAi(1);
  expect(forges.size, "nothing has melded yet").toBe(0);
  await passForAi(2);

  // First update: the permanent is on the board and the engine asks where it attacks.
  expect(forges.size, "forges with the update that brings the permanent").toBe(1);
  expect(forgesAtOnce).toBe(1);
  const asked = useGameStore.getState();
  expect(asked.gameState?.objects[mishra]).toMatchObject({ name: RESULT, zone: "Battlefield" });
  expect(asked.waitingFor).toMatchObject({
    type: "MeldAttackTargetChoice",
    data: { player: 0, valid_targets: [{ type: "Player", data: 1 }, { type: "Player", data: 2 }] },
  });

  await playOut(() => dispatchAction(
    { type: "ChooseEntryAttackTarget", data: { target: { type: "Player", data: 2 } } },
    0,
  ));

  // Second update: the attack is complete, and no second forge played.
  expect(forges.size, "forges after the answer").toBe(1);
  expect(forgesAtOnce).toBe(1);
  const answered = useGameStore.getState();
  expect(answered.waitingFor?.type).not.toBe("MeldAttackTargetChoice");
  expect(answered.gameState?.objects[mishra]).toMatchObject({ name: RESULT, tapped: true });
  expect(engine().combat?.attackers).toEqual(expect.arrayContaining([
    expect.objectContaining({ object_id: mishra, attack_target: { type: "Player", data: 2 } }),
  ]));
}, 120_000);
