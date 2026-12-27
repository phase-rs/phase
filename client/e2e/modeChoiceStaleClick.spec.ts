/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import type { FormatMetadata, GameAction, GameState, LocalMutationRequest } from "../src/adapter/types.ts";
import * as engine from "../src/wasm/engine_wasm.js";

const database = Object.fromEntries(["mountain", "boros charm"].map((key) => {
  const line = readFileSync(new URL(`../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`, import.meta.url), "utf8")
    .split("\n").find((entry) => entry.startsWith(`{"key":${JSON.stringify(key)},`))!;
  const entry: { card: unknown } = JSON.parse(line);
  return [key, entry.card];
}));
let checkpoint: string;

test.beforeAll(async () => {
  // Put the printed spell and its mana in a real game, then let WASM open the
  // prompt. The save includes the unfinished cast that a real Cancel reverses.
  await engine.default({ module_or_path: readFileSync(new URL("../src/wasm/engine_wasm_bg.wasm", import.meta.url)) });
  engine.load_card_database(new TextEncoder().encode(JSON.stringify(database)));
  const freeform = (engine.getFormatRegistry() as FormatMetadata[]).find((format) => format.format === "Freeform")!;
  const deck = { main_deck: Array<string>(60).fill("Mountain"), sideboard: [], commander: [] };
  engine.initialize_game({ player: deck, opponent: deck, ai_decks: [] }, 42,
    { ...freeform.default_config, allow_debug_actions: true }, { match_type: "Bo1" }, 2, 0);
  const state = () => {
    const save: { state: GameState } = JSON.parse(engine.export_game_state_json());
    return save.state;
  };
  const submit = (actor: number, action: GameAction) => {
    expect(engine.submit_action(actor, action), JSON.stringify(action)).toMatchObject({ status: "applied" });
  };
  for (const seat of [0, 1]) submit(seat, { type: "MulliganDecision", data: { choice: { type: "Keep" } } });
  for (let step = 0; step < 16; step += 1) {
    const { waiting_for, phase } = state();
    if (waiting_for.type !== "Priority") throw new Error(`Unexpected opening prompt: ${waiting_for.type}`);
    if (phase === "PreCombatMain" && waiting_for.data.player === 0) break;
    submit(waiting_for.data.player, { type: "PassPriority" });
  }
  expect(state()).toMatchObject({ phase: "PreCombatMain", waiting_for: { type: "Priority", data: { player: 0 } } });
  submit(0, { type: "Debug", data: { type: "CreateCard", data: {
    card_name: "Boros Charm", owner: 0, zone: "Hand", run_etb: false, nonlegendary: false, creation_kind: "Card", count: 1,
  } } });
  submit(0, { type: "Debug", data: { type: "AddMana", data: { player_id: 0, mana: ["Red", "White"] } } });
  const { objects, players } = state();
  const spell = players[0].hand.find((id) => objects[id].name === "Boros Charm")!;
  submit(0, { type: "CastSpell", data: { object_id: spell, card_id: objects[spell].card_id, targets: [] } });
  expect(state().waiting_for).toMatchObject({ type: "ModeChoice", data: { player: 0, pending_cast: { object_id: spell } } });
  checkpoint = engine.export_game_state_json();
});

type ClickSample = { trusted: boolean; inBounds: boolean; reachedCancel: boolean; opacity: number };
type Observation = Window & { cancelRequests: number; modeClicks: ClickSample[]; heldFade?: Animation };

async function loadChoice(page: Page) {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(() => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 1,
        pacingMultipliers: { effects: 1, combat: 1, banners: 1 }, priorityPassingMode: "FullControl",
        masterVolume: 0, sfxVolume: 0, musicVolume: 0, boardBackground: "none",
      },
    }));
    const observed = window as unknown as Observation;
    observed.cancelRequests = 0;
    observed.modeClicks = [];
    // Observe sends, not successful engine replies: a refusal wouldn't prove
    // the stale input never reached the game. Don't replace the WASM adapter.
    type PostArguments = [message: unknown, options?: Transferable[] | StructuredSerializeOptions];
    const send = Worker.prototype.postMessage as (...args: PostArguments) => void;
    Worker.prototype.postMessage = function (this: Worker, ...args: PostArguments) {
      send.apply(this, args);
      const message = args[0] as { type?: string; request?: LocalMutationRequest; action?: GameAction } | null;
      const command = message?.type === "mutateLocal" ? message.request?.command : undefined;
      const action = command?.kind === "action" ? command.action : message?.type === "submitAction" ? message.action : undefined;
      if (action?.type === "CancelCast") observed.cancelRequests += 1;
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(checkpoint);
  await page.getByRole("button", { name: "Load", exact: true }).click();
}

// PR #12123 review F2: ModeChoiceModal's jsdom exit assertion never sent a
// pointer input. Only a browser can show whether the fading Cancel takes it.
test("Boros Charm Cancel submits only while the mode choice is live", { tag: "@smoke" }, async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await loadChoice(page);
  const dialog = page.getByRole("dialog", { name: "Choose 1", exact: true });
  await expect(dialog.getByText("Permanents you control gain indestructible until end of turn.", { exact: true })).toBeVisible();
  const button = await dialog.getByRole("button", { name: "Cancel", exact: true }).elementHandle();
  const opacity = () => button.evaluate((cancel) => {
    const overlay = cancel.closest("[data-card-preview-dock]");
    return overlay ? Number(getComputedStyle(overlay).opacity) : 0;
  });
  await expect.poll(opacity).toBe(1);
  await button.evaluate((cancel) => {
    const overlay = cancel.closest("[data-card-preview-dock]")!;
    // Sample the actual hit at each trusted click, while the same Cancel node
    // is still laid out. A click after removal is not an exit-animation test.
    document.addEventListener("click", (event) => {
      const { left, right, top, bottom } = cancel.getBoundingClientRect();
      const observed = window as unknown as Observation;
      observed.modeClicks.push({
        trusted: event.isTrusted,
        inBounds: cancel.isConnected && event.clientX >= left && event.clientX <= right
          && event.clientY >= top && event.clientY <= bottom,
        reachedCancel: event.composedPath().includes(cancel),
        opacity: cancel.isConnected ? Number(getComputedStyle(overlay).opacity) : 0,
      });
    }, { capture: true });
    // Hold the overlay's next animation, its exit fade, half way. A slow runner
    // can look at the page less often than the whole fade lasts.
    const animate = Element.prototype.animate;
    Element.prototype.animate = function (this: Element, ...args: Parameters<Element["animate"]>) {
      const animation = animate.apply(this, args);
      const observed = window as unknown as Observation;
      if (this === overlay && !observed.heldFade) {
        observed.heldFade = animation;
        // After the motion library has finished setting it up, before any frame.
        queueMicrotask(() => {
          animation.pause();
          animation.currentTime = Number(animation.effect!.getComputedTiming().duration) / 2;
        });
      }
      return animation;
    };
  });
  const box = (await button.boundingBox())!;
  const x = box.x + box.width / 2;
  const y = box.y + box.height / 2;
  const cancelRequests = () => page.evaluate(() => {
    const observed = window as unknown as Observation;
    return observed.cancelRequests;
  });
  expect(await cancelRequests()).toBe(0);
  await page.mouse.click(x, y);
  await expect.poll(cancelRequests, { intervals: [20] }).toBe(1);
  await expect.poll(async () => {
    const current = await opacity();
    return current > 0 && current < 1;
  }, { intervals: [20], message: "the departing dialog's fade is held half way" }).toBe(true);
  await page.mouse.click(x, y);

  const [live, departing] = await page.evaluate(() => {
    const observed = window as unknown as Observation;
    return observed.modeClicks;
  });
  expect(live).toEqual({ trusted: true, inBounds: true, reachedCancel: true, opacity: 1 });
  expect(departing).toMatchObject({ trusted: true, inBounds: true, reachedCancel: false });
  expect(departing.opacity).toBeGreaterThan(0);
  expect(departing.opacity).toBeLessThan(1);
  await page.evaluate(() => (window as unknown as Observation).heldFade!.play());
  await expect.poll(() => button.evaluate((cancel) => cancel.isConnected)).toBe(false);
  expect(await cancelRequests()).toBe(1);
});
