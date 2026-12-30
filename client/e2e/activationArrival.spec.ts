// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { expect, test, type Page } from "@playwright/test";

import { FIRST_HAND_CARD, FIRST_PERMANENT, gameState, openGame } from "./arrivalGame";

// Activating a permanent's ability sends a copy of its picture to the ability's
// new place on the stack. The permanent itself never moves or hides, and a card
// activated from anywhere else makes no copy.

interface Box { left: number; top: number; width: number; height: number }
interface Frame {
  at: number;
  copy: Box | null;
  /** The new entry's box while the stack paints it. */
  entry: Box | null;
  /** The new entry's box whether or not the copy still hides it. */
  place: Box | null;
  /** The permanent's box while the board paints it. */
  source: Box | null;
}

async function recordFrames(page: Page) {
  await page.evaluate((source) => {
    const frames: unknown[] = [];
    Object.assign(window, { copyFrames: frames });
    const box = (el: Element | null) => {
      if (!el || getComputedStyle(el).visibility === "hidden" || Number(getComputedStyle(el).opacity) === 0) return null;
      const { left, top, width, height } = el.getBoundingClientRect();
      return { left, top, width, height };
    };
    const sample = (at: number) => {
      const permanent = document.querySelector(`[data-permanent-card="${source}"]`);
      frames.push({
        at,
        copy: box(document.querySelector('[data-board-card-flight="activation-copy"]')),
        entry: box(document.querySelector("[data-stack-entry]")),
        place: document.querySelector("[data-stack-entry]")?.getBoundingClientRect().toJSON() ?? null,
        source: box(permanent),
      });
      requestAnimationFrame(sample);
    };
    requestAnimationFrame(sample);
  }, FIRST_PERMANENT);
}

/** Every frame up to the first twenty in a row with the new entry shown and no copy left. */
async function framesAtRest(page: Page): Promise<Frame[]> {
  const frames = () => page.evaluate(() => (window as unknown as { copyFrames: Frame[] }).copyFrames);
  await expect.poll(async () => {
    const last = (await frames()).slice(-20);
    return last.length === 20 && last.every((frame) => frame.entry !== null && frame.copy === null);
  }).toBe(true);
  return frames();
}

/** The element's box once it has held still for ten frames: a board that has just loaded glides into place. */
async function boxOf(page: Page, selector: string): Promise<Box> {
  return page.locator(selector).evaluate((node) => new Promise<Box>((resolve) => {
    let last = "";
    let still = 0;
    const sample = () => {
      const { left, top, width, height } = node.getBoundingClientRect();
      const now = [left, top, width, height].join();
      still = now === last ? still + 1 : 0;
      last = now;
      if (still === 10) resolve({ left, top, width, height });
      else requestAnimationFrame(sample);
    };
    sample();
  }));
}

function expectSameBox(actual: Box, expected: Box, tolerance: number) {
  for (const side of ["left", "top", "width", "height"] as const) {
    expect(Math.abs(actual[side] - expected[side]), `${side}: ${actual[side]} against ${expected[side]}`).toBeLessThanOrEqual(tolerance);
  }
}

const permanent = `[data-permanent-card="${FIRST_PERMANENT}"]`;

for (const cardAnimationStyle of ["classic", "webgl"]) {
  test(`an activated creature sends its copy to the stack (${cardAnimationStyle})`, async ({ page }) => {
    // Giant Killer is the only creature, so its ability needs no target click.
    await openGame(page, gameState({ board: [["giant killer", 0]], mana: { color: "White", count: 2 } }), { cardAnimationStyle });
    const source = await boxOf(page, permanent);
    await recordFrames(page);
    await page.locator(permanent).click();
    const frames = await framesAtRest(page);

    const flying = frames.filter((frame) => frame.copy !== null);
    expect(flying.length, "a copy flew").toBeGreaterThan(1);
    // Loose on purpose: the first sample can be a step past the first paint.
    expect(Math.hypot(flying[0].copy!.left - source.left, flying[0].copy!.top - source.top), "it left from the creature")
      .toBeLessThan(Math.hypot(frames.at(-1)!.entry!.left - source.left, frames.at(-1)!.entry!.top - source.top) / 2);
    expectSameBox(flying.at(-1)!.copy!, frames.at(-1)!.entry!, 8);
    expect(flying.every((frame) => frame.entry === null), "the entry shows only once its copy lands").toBe(true);
    // It tilts as it taps for the cost, so its centre is what stays.
    const centre = (box: Box) => ({ x: box.left + box.width / 2, y: box.top + box.height / 2 });
    for (const frame of frames) {
      expect(frame.source, "the creature stayed in play").not.toBeNull();
      expect(Math.hypot(centre(frame.source!).x - centre(source).x, centre(frame.source!).y - centre(source).y), "the creature stayed in place")
        .toBeLessThan(source.width / 2);
    }
  });
}

// At a quarter of the usual time the flight is over in 66 ms, long before the stack has slid in.
for (const cardAnimationStyle of ["classic", "webgl"]) {
  test(`a fast copy stays on its entry until the stack stops (${cardAnimationStyle})`, async ({ page }) => {
    await openGame(page, gameState({ board: [["giant killer", 0]], mana: { color: "White", count: 2 } }),
      { cardAnimationStyle, animationSpeedMultiplier: 0.25 });
    await boxOf(page, permanent);
    await recordFrames(page);
    await page.locator(permanent).click();
    const frames = await framesAtRest(page);

    const flying = frames.filter((frame) => frame.copy !== null);
    expect(flying.length, "a copy flew").toBeGreaterThan(1);
    expectSameBox(flying.at(-1)!.copy!, frames.at(-1)!.entry!, 8);
    // Every frame painted after the flight itself: the copy moved with its entry. It reads the box of
    // the frame before.
    const held = frames.flatMap((frame, i) => frame.copy && frames[i - 1]?.copy && frames[i - 1].at - flying[0].at >= 66 ? [i] : []);
    expect(held.length, "the copy stayed for the stack to stop").toBeGreaterThan(0);
    for (const i of held) {
      const off = Math.min(...[frames[i], frames[i - 1]].map((frame) => Math.abs(frames[i].copy!.left - frame.place!.left)));
      expect(off, "the copy moved with its entry").toBeLessThanOrEqual(8);
    }
  });
}

test("a creature sacrificed to pay for its own ability still sends a copy", async ({ page }) => {
  await openGame(page, gameState({ board: [["bomat courier", 0]], mana: { color: "Red", count: 1 } }), { cardAnimationStyle: "classic" });
  await recordFrames(page);
  await page.locator(permanent).click();
  const frames = await framesAtRest(page);
  await expect(page.locator(permanent)).toHaveCount(0);
  expect(frames.some((frame) => frame.copy !== null), "a copy flew").toBe(true);
});

test("a card cycled from hand sends no copy", async ({ page }) => {
  await openGame(page, gameState({ board: [], hand: ["censor"], mana: { color: "Blue", count: 1 } }), { cardAnimationStyle: "classic" });
  await recordFrames(page);
  await page.locator(`[data-hand-card][data-object-id="${FIRST_HAND_CARD}"]`).dblclick();
  const chooser = page.getByRole("dialog");
  await expect(chooser).toBeVisible();
  // The chooser ignores presses for its first moments, so the double-click cannot pick for the player.
  await page.waitForTimeout(700);
  await chooser.getByRole("button").filter({ hasText: /\S/ }).first().click();
  const frames = await framesAtRest(page);
  expect(frames.every((frame) => frame.copy === null)).toBe(true);
});

test("reduced motion shows the ability on the stack with no copy", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await openGame(page, gameState({ board: [["giant killer", 0]], mana: { color: "White", count: 2 } }), { cardAnimationStyle: "classic" });
  await recordFrames(page);
  await page.locator(permanent).click();
  const frames = await framesAtRest(page);
  expect(frames.every((frame) => frame.copy === null)).toBe(true);
});
