/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

import type { GameObject } from "../src/adapter/types.ts";
import { gameObjectFactory } from "../src/test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../src/test/factories/gameStateFactory.ts";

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
// The committed engine export supplies the complete runtime card definition.
const packRatFixture = JSON.parse(readFileSync(new URL("../../crates/engine/tests/fixtures/integration_cards/p.jsonl", import.meta.url), "utf8")
  .split("\n").find((line) => line.startsWith('{"key":"pack rat",'))!) as {
    card: {
      name: string;
      mana_cost: GameObject["mana_cost"];
      card_type: GameObject["card_types"];
      abilities: GameObject["abilities"];
      static_abilities: GameObject["static_definitions"];
    };
  };
const packRat = packRatFixture.card;

function discardPrompt(count: number) {
  const cards = Array.from({ length: count }, (_, index) => {
    const name = BASICS[index % BASICS.length];
    return gameObjectFactory.land().inHand().ownedBy(0).named(name).withId(10 + index).params({
      card_id: index + 1, card_types: { supertypes: ["Basic"], core_types: ["Land"], subtypes: [name] },
    }).build();
  });
  const ids = cards.map((card) => card.id);
  // A synthetic resolution-cost discard snapshot (DiscardChoice with
  // effect_kind PayCost) sourced from Pack Rat. Pack Rat's own activation
  // ("{2}{B}, Discard a card: ...") pays through WaitingFor::PayCost and the
  // additional-cost modal instead; this snapshot only exercises the shared
  // SelectableCardGrid layout. Keep PayCost: cleanup only accepts a hand over
  // seven, and an effect discard must identify the resolving occurrence.
  const source = gameObjectFactory.creature(1, 1).onBattlefield().ownedBy(0).named(packRat.name).withId(100).params({
    card_types: packRat.card_type, mana_cost: packRat.mana_cost,
    abilities: packRat.abilities, static_definitions: packRat.static_abilities,
  }).build();
  return {
    ...contractState,
    ...gameStateFactory.withPlayers({ id: 0, hand: ids }, 1)
      .withObjects(...cards, source)
      .waitingFor({ type: "DiscardChoice", data: { player: 0, count: 1, cards: ids, source_id: source.id, effect_kind: "PayCost" } })
      .build(),
  };
}

async function loadDiscard(page: Page, count: number) {
  const database = {
    ...Object.fromEntries(BASICS.map((name) => [name.toLowerCase(), {
      name, mana_cost: { type: "NoCost" }, card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: [name] },
      power: null, toughness: null, loyalty: null, defense: null, oracle_text: null,
      abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
    }])),
    [packRat.name.toLowerCase()]: packRat,
  };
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
  await page.getByRole("textbox").fill(JSON.stringify(discardPrompt(count)));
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

test("a seven-card discard fits complete tiles in a 640x360 landscape scrollport", async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 360 });
  const tiles = await loadDiscard(page, 7);
  // Let the entrance finish before testing painted, rather than layout, bounds.
  await expect.poll(() => tiles.first().evaluate((tile) =>
    new DOMMatrix(getComputedStyle(tile).transform).isIdentity,
  )).toBe(true);
  for (const tile of await tiles.all()) {
    await tile.scrollIntoViewIfNeeded();
    await expect.poll(() => tile.evaluate((element) => {
      const scroller = element.closest(".overflow-y-auto") as HTMLElement;
      const card = element.getBoundingClientRect();
      const port = scroller.getBoundingClientRect();
      return card.width >= 91.99
        && card.height <= scroller.clientHeight + 0.01
        && card.top >= port.top - 0.01 && card.bottom <= port.top + scroller.clientHeight + 0.01
        && card.left >= port.left - 0.01 && card.right <= port.left + scroller.clientWidth + 0.01;
    })).toBe(true);
  }
});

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
