/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

// A four-seat Lightning Bolt choosing its target, exported by the real engine:
// every player is a legal target, so the board offers four "Choose:" buttons.
interface SavedObject { name: string; mana_cost: unknown; card_types: unknown }
const save = JSON.parse(readFileSync(new URL("./fixtures/gameChromeTargetSave.json", import.meta.url), "utf8")) as {
  state?: { objects: Record<string, SavedObject> };
  objects?: Record<string, SavedObject>;
};
const objects = Object.values((save.state ?? save).objects ?? {});
const database = Object.fromEntries(objects.map((card) => [card.name.toLowerCase(), {
  name: card.name, mana_cost: card.mana_cost, card_type: card.card_types,
  power: null, toughness: null, loyalty: null, defense: null, oracle_text: null,
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
}]));

async function loadTargetChoice(page: Page, log: "open" | "closed") {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript((choice) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: { language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0, boardBackground: "none", logPanelLastChoice: choice },
    }));
  }, log);
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(save));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.locator("[data-board-choice-actions] button").first()).toBeVisible({ timeout: 30_000 });
}

/** Offset of the buttons from the board column's middle, and how far they reach into the local plate. */
const placement = (page: Page) => page.evaluate(() => {
  const boxes = Array.from(document.querySelectorAll("[data-board-choice-actions] button")).map((button) => button.getBoundingClientRect());
  const board = document.querySelector("[data-game-board-column]")!.getBoundingClientRect();
  const plate = document.querySelector('[data-player-hud="0"]')!.getBoundingClientRect();
  const left = Math.min(...boxes.map((box) => box.left));
  const right = Math.max(...boxes.map((box) => box.right));
  return {
    offCenter: Math.abs((left + right) / 2 - (board.left + board.width / 2)),
    intoPlate: Math.max(0, Math.max(...boxes.map((box) => box.bottom)) - plate.top),
    height: boxes[0].height,
  };
});

for (const log of ["closed", "open"] as const) {
  for (const [width, height] of [[1920, 1080], [2560, 1440], [3840, 2160], [1024, 768], [768, 1024], [1366, 1024], [1024, 1366]]) {
    test(`player choice buttons stay centered on the board and above the plate at ${width}x${height}, log ${log}`, async ({ page }) => {
      await page.setViewportSize({ width, height });
      await loadTargetChoice(page, log);
      await expect.poll(async () => (await placement(page)).offCenter).toBeLessThanOrEqual(3);
      await expect.poll(async () => (await placement(page)).intoPlate).toBeLessThanOrEqual(0.5);
    });
  }
}

test("player choice buttons scale with the screen above 1080p", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await loadTargetChoice(page, "closed");
  const before = (await placement(page)).height;
  await page.setViewportSize({ width: 3840, height: 2160 });
  await expect.poll(async () => (await placement(page)).height / before).toBeCloseTo(2, 1);
});
