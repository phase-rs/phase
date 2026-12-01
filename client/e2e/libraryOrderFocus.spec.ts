/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";

import { gameObjectFactory } from "../src/test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../src/test/factories/gameStateFactory.ts";

// Restore through the shipped UI and real WASM adapter, not a mounted modal or
// injected store. Preserve private runtime defaults from the serialized contract.
const envelope: unknown = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"));
if (!envelope || typeof envelope !== "object" || !("data" in envelope)
  || !envelope.data || typeof envelope.data !== "object" || !("state" in envelope.data)
  || !envelope.data.state || typeof envelope.data.state !== "object") {
  throw new Error("StateUpdate contract fixture has no state");
}
const cards = ["Island", "Mountain", "Forest"].map((name, index) =>
  gameObjectFactory.land().inLibrary().ownedBy(0).named(name).withId(10 + index).params({
    card_id: index + 1, card_types: { supertypes: ["Basic"], subtypes: [name] },
  }).build());
const state = {
  ...envelope.data.state,
  ...gameStateFactory.withPlayers({ id: 0, library: cards.map((card) => card.id) }, 1)
    .withObjects(...cards)
    .waitingFor({ type: "ScryChoice", data: { player: 0, cards: cards.map((card) => card.id) } })
    .build(),
};
// Minimal card definitions suffice: this is a focus scenario, not spell casting.
const database = Object.fromEntries(cards.map((card) => [card.name.toLowerCase(), {
  name: card.name, mana_cost: card.mana_cost, card_type: card.card_types,
  power: null, toughness: null, loyalty: null, defense: null, oracle_text: null,
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
}]));

async function loadScry(page: Page) {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(() => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0,
        cardPreviewMode: "side", boardBackground: "none",
      },
    }));
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(state));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Scry", exact: true })).toBeVisible();
  for (const card of cards) {
    await expect(page.getByRole("group", { name: card.name, exact: true })).toBeVisible();
  }
}

// Reach the initial control with native Tab, never locator.focus() or DOM focus
// injection. After this helper, all actions go to the document's active element.
async function tabTo(page: Page, target: Locator) {
  for (let tabs = 0; tabs < 60; tabs++) {
    if (await target.evaluate((element) => document.activeElement === element)) {
      await expect(target).toBeFocused();
      return;
    }
    await page.keyboard.press("Tab");
  }
  throw new Error("Keyboard could not reach the initial library-order control");
}

for (const endpoint of [
  { name: "first", direction: "earlier", key: "ArrowLeft", reverse: "ArrowRight", position: 1 },
  { name: "last", direction: "later", key: "ArrowRight", reverse: "ArrowLeft", position: 3 },
]) {
  test(`library ordering reverses immediately from the ${endpoint.name} endpoint without refocus`, async ({ page }) => {
    await loadScry(page);
    const row = page.getByRole("group", { name: "Mountain", exact: true });
    await tabTo(page, row.getByRole("button", {
      name: `Move Mountain at position 2 ${endpoint.direction}`, exact: true,
    }));

    await page.keyboard.press(endpoint.key);
    await expect(row.getByRole("button", {
      name: `Move Mountain at position ${endpoint.position} ${endpoint.direction}`, exact: true,
    })).toBeDisabled();
    // toBeFocused checks document.activeElement, not merely row order.
    await expect(row).toBeFocused();

    // No Tab, click, locator.press(), or explicit focus between the two arrows.
    await page.keyboard.press(endpoint.reverse);
    await expect(row).toBeFocused();
    await expect(row.getByRole("button", {
      name: `Move Mountain at position 2 ${endpoint.direction}`, exact: true,
    })).toBeEnabled();
    await expect(page.getByRole("button", { name: "Move Island at position 1 later", exact: true })).toBeEnabled();
    await expect(page.getByRole("button", { name: "Move Forest at position 3 earlier", exact: true })).toBeEnabled();
  });
}

test("library rest toggle keeps document focus on its card after canonicalizing the suffix", async ({ page }) => {
  await loadScry(page);
  const row = page.getByRole("group", { name: "Island", exact: true });
  // Keep a locator for the same button as its label changes from Top to Bottom.
  const toggle = row.getByRole("button", { name: /^(Top|Bottom)$/ });
  await expect(toggle).toHaveAccessibleName("Top");
  await tabTo(page, toggle);

  await page.keyboard.press("Space");
  await expect(toggle).toHaveAccessibleName("Bottom");
  await expect(row.getByRole("button", {
    name: "Move Island at position 3 earlier", exact: true,
  })).toBeDisabled();
  await expect(page.getByRole("button", { name: "Move Mountain at position 1 later", exact: true })).toBeEnabled();
  await expect(page.getByRole("button", { name: "Move Forest at position 2 earlier", exact: true })).toBeEnabled();
  await expect(toggle).toBeFocused();

  // Native Space must still activate Island, not the card now at its old slot.
  await page.keyboard.press("Space");
  await expect(toggle).toHaveAccessibleName("Top");
  await expect(toggle).toBeFocused();
  await expect(row.getByRole("button", {
    name: "Move Island at position 3 earlier", exact: true,
  })).toBeEnabled();
});
