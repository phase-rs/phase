/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

import type { FormatMetadata, GameAction, GameState } from "../src/adapter/types.ts";
import { gameObjectFactory } from "../src/test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../src/test/factories/gameStateFactory.ts";
import * as engine from "../src/wasm/engine_wasm.js";

// The discard choice, restored through the shipped Load Game State UI and real
// WASM adapter, so the tiles are measured as the browser lays them out.
const envelope: unknown = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"));
if (!envelope || typeof envelope !== "object" || !("data" in envelope)
  || !envelope.data || typeof envelope.data !== "object" || !("state" in envelope.data)
  || !envelope.data.state || typeof envelope.data.state !== "object") {
  throw new Error("StateUpdate contract fixture has no state");
}
const contractState = envelope.data.state;
const BASICS = ["Plains", "Island", "Swamp", "Mountain", "Forest"];
// Load the actual parsed card definitions, including Mountain's mana ability
// and Faithless Looting's "Draw two cards, then discard two cards."
const database = Object.fromEntries([...BASICS, "Faithless Looting"].map((name) => {
  const key = name.toLowerCase();
  const entry = JSON.parse(readFileSync(new URL(`../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`, import.meta.url), "utf8")
    .split("\n").find((line) => line.startsWith(`{"key":${JSON.stringify(key)},`))!) as {
      card: { name: string; oracle_text: string | null };
    };
  return [key, entry.card];
}));

let legalSevenCardSave: string;
test.beforeAll(async () => {
  // Generate the save using the shipped engine, not a hand-authored waiting
  // state. Node and the browser each load their own WASM instance.
  await engine.default({ module_or_path: readFileSync(new URL("../src/wasm/engine_wasm_bg.wasm", import.meta.url)) });
  engine.load_card_database(new TextEncoder().encode(JSON.stringify(database)));
  const formats = engine.getFormatRegistry() as FormatMetadata[];
  const legacy = formats.find((format) => format.format === "Legacy");
  expect(legacy).toBeDefined();
  const deck = {
    main_deck: [...Array<string>(56).fill("Mountain"), ...Array<string>(4).fill("Faithless Looting")],
    sideboard: [], commander: [],
  };
  const initial = engine.initialize_game({ player: deck, opponent: deck, ai_decks: [] }, 5, legacy!.default_config, { match_type: "Bo1" }, 2, 0) as { error?: boolean };
  expect(initial.error).not.toBe(true);
  const readState = () => {
    const envelope = JSON.parse(engine.export_game_state_json()) as { state: GameState };
    return envelope.state;
  };
  const submit = (actor: number, action: GameAction) => {
    const outcome = engine.submit_action(actor, action) as { status?: string };
    expect(outcome.status, JSON.stringify(action)).toBe("applied");
  };
  for (const seat of [0, 1]) {
    const opening = readState();
    expect(opening.waiting_for).toMatchObject({
      type: "MulliganDecision",
      data: { pending: expect.arrayContaining([expect.objectContaining({ player: seat, phase: { type: "Declare" } })]) },
    });
    expect(opening.players[seat].hand).toHaveLength(7);
    submit(seat, { type: "MulliganDecision", data: { choice: { type: "Keep" } } });
  }
  for (let step = 0; readState().phase !== "PreCombatMain" && step < 16; step += 1) {
    const state = readState();
    if (state.waiting_for.type !== "Priority") throw new Error(`Unexpected opening prompt: ${state.waiting_for.type}`);
    submit(state.waiting_for.data.player, { type: "PassPriority" });
  }
  const kept = readState();
  expect(kept.phase).toBe("PreCombatMain");
  expect(kept.active_player).toBe(0);
  expect(kept.players[0].hand).toHaveLength(7);
  const landActions = engine.get_legal_actions_js() as { actions: GameAction[] };
  const land = landActions.actions.find((action) =>
    action.type === "PlayLand" && kept.objects[action.data.object_id]?.name === "Mountain",
  );
  expect(land).toBeDefined();
  submit(0, land!);
  const afterLand = readState();
  const castActions = engine.get_legal_actions_js() as { actions: GameAction[] };
  const cast = castActions.actions.find((action) =>
    action.type === "CastSpell" && afterLand.objects[action.data.object_id]?.name === "Faithless Looting",
  );
  expect(cast).toBeDefined();
  submit(0, cast!);
  const beforeDraw = readState();
  expect(beforeDraw.players[0].hand).toHaveLength(5);
  for (let step = 0; readState().waiting_for.type === "Priority" && step < 4; step += 1) {
    const waiting = readState().waiting_for;
    if (waiting.type === "Priority") submit(waiting.data.player, { type: "PassPriority" });
  }
  const paused = readState();
  expect(paused.waiting_for).toMatchObject({ type: "DiscardChoice", data: { player: 0, count: 2, cards: expect.any(Array) } });
  if (paused.waiting_for.type !== "DiscardChoice") throw new Error("Faithless Looting did not reach its discard instruction");
  expect(paused.waiting_for.data.cards).toHaveLength(7);
  expect(paused.players[0].hand).toEqual(paused.waiting_for.data.cards);
  expect(paused.players[0].library).toHaveLength(beforeDraw.players[0].library.length - 2);
  expect(paused.objects[paused.waiting_for.data.source_id!]).toMatchObject({ name: "Faithless Looting", zone: "Stack" });
  legalSevenCardSave = engine.export_game_state_json();
});

function discardPrompt(count: number) {
  const cards = Array.from({ length: count }, (_, index) => {
    const name = BASICS[index % BASICS.length];
    return gameObjectFactory.land().inHand().ownedBy(0).named(name).withId(10 + index).params({
      card_id: index + 1, card_types: { supertypes: ["Basic"], core_types: ["Land"], subtypes: [name] },
    }).build();
  });
  const ids = cards.map((card) => card.id);
  // Larger sets only exercise grid density; the seven-card regressions below
  // always restore the engine-produced Faithless Looting save instead.
  return {
    ...contractState,
    ...gameStateFactory.withPlayers({ id: 0, hand: ids }, 1)
      .withObjects(...cards)
      .params({ phase: "Cleanup" })
      .waitingFor({ type: "DiscardToHandSize", data: { player: 0, count: count - 7, cards: ids } })
      .build(),
  };
}

async function loadDiscard(page: Page, count: number) {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(() => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: { language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0, boardBackground: "none" },
    }));
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(count === 7 ? legalSevenCardSave : JSON.stringify(discardPrompt(count)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  const tiles = page.getByRole("dialog").locator(".grid > button");
  await expect(tiles).toHaveCount(count);
  return tiles;
}

/** The first tile's laid-out width, once its entrance has settled. */
const tileWidth = (tiles: Awaited<ReturnType<typeof loadDiscard>>) =>
  () => tiles.first().evaluate((tile) => (tile as HTMLElement).offsetWidth);

test("a seven-card discard shows large cards that grow with the screen", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const tiles = await loadDiscard(page, 7);
  await expect.poll(tileWidth(tiles)).toBe(170);
  await page.setViewportSize({ width: 3840, height: 2160 });
  await expect.poll(tileWidth(tiles)).toBe(340);
  // offsetWidth alone misses overlapping 340px buttons in undersized tracks.
  // Wait for their entrance transforms too, then inspect the painted bounds.
  await expect.poll(() => tiles.evaluateAll((elements) =>
    Math.min(...elements.map((element) => element.getBoundingClientRect().width)),
  )).toBeGreaterThanOrEqual(339.99);
  const boxes = await tiles.evaluateAll((elements) => elements.map((element) => {
    const { left, right, top, bottom } = element.getBoundingClientRect();
    return { left, right, top, bottom };
  }));
  let rowCount = 1;
  let neighbours = 0;
  for (let index = 1; index < boxes.length; index += 1) {
    const previous = boxes[index - 1];
    const current = boxes[index];
    if (Math.abs(current.top - previous.top) < 1) {
      neighbours += 1;
      expect(previous.right).toBeLessThanOrEqual(current.left + 0.01);
    } else {
      rowCount += 1;
      expect(previous.bottom).toBeLessThanOrEqual(current.top + 0.01);
    }
  }
  expect(rowCount).toBeGreaterThan(1);
  expect(neighbours).toBeGreaterThan(0);
});

test("a thirty-card choice keeps compact cards and never scrolls sideways", async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 1366 });
  const tiles = await loadDiscard(page, 30);
  await expect.poll(tileWidth(tiles)).toBe(116);
  const sideways = await tiles.first().evaluate((tile) => {
    const scroller = tile.closest(".overflow-y-auto") as HTMLElement;
    return scroller.scrollWidth - scroller.clientWidth;
  });
  expect(sideways).toBeLessThanOrEqual(0);
});

// The width a whole seven-card set is known to fit at: above 92px, a fallback to
// 92px is a regression. Nothing above 92px fits at 640x360. The 6px allowance
// covers chrome differences and stays well above the fallback.
for (const viewport of [
  { width: 1366, height: 768, fitted: 147 }, { width: 1024, height: 768, fitted: 147 },
  { width: 640, height: 360, fitted: 92 }, { width: 1024, height: 360, fitted: 102 },
]) {
  test(`legal Faithless Looting discard fits complete cards or the 92px fallback at ${viewport.width}x${viewport.height}`, async ({ page }) => {
    const errors: string[] = [];
    page.on("pageerror", (error) => errors.push(error.message));
    await page.setViewportSize(viewport);
    const tiles = await loadDiscard(page, 7);
    await expect.poll(async () => Math.abs(await tileWidth(tiles)() - viewport.fitted)).toBeLessThanOrEqual(6);
    // Check regrouping and the keep counter as well as the initial layout.
    for (const mode of ["initial", "grouped", "keep", "ungrouped"] as const) {
      if (mode === "grouped") await page.getByRole("combobox", { name: "Group", exact: true }).selectOption("type");
      if (mode === "keep") await page.getByRole("button", { name: "Keep instead", exact: true }).click();
      if (mode === "ungrouped") {
        await page.getByRole("combobox", { name: "Sort", exact: true }).selectOption("name");
        await page.getByRole("combobox", { name: "Group", exact: true }).selectOption("none");
      }
      await expect.poll(() => tiles.first().evaluate((tile) =>
        new DOMMatrix(getComputedStyle(tile).transform).isIdentity,
      )).toBe(true);
      await expect.poll(() => tiles.evaluateAll((elements) => {
        const scroller = elements[0].closest(".overflow-y-auto") as HTMLElement;
        const body = scroller.closest(".thin-scrollbar") as HTMLElement;
        const port = scroller.getBoundingClientRect();
        const outer = body.getBoundingClientRect();
        const fits = elements.every((element) => {
          const card = element.getBoundingClientRect();
          return card.left >= port.left && card.right <= port.left + scroller.clientWidth + 0.01
            && card.top >= Math.max(port.top, outer.top) - 0.01
            && card.bottom <= Math.min(port.top + scroller.clientHeight, outer.top + body.clientHeight) + 0.01;
        });
        const noScroll = [scroller, body].every((element) =>
          element.scrollHeight <= element.clientHeight && element.scrollWidth <= element.clientWidth,
        );
        const floor = elements.every((element) => Math.abs((element as HTMLElement).offsetWidth - 92) < 0.01);
        return window.innerHeight === 360 ? (fits && noScroll) || floor : fits && noScroll;
      })).toBe(true);
    }
    expect(errors).toEqual([]);
    if (viewport.height === 360) {
      // At either side of lg, a short screen must admit a complete card even
      // when fitting the whole set requires falling back to 92px and scrolling.
      for (const tile of await tiles.all()) {
        await tile.scrollIntoViewIfNeeded();
        await expect.poll(() => tile.evaluate((element) => {
          const scroller = element.closest(".overflow-y-auto") as HTMLElement;
          const card = element.getBoundingClientRect();
          const port = scroller.getBoundingClientRect();
          return card.top >= port.top - 0.01 && card.bottom <= port.top + scroller.clientHeight + 0.01
            && card.left >= port.left - 0.01 && card.right <= port.left + scroller.clientWidth + 0.01;
        })).toBe(true);
      }
    }
  });
}

for (const count of [7, 13]) {
  test(`a ${count}-card choice keeps a 92px floor at 320px without horizontal scrolling`, async ({ page }) => {
    await page.setViewportSize({ width: 320, height: 844 });
    const tiles = await loadDiscard(page, count);
    await expect.poll(() => tiles.evaluateAll((elements) =>
      Math.min(...elements.map((element) => element.getBoundingClientRect().width)),
    )).toBeGreaterThanOrEqual(91.99);
    const overflow = await tiles.first().evaluate((tile) => {
      const scroller = tile.closest(".overflow-y-auto") as HTMLElement;
      // The grid and the page: the dialog itself holds the peek tab, which
      // overhangs its edge by design.
      return [scroller, document.documentElement].map((element) => element.scrollWidth - element.clientWidth);
    });
    for (const sideways of overflow) expect(sideways).toBeLessThanOrEqual(0);
  });
}

test("resizing refits the cards without a ResizeObserver loop error, with classic scrollbars", async ({ playwright, baseURL }) => {
  // Headless Chromium hides scrollbars by default; the loop needs one that takes
  // width. Keep the config's service-worker block, which `page.route` depends on.
  const browser = await playwright.chromium.launch({ ignoreDefaultArgs: ["--hide-scrollbars"] });
  try {
    const page = await browser.newPage({ baseURL, serviceWorkers: "block", viewport: { width: 640, height: 360 } });
    await page.addInitScript(() => {
      const messages: string[] = [];
      Object.assign(window, { resizeErrors: messages });
      window.addEventListener("error", (event) => messages.push(event.message));
    });
    const tiles = await loadDiscard(page, 7);
    const scrollbarWidth = () => tiles.first().evaluate((tile) => {
      const scroller = tile.closest(".overflow-y-auto") as HTMLElement;
      return scroller.offsetWidth - scroller.clientWidth;
    });
    // Too short for the set: the grid scrolls, behind a scrollbar that takes width.
    await expect.poll(scrollbarWidth).toBeGreaterThan(0);
    for (const [width, height, fitted] of [[1366, 768, 147], [1440, 900, 170], [1366, 768, 147], [1024, 360, 102]]) {
      await page.setViewportSize({ width, height });
      await expect.poll(async () => Math.abs(await tileWidth(tiles)() - fitted)).toBeLessThanOrEqual(6);
      // The fit removes the scrollbar, and any follow-up delivery has run.
      await expect.poll(scrollbarWidth).toBe(0);
      await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    }
    expect(await page.evaluate(() => (window as unknown as { resizeErrors: string[] }).resizeErrors)).toEqual([]);
  } finally {
    await browser.close();
  }
});
