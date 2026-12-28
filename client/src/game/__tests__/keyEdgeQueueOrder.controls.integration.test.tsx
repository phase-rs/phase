import "fake-indexeddb/auto";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterAll, afterEach, beforeAll, expect, it, vi } from "vitest";

import init, { export_game_state_json, initialize_game, submit_action } from "@wasm/engine";
import type { GameAction, LocalMutationResult, TrustedGameStateEnvelope } from "../../adapter/types";
import { WasmAdapter } from "../../adapter/wasm-adapter";
import { OpponentHud } from "../../components/hud/OpponentHud";
import { ManaPaymentUI } from "../../components/mana/ManaPaymentUI";
import { formatMetadata } from "../../data/formatRegistry";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useUiStore } from "../../stores/uiStore";
import { readIntegrationCards } from "../../test/helpers/integrationCards";
import { useKeyboardShortcuts } from "../../hooks/useKeyboardShortcuts";
import { useAppNotificationStore } from "../../stores/appToastStore";
import { dispatchAction, dispatchActionForGameSession, isDispatchIdle } from "../dispatch";

let adapter: WasmAdapter;
type KeyEdge = Extract<GameAction, { type: "SetLoopRecordingKey" }>;
const HELD: KeyEdge = { type: "SetLoopRecordingKey", data: { key: { Held: { scope: "AllTurns" } } } };
const RELEASED: KeyEdge = { type: "SetLoopRecordingKey", data: { key: "Released" } };
const EDGES = [JSON.stringify(HELD), JSON.stringify(RELEASED)];
const pass: GameAction = { type: "PassPriority" };
const trusted = () => JSON.parse(export_game_state_json()) as TrustedGameStateEnvelope;
const pinnedUnits = () =>
  (trusted().state as unknown as { pending_cast?: { pinned_pool_units?: number[] } }).pending_cast?.pinned_pool_units ?? [];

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

/** Player 0 casts Shock ("Shock deals 2 damage to any target.") with `reds` red mana floating. */
function castShock(manual: boolean, reds: number) {
  startTournamentMain();
  debug({ type: "CreateCard", data: { card_name: "Shock", owner: 0, zone: "Hand", run_etb: false, nonlegendary: false, creation_kind: "Card", count: 1 } });
  debug({ type: "AddMana", data: { player_id: 0, mana: Array(reds).fill("Red") } });
  const s = trusted().state;
  const shock = s.players[0].hand.find((id: number) => s.objects[id].name === "Shock")!;
  apply(0, { type: "CastSpell", data: { object_id: shock, card_id: shock, targets: [], ...(manual ? { payment_mode: { type: "Manual" } } : {}) } } as GameAction);
  if (manual) apply(0, { type: "ChooseTarget", data: { target: { Player: 1 } } } as GameAction);
}

type TrustedObjects = Record<string, { name: string; zone: string }>;
const objects = () => trusted().state.objects as unknown as TrustedObjects;
const named = (name: string) => Number(Object.entries(objects()).find(([, o]) => o.name === name)![0]);
const poolSources = () => {
  const s = trusted().state as unknown as { objects: TrustedObjects; players: Array<{ mana_pool: { mana: Array<{ source_id: number }> } }> };
  return s.players[0].mana_pool.mana.map((unit) => s.objects[unit.source_id].name);
};

/** Creates `cards` for player 0, taps each of `tapped` ("{T}: Add {C}." / "{T}: Add {C}{C}."), then casts Mind Stone ({2}) with manual payment. */
function castMindStone(cards: Array<[string, string]>, tapped: string[]) {
  startTournamentMain();
  for (const [card_name, zone] of cards) {
    debug({ type: "CreateCard", data: { card_name, owner: 0, zone, run_etb: false, nonlegendary: false, creation_kind: "Card", count: 1 } });
  }
  for (const name of tapped) apply(0, { type: "ActivateAbility", data: { source_id: named(name), ability_index: 0 } } as GameAction);
  const stone = named("Mind Stone");
  apply(0, { type: "CastSpell", data: { object_id: stone, card_id: stone, targets: [], payment_mode: { type: "Manual" } } } as GameAction);
}

function KeyboardHarness() {
  useKeyboardShortcuts();
  return null;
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

/** Presses the key, releases it while the press's reply is held, uses `control`, then lets everything settle. */
async function pressReleaseThen(control: () => void) {
  const press = holdThePress();
  try {
    const { gameSessionGeneration } = useGameStore.getState();
    const held = dispatchActionForGameSession(HELD, adapter, gameSessionGeneration);
    await within(press.reached, "the press reaching the engine");
    const released = dispatchActionForGameSession(RELEASED, adapter, gameSessionGeneration);
    act(() => control());
    press.release();
    await within(Promise.all([held, released]), "the key edges");
    await vi.waitFor(() => expect(isDispatchIdle()).toBe(true), { timeout: 8_000 });
    return press;
  } finally {
    press.restore();
  }
}

beforeAll(async () => {
  const bytes = await readFile(resolve(__dirname, "../../wasm/engine_wasm_bg.wasm"));
  await init({ module_or_path: await WebAssembly.compile(bytes) });
  const faces = await readIntegrationCards();
  const cards = JSON.stringify(Object.fromEntries(["plains", "shock", "wastes", "sol ring", "mind stone"].map((name) => [name, faces[name]])));
  vi.stubGlobal("Worker", undefined);
  vi.stubGlobal("fetch", async () => new Response(cards));
  adapter = new WasmAdapter();
  await adapter.initialize();
  await adapter.warmCardDatabase();
  usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
  useGameStore.setState({ gameMode: "local" });
}, 120_000);

afterEach(() => cleanup());

afterAll(() => {
  adapter?.dispose();
  vi.unstubAllGlobals();
});

it("sends a target picked on the opponent's plate after the key's release behind that release", async () => {
  castShock(false, 1);
  expect(trusted().state.waiting_for.type).toBe("TargetSelection");
  await expect(useGameStore.getState().resumeGame("controls-target", adapter, trusted())).resolves.toBe("installed");
  useUiStore.setState({ focusedOpponent: 1 });
  render(<OpponentHud />);
  const plate = screen.getAllByRole("button").find((button) => /Opp/.test(button.getAttribute("aria-label") ?? button.textContent ?? ""));
  expect(plate).toBeDefined();

  const press = await pressReleaseThen(() => fireEvent.click(plate!));

  expect(press.sent).toEqual([...EDGES, "ChooseTarget"]);
  expect(trusted().state.waiting_for.type).not.toBe("TargetSelection");
}, 60_000);

it.each([
  { fill: false, pins: 1 },
  { fill: true, pins: 2 },
])("sends each pool pin of a chip click (fill $fill) after the key's release, behind that release", async ({ fill, pins }) => {
  castShock(true, 2);
  await expect(useGameStore.getState().resumeGame(`controls-pin-${pins}`, adapter, trusted())).resolves.toBe("installed");
  // The pin is no enumerated legal action, so only the unchanged decision can admit it.
  expect(useGameStore.getState().legalActions.map((action) => action.type)).toEqual(["PassPriority", "CancelCast"]);
  render(<ManaPaymentUI />);
  const chip = screen.getAllByRole("button").find((button) => button.getAttribute("aria-pressed") === "false");
  expect(chip).toBeDefined();

  const press = await pressReleaseThen(() => fireEvent.click(chip!, { shiftKey: fill }));

  expect(press.idsAtSend[1]).toEqual(press.idsAtSend[0]);
  expect(press.sent).toEqual([...EDGES, ...Array<string>(pins).fill("SpendPoolMana")]);
  expect(pinnedUnits()).toHaveLength(pins);
}, 60_000);

it.each(["pay", "key"] as const)("sends a Sol Ring fill's pins ahead of a %s made while its first pin is held", async (later) => {
  castMindStone([["Wastes", "Battlefield"], ["Sol Ring", "Battlefield"], ["Mind Stone", "Hand"]], ["Wastes", "Sol Ring"]);
  expect(poolSources()).toEqual(["Wastes", "Sol Ring", "Sol Ring"]);
  await expect(useGameStore.getState().resumeGame(`controls-fill-${later}`, adapter, trusted())).resolves.toBe("installed");
  render(<ManaPaymentUI />);
  const hold = holdThePress();
  try {
    fireEvent.click(screen.getByTitle("Sol Ring"), { shiftKey: true });
    await within(hold.reached, "the first pin reaching the engine");
    const { gameSessionGeneration } = useGameStore.getState();
    const edge = later === "pay"
      ? act(() => fireEvent.click(screen.getByRole("button", { name: "Pay" })))
      : dispatchActionForGameSession(HELD, adapter, gameSessionGeneration);
    hold.release();
    await within(Promise.resolve(edge), "the later action");
    await vi.waitFor(() => expect(isDispatchIdle()).toBe(true), { timeout: 8_000 });
  } finally {
    hold.restore();
  }

  if (later === "pay") {
    expect(hold.sent).toEqual(["SpendPoolMana", "SpendPoolMana", "PassPriority"]);
    expect(poolSources()).toEqual(["Wastes"]);
    expect(objects()[named("Mind Stone")].zone).toBe("Stack");
  } else {
    expect(hold.sent).toEqual(["SpendPoolMana", "SpendPoolMana", JSON.stringify(HELD)]);
  }
}, 60_000);

it("sends every tap of the T mana shortcut ahead of a Pay made while its first tap is held", async () => {
  castMindStone([["Wastes", "Battlefield"], ["Wastes", "Battlefield"], ["Sol Ring", "Battlefield"], ["Mind Stone", "Hand"]], []);
  await expect(useGameStore.getState().resumeGame("controls-t", adapter, trusted())).resolves.toBe("installed");
  expect(useGameStore.getState().manaPaymentShortcutActions).toHaveLength(2);
  render(<><KeyboardHarness /><ManaPaymentUI /></>);
  const hold = holdThePress();
  try {
    act(() => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "T" })); });
    await within(hold.reached, "the first tap reaching the engine");
    act(() => fireEvent.click(screen.getByRole("button", { name: "Pay" })));
    hold.release();
    await vi.waitFor(() => expect(isDispatchIdle()).toBe(true), { timeout: 8_000 });
  } finally {
    hold.restore();
  }

  expect(hold.sent).toEqual(["TapLandForMana", "TapLandForMana", "PassPriority"]);
}, 60_000);

const mindStoneBoard = () => castMindStone([["Wastes", "Battlefield"], ["Sol Ring", "Battlefield"], ["Mind Stone", "Hand"]], ["Wastes", "Sol Ring"]);

/** Uses `first`, then `later` while first's engine reply is held, lets it settle, then uses `after`; returns every sent action. */
async function holdFirstThen(first: () => void, later: () => void, after = () => {}) {
  useAppNotificationStore.getState().clearNotification();
  const hold = holdThePress();
  try {
    act(() => first());
    await within(hold.reached, "the first action reaching the engine");
    act(() => later());
    hold.release();
    await vi.waitFor(() => expect(isDispatchIdle()).toBe(true), { timeout: 8_000 });
    act(() => after());
    await vi.waitFor(() => expect(isDispatchIdle()).toBe(true), { timeout: 8_000 });
  } finally {
    hold.restore();
  }
  return hold.sent;
}

it("pays with both Sol Ring mana when its chip is Shift-clicked while a click on it awaits its reply", async () => {
  mindStoneBoard();
  await expect(useGameStore.getState().resumeGame("controls-click-fill", adapter, trusted())).resolves.toBe("installed");
  render(<ManaPaymentUI />);

  const sent = await holdFirstThen(() => fireEvent.click(screen.getByTitle("Sol Ring")), () => {
    fireEvent.click(screen.getByTitle("Sol Ring"), { shiftKey: true });
    fireEvent.click(screen.getByRole("button", { name: "Pay" }));
  });

  expect(sent).toEqual(["SpendPoolMana", "SpendPoolMana", "PassPriority"]);
  expect(poolSources()).toEqual(["Wastes"]);
  expect(objects()[named("Mind Stone")].zone).toBe("Stack");
}, 60_000);

it("pays with a Sol Ring unit clicked first and the other picked by a later fill, each sent once", async () => {
  mindStoneBoard();
  await expect(useGameStore.getState().resumeGame("controls-later-pin", adapter, trusted())).resolves.toBe("installed");
  render(<ManaPaymentUI />);
  const solRing = named("Sol Ring");
  const solRingPips = useGameStore.getState().gameState!.players[0].mana_pool.mana
    .filter((unit) => unit.source_id === solRing).map((unit) => unit.pip_id);
  expect(solRingPips).toHaveLength(2);

  const sent = await holdFirstThen(
    () => { void dispatchAction({ type: "SpendPoolMana", data: { pip_id: solRingPips[1] } }); },
    () => fireEvent.click(screen.getByTitle("Sol Ring"), { shiftKey: true }),
    () => fireEvent.click(screen.getByRole("button", { name: "Pay" })),
  );

  expect(sent).toEqual(["SpendPoolMana", "SpendPoolMana", "PassPriority"]);
  expect(poolSources()).toEqual(["Wastes"]);
  expect(objects()[named("Mind Stone")].zone).toBe("Stack");
  expect(useAppNotificationStore.getState().notification).toBeNull();
}, 60_000);

it("pins every pool unit when a Sol Ring fill is Shift-clicked while a click on the Wastes chip awaits its reply", async () => {
  mindStoneBoard();
  await expect(useGameStore.getState().resumeGame("controls-cross-fill", adapter, trusted())).resolves.toBe("installed");
  render(<ManaPaymentUI />);
  const poolPips = useGameStore.getState().gameState!.players[0].mana_pool.mana.map((unit) => unit.pip_id);

  const sent = await holdFirstThen(
    () => fireEvent.click(screen.getByTitle("Wastes")),
    () => fireEvent.click(screen.getByTitle("Sol Ring"), { shiftKey: true }),
  );

  expect(sent).toEqual(["SpendPoolMana", "SpendPoolMana", "SpendPoolMana"]);
  expect(new Set(pinnedUnits())).toEqual(new Set(poolPips));
}, 60_000);

it.each([
  { name: "Pay", stone: "Stack" },
  { name: "Cancel", stone: "Hand" },
])("sends nothing of a Sol Ring fill Shift-clicked while $name awaits its reply", async ({ name, stone }) => {
  mindStoneBoard();
  await expect(useGameStore.getState().resumeGame(`controls-fill-after-${name}`, adapter, trusted())).resolves.toBe("installed");
  render(<ManaPaymentUI />);

  const sent = await holdFirstThen(
    () => fireEvent.click(screen.getByRole("button", { name })),
    () => fireEvent.click(screen.getByTitle("Sol Ring"), { shiftKey: true }),
  );

  expect(sent).toEqual([name === "Pay" ? "PassPriority" : "CancelCast"]);
  expect(useAppNotificationStore.getState().notification).toBeNull();
  expect(objects()[named("Mind Stone")].zone).toBe(stone);
}, 60_000);

it("sends the rest of the T mana shortcut pressed while a board tap awaits its reply", async () => {
  castMindStone([["Wastes", "Battlefield"], ["Wastes", "Battlefield"], ["Sol Ring", "Battlefield"], ["Mind Stone", "Hand"]], []);
  await expect(useGameStore.getState().resumeGame("controls-tap-then-t", adapter, trusted())).resolves.toBe("installed");
  const boardTap = useGameStore.getState().legalActionsByObject[named("Wastes")]?.[0];
  expect(boardTap?.type).toBe("TapLandForMana");
  render(<><KeyboardHarness /><ManaPaymentUI /></>);

  const sent = await holdFirstThen(() => { void dispatchAction(boardTap!); }, () => {
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "T" }));
    fireEvent.click(screen.getByRole("button", { name: "Pay" }));
  });

  expect(sent).toEqual(["TapLandForMana", "TapLandForMana", "PassPriority"]);
}, 60_000);
