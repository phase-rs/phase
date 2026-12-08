/// <reference lib="dom" />
// The starting-player roll-off (CR 103.1) is laid out over the board column,
// not the whole window: with the game log docked beside the board, the roll's
// caption centres on the board. Starts a real Momir AI match so the engine's
// own StartingPlayerContest event opens the overlay.

import { expect, test, type Page } from "@playwright/test";

const SIZES = [
  { width: 1920, height: 1080 },
  { width: 2560, height: 1440 },
  { width: 3840, height: 2160 },
];

// Momir supplies both decks, so the match only needs the five snow basics.
const snowBasics = Object.fromEntries(["Plains", "Island", "Swamp", "Mountain", "Forest"].map((subtype) => {
  const name = `Snow-Covered ${subtype}`;
  return [name.toLowerCase(), {
    name,
    mana_cost: { type: "NoCost" },
    card_type: { supertypes: ["Basic", "Snow"], core_types: ["Land"], subtypes: [subtype] },
    keywords: [],
    abilities: [],
    triggers: [],
    static_abilities: [],
    replacements: [],
  }];
}));

async function openContest(page: Page, log: "open" | "closed") {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: snowBasics }));
  await page.addInitScript((logPanelLastChoice) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: { language: "en", nativeEngineEnabled: false, boardBackground: "none", logPanelLastChoice },
    }));
  }, log);
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/setup?format=Momir");
  await page.getByRole("main").getByRole("button", { name: "Start Match", exact: true }).click();
  await expect(page.getByText(/won the roll/i)).toBeVisible({ timeout: 60_000 });
}

/** How far the roll's winner caption sits from the board column's centre. */
const offCentre = (page: Page) => page.evaluate(() => {
  const caption = Array.from(document.querySelectorAll("[role=status] *"))
    .find((element) => element.children.length === 0 && /won the roll/i.test(element.textContent ?? ""));
  const board = document.querySelector("[data-game-board-column]");
  if (!caption || !board) return Number.POSITIVE_INFINITY;
  const text = caption.getBoundingClientRect();
  const column = board.getBoundingClientRect();
  return Math.abs((text.left + text.width / 2) - (column.left + column.width / 2));
});

for (const { width, height } of SIZES) {
  for (const log of ["open", "closed"] as const) {
    test(`the starting-player roll centres on the board at ${width}x${height}, log ${log}`, async ({ page }, info) => {
      await page.setViewportSize({ width, height });
      await openContest(page, log);
      const logPanel = page.getByRole("region", { name: "Game log panel", exact: true });
      if (log === "open") {
        await expect(logPanel).toBeVisible();
        // The log docks beside the board: the board column ends where the log begins.
        const sides = await page.evaluate(() => ({
          boardRight: document.querySelector("[data-game-board-column]")!.getBoundingClientRect().right,
          logLeft: document.querySelector("[role=region][aria-label='Game log panel']")!.getBoundingClientRect().left,
          viewport: window.innerWidth,
        }));
        expect(Math.abs(sides.boardRight - sides.logLeft)).toBeLessThanOrEqual(1);
        expect(sides.boardRight).toBeLessThan(sides.viewport);
      } else {
        await expect(logPanel).toHaveCount(0);
      }
      await expect.poll(() => offCentre(page)).toBeLessThanOrEqual(2);
      await page.screenshot({ path: info.outputPath(`dice-${width}x${height}-log-${log}.png`) });
    });
  }
}
