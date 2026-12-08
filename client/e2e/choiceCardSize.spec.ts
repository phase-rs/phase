/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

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

function discardPrompt(count: number) {
  const cards = Array.from({ length: count }, (_, index) => {
    const name = BASICS[index % BASICS.length];
    return gameObjectFactory.land().inHand().ownedBy(0).named(name).withId(10 + index).params({
      card_id: index + 1, card_types: { supertypes: ["Basic"], core_types: ["Land"], subtypes: [name] },
    }).build();
  });
  const ids = cards.map((card) => card.id);
  // A cost's discard of two. The engine only accepts a cleanup discard for a
  // hand over seven, and a saved effect discard must say which occurrence owns it.
  const source = gameObjectFactory.land().onBattlefield().ownedBy(0).named("Forest").withId(100).build();
  return {
    ...contractState,
    ...gameStateFactory.withPlayers({ id: 0, hand: ids }, 1)
      .withObjects(...cards, source)
      .waitingFor({ type: "DiscardChoice", data: { player: 0, count: 2, cards: ids, source_id: source.id, effect_kind: "PayCost" } })
      .build(),
  };
}

async function loadDiscard(page: Page, count: number) {
  const database = Object.fromEntries(BASICS.map((name) => [name.toLowerCase(), {
    name, mana_cost: { type: "NoCost" }, card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: [name] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: null,
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  }]));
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
