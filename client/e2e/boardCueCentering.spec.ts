/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

// A four-seat Lightning Bolt choosing its target, exported by the real engine.
// The cases below stage other prompts on top of this saved game and judge where they land.
interface SavedObject { name: string; mana_cost: unknown; card_types: unknown }
interface TargetSave {
  state: {
    objects: Record<string, SavedObject & { controller: number; owner: number }>;
    players: { hand: number[] }[];
    waiting_for: { data: { player: number; pending_cast: { object_id: number; ability: { controller: number } } } };
  };
}
const save = JSON.parse(readFileSync(new URL("./fixtures/gameChromeTargetSave.json", import.meta.url), "utf8")) as TargetSave;
const objects = Object.values(save.state.objects);
const database = Object.fromEntries(objects.map((card) => [card.name.toLowerCase(), {
  name: card.name, mana_cost: card.mana_cost, card_type: card.card_types,
  power: null, toughness: null, loyalty: null, defense: null, oracle_text: null,
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
}]));

async function openSave(page: Page, fixture: TargetSave) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(() => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0, boardBackground: "none", logPanelLastChoice: "closed",
      },
    }));
  });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(fixture));
  await page.getByRole("button", { name: "Load", exact: true }).click();
}

// Live board cues sit in a portal that spans the window, but the board is the
// column left of a docked game log: they centre on the column, not the window.
// The page publishes the column's edges on that portal for them to read.
const SIZES = [[1920, 1080], [3840, 2160], [1180, 820], [1024, 768]] as const;

const boardEdges = (page: Page) => page.evaluate(() => {
  const board = document.querySelector("[data-game-board-column]")!.getBoundingClientRect();
  const portal = document.querySelector<HTMLElement>("[style*='--game-board-left']");
  return {
    publishedLeft: portal ? Number.parseFloat(portal.style.getPropertyValue("--game-board-left")) - board.left : Number.NaN,
    publishedRight: portal ? Number.parseFloat(portal.style.getPropertyValue("--game-board-right")) - (window.innerWidth - board.right) : Number.NaN,
    logWidth: window.innerWidth - board.right,
  };
});

/** How far the cue's centre sits from the board column's; `text` picks the match that carries it. */
const offBoard = (page: Page, cue: string, text?: string) => page.evaluate(({ cue, text }) => {
  const board = document.querySelector("[data-game-board-column]")!.getBoundingClientRect();
  const match = Array.from(document.querySelectorAll(cue)).find((element) => !text || element.textContent?.includes(text));
  const box = match?.getBoundingClientRect();
  return box ? box.left + box.width / 2 - (board.left + board.width / 2) : Number.NaN;
}, { cue, text });

// The prompt under test can sit under a host that covers the window, so the
// log's controls are driven by dispatching their click: what is judged is
// where the cue lands, not whether a mouse could reach the menu through it.
async function setLog(page: Page, open: boolean) {
  const log = page.getByRole("region", { name: "Game log panel", exact: true });
  if ((await log.isVisible()) === open) return;
  if (open) {
    await page.getByRole("button", { name: "Game menu", exact: true }).dispatchEvent("click");
    await page.getByRole("button", { name: "Open Game Log", exact: true }).dispatchEvent("click");
    await expect(log).toBeVisible();
  } else {
    await log.getByRole("button", { name: "Close game log", exact: true }).dispatchEvent("click");
    await expect(log).toBeHidden();
  }
}

// The precondition of every "log open" step: the log is really docked beside the
// board (the board column ends 320px short of the window), not merely toggled.
const expectDocked = (page: Page) => expect.poll(async () => (await boardEdges(page)).logWidth).toBeGreaterThanOrEqual(300);
const expectUndocked = (page: Page) => expect.poll(async () => (await boardEdges(page)).logWidth).toBe(0);
// The page publishes exactly the board's edges (relative to the window) on the portal.
const expectPublished = (page: Page) => expect.poll(async () => {
  const { publishedLeft, publishedRight } = await boardEdges(page);
  return [Math.round(publishedLeft), Math.round(publishedRight)];
}).toEqual([0, 0]);

// A Choose X prompt for the saved Lightning Bolt: enough state for the panel to
// draw and be measured. These cases judge where it lands; none confirms an X.
function chooseXSave(): TargetSave {
  const result = structuredClone(save);
  const { pending_cast } = result.state.waiting_for.data;
  (result.state as unknown as { waiting_for: unknown }).waiting_for = {
    type: "ChooseXValue", data: { player: 0, min: 0, max: 5, pending_cast },
  };
  // The engine answers the prompt from the state's own copy of the cast.
  (result.state as unknown as { pending_cast: unknown }).pending_cast = structuredClone(pending_cast);
  return result;
}

function gameOverSave(): TargetSave {
  const result = structuredClone(save);
  (result.state as unknown as { waiting_for: unknown }).waiting_for = { type: "GameOver", data: { winner: 0 } };
  return result;
}

for (const [width, height] of SIZES) {
  test(`the Choose X prompt centres on the board, with the log closed, open and closed again, at ${width}x${height}`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await openSave(page, chooseXSave());
    const prompt = ".fixed.bottom-0.z-40.justify-center > *";
    const title = "Choose a value for X";
    await expect(page.locator(prompt).filter({ hasText: title })).toBeVisible({ timeout: 30_000 });
    await setLog(page, false);
    await expectUndocked(page);
    await expectPublished(page);
    await expect.poll(() => offBoard(page, prompt, title)).toBeCloseTo(0, 0);
    // No resize in between: the prompt follows the board as the log docks.
    await setLog(page, true);
    await expectDocked(page);
    await expectPublished(page);
    await expect.poll(() => offBoard(page, prompt, title)).toBeCloseTo(0, 0);
    await setLog(page, false);
    await expectUndocked(page);
    await expectPublished(page);
    await expect.poll(() => offBoard(page, prompt, title)).toBeCloseTo(0, 0);
  });
}

for (const [width, height] of SIZES) {
  test(`the Review Board strip centres on the board with the log docked, closed and docked again at ${width}x${height}`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await openSave(page, gameOverSave());
    await page.getByRole("button", { name: "View Board", exact: true }).click({ timeout: 30_000 });
    const strip = "[role=region][aria-label='Game over: reviewing the board']";
    await expect(page.locator(strip)).toBeVisible();
    // A finished game opens the log by itself, so the strip first appears beside it.
    await expectDocked(page);
    await expectPublished(page);
    await expect.poll(() => offBoard(page, strip)).toBeCloseTo(0, 0);
    await setLog(page, false);
    await expectUndocked(page);
    await expectPublished(page);
    await expect.poll(() => offBoard(page, strip)).toBeCloseTo(0, 0);
    await setLog(page, true);
    await expectDocked(page);
    await expectPublished(page);
    await expect.poll(() => offBoard(page, strip)).toBeCloseTo(0, 0);
  });
}

// Cues that a browser spec cannot raise (a turn banner, a toast, an emote, a
// reveal: they need a live multiplayer session or UI-only events; restoring a
// saved game resets the revealed set) use the same two edges through
// `game-board-x` or `game-board-center-x`. The Un-card overlay is mounted all
// game and uses `game-board-x`: its box is the board's width, beside the docked
// log, with the log closed, and once the window narrows past the point where
// the log docks under the board. The Review Board strip uses
// `game-board-center-x` and the Choose X panel `game-board-x` above.
test("an always-mounted board cue spans exactly the board as the log docks, closes and the window narrows", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await openSave(page, save);
  const cue = "[data-testid='un-action-overlay']";
  await expect(page.locator(cue)).toBeAttached({ timeout: 30_000 });
  const band = () => page.evaluate((cue) => {
    const board = document.querySelector("[data-game-board-column]")!.getBoundingClientRect();
    const box = document.querySelector(cue)?.getBoundingClientRect();
    return box ? { left: box.left - board.left, right: box.right - board.right } : null;
  }, cue);
  await expect.poll(band).toEqual({ left: 0, right: 0 });
  await setLog(page, true);
  await expectDocked(page);
  await expectPublished(page);
  await expect.poll(band).toEqual({ left: 0, right: 0 });
  await page.setViewportSize({ width: 1180, height: 820 });
  await expect.poll(band).toEqual({ left: 0, right: 0 });
  // Below the docking width the log sits under the board: the board spans the window again.
  await page.setViewportSize({ width: 900, height: 700 });
  const log = page.getByRole("region", { name: "Game log panel", exact: true });
  await expect(log).toBeVisible();
  await expectUndocked(page);
  await expectPublished(page);
  await expect.poll(async () => {
    const [logBox, boardBox] = await Promise.all([log.boundingBox(), page.locator("[data-game-board-column]").boundingBox()]);
    return Math.abs(logBox!.y - (boardBox!.y + boardBox!.height)) <= 1;
  }).toBe(true);
  await expect.poll(band).toEqual({ left: 0, right: 0 });
  await setLog(page, false);
  await expect.poll(band).toEqual({ left: 0, right: 0 });
});
