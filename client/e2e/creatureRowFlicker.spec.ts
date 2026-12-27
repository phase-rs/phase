/// <reference lib="dom" />
import { expect, test, type Page } from "@playwright/test";
import { addBear, creatureRow, crowdedBoard, desktop, loadRailBoard, openRailBoard, railSelector, viewer } from "./railFixture";

const rows = `${viewer} [data-rail-yield]`;
const cardSurfaces = "[data-permanent-card], [data-staggered-group], [data-exile-ghost], [data-zone-summary], " +
  "[data-creature-pile-launcher], [data-command-dock] [data-object-id]";
const railParts = "[data-testid='turn-status-line'], button:not(.corner-action-fading button), .corner-action-panel, " +
  "[data-combat-phase-indicator], [data-commander-home] [data-command-dock]";

type Row = { name: string; padding: string; cardSize: string };
type Trace = { frames: Row[][]; stableFrames: number; sawHint: boolean };
type TraceWindow = { __railTrace: Trace };

async function recordLayout(page: Page) {
  await page.addInitScript(({ rows, railSelector }) => {
    if (window !== window.top) return;
    const trace: Trace = { frames: [], stableFrames: 0, sawHint: false };
    (window as unknown as TraceWindow).__railTrace = trace;
    let previous = "";
    // Sample after the frame's layout callbacks, not between the reserve and fit passes.
    const channel = new MessageChannel();
    const next = () => requestAnimationFrame(() => channel.port2.postMessage(null));
    channel.port1.onmessage = () => {
      const rail = document.querySelector(railSelector);
      if (!rail) { next(); return; }
      const layout = Array.from(document.querySelectorAll<HTMLElement>(rows), (row): Row => ({
        name: row.matches("[data-debug-label='Creatures']") ? "creatures" : row.querySelector("[data-debug-label='Middle Row']") ? "support" : "other",
        padding: `${row.style.paddingLeft || "0px"}/${row.style.paddingRight || "0px"}`,
        cardSize: [...new Set(Array.from(row.querySelectorAll<HTMLElement>("[data-permanent-card]"))
          .filter((card) => card.offsetWidth > 0).map((card) => `${card.offsetWidth}x${card.offsetHeight}`))].sort().join(),
      }));
      if (layout.some((row) => row.name === "creatures" && row.cardSize)) {
        trace.sawHint ||= rail.querySelector("[data-rail-nudge]") !== null;
        const key = JSON.stringify(layout);
        if (key === previous) trace.stableFrames++;
        else {
          trace.stableFrames = 0;
          trace.frames.push(layout);
          previous = key;
        }
      }
      next();
    };
    next();
  }, { rows, railSelector });
}

async function settledLayout(page: Page, requireHint = false) {
  // Require a run of unchanged frames, not a fixed delay that can cut off a bounce.
  await page.waitForFunction((requireHint) => {
    const { stableFrames, sawHint } = (window as unknown as TraceWindow).__railTrace;
    return stableFrames >= 16 && (!requireHint || sawHint);
  }, requireHint, { timeout: 10_000 });
}

async function expectNoReturns(page: Page, firstRun = false) {
  await settledLayout(page, firstRun);
  const trace = await page.evaluate(() => (window as unknown as TraceWindow).__railTrace);
  for (const name of ["creatures", "support"]) {
    const layouts = trace.frames.flatMap((frame) => frame.filter((row) => row.name === name));
    expect(layouts.length, `${name} was sampled`).toBeGreaterThan(0);
    for (const metric of ["padding", "cardSize"] as const) {
      const values = layouts.map((layout) => layout[metric]).filter(Boolean);
      const transitions = values.filter((value, i) => i === 0 || value !== values[i - 1]);
      expect(transitions, `${name} ${metric} must not return after changing`).toEqual([...new Set(transitions)]);
    }
  }
}

async function expectClearRail(page: Page) {
  const covered = await page.evaluate(({ cardSurfaces, railParts, railSelector }) => {
    const visibleBox = (element: Element) => {
      const { left, right, top, bottom } = element.getBoundingClientRect();
      const box = { left: Math.max(0, left), right: Math.min(innerWidth, right), top: Math.max(0, top), bottom: Math.min(innerHeight, bottom) };
      if (getComputedStyle(element).visibility === "hidden") return null;
      for (let parent = element.parentElement; parent; parent = parent.parentElement) {
        const { overflowX, overflowY } = getComputedStyle(parent);
        if (overflowX === "visible" && overflowY === "visible") continue;
        const clip = parent.getBoundingClientRect();
        if (overflowX !== "visible") { box.left = Math.max(box.left, clip.left); box.right = Math.min(box.right, clip.right); }
        if (overflowY !== "visible") { box.top = Math.max(box.top, clip.top); box.bottom = Math.min(box.bottom, clip.bottom); }
      }
      return box.right > box.left && box.bottom > box.top ? box : null;
    };
    const rail = document.querySelector(railSelector)!;
    const controls = Array.from(rail.querySelectorAll(railParts)).flatMap((part) => {
      if (part.closest("[data-rail-nudge]")) return [];
      const box = visibleBox(part);
      return box ? [{ box, label: part.closest("[data-commander-home]") ? "commander" : part.getAttribute("data-testid") ?? part.textContent }] : [];
    });
    return Array.from(document.querySelectorAll(`[data-play-surface] :is(${cardSurfaces})`)).flatMap((card) => {
      const box = visibleBox(card);
      if (!box) return [];
      const control = controls.find(({ box: part }) => Math.min(box.right, part.right) - Math.max(box.left, part.left) > 0.5 &&
        Math.min(box.bottom, part.bottom) - Math.max(box.top, part.top) > 0.5);
      return control ? [{ card: card.getAttribute("data-permanent-card") ?? card.textContent, by: control.label }] : [];
    });
  }, { cardSurfaces, railParts, railSelector });
  expect(covered).toEqual([]);
}

test.use({ viewport: desktop });

test("a full docked board with first-run hints does not bounce on cold load", async ({ page }) => {
  await recordLayout(page);
  await loadRailBoard(page, crowdedBoard(24));
  await expect(page.locator(`${railSelector} [data-commander-home] [data-command-dock]`)).toBeVisible();
  await expectNoReturns(page, true);
  await expectClearRail(page);
});

test("creatures 21 through 24 arrive without returning to a previous fit", async ({ page }) => {
  await recordLayout(page);
  let state = crowdedBoard(20);
  const { deliver } = await openRailBoard(page, state);
  await settledLayout(page);
  for (let count = 21; count <= 24; count++) {
    const id = state.next_object_id;
    await page.evaluate(() => {
      const trace = (window as unknown as TraceWindow).__railTrace;
      trace.frames = trace.frames.slice(-1);
      trace.stableFrames = 0;
    });
    state = addBear(state, count);
    deliver(state, []);
    await expect(page.locator(`${creatureRow} [data-permanent-card='${id}']`)).toBeAttached();
    await expectNoReturns(page);
    await expectClearRail(page);
  }
});

test("a rail saved on the left makes room on the left", async ({ page }) => {
  await openRailBoard(page, crowdedBoard(24), 2, { flexLayout: { widgets: { actionRail: { dx: -1800, dy: -160 } } } });
  await expect.poll(() => page.locator(railSelector).evaluate((rail) => {
    const { transform } = getComputedStyle(rail);
    return transform === "none" ? 0 : new DOMMatrixReadOnly(transform).e;
  })).toBeLessThan(0);
  await expect.poll(() => page.locator(rows).evaluateAll((elements) =>
    elements.some((row) => (parseFloat((row as HTMLElement).style.paddingLeft) || 0) > 0))).toBe(true);
});

test("split seats keep the viewer's left-aligned land at full row width", async ({ page }) => {
  const state = crowdedBoard(24, 4);
  const battlefield = state.battlefield.filter((id) => state.objects[id].controller !== 0 || id === 1000 || id === 1050);
  const objects = Object.fromEntries(Object.entries(state.objects)
    .filter(([, card]) => card.zone !== "Battlefield" || battlefield.includes(card.id)));
  await openRailBoard(page, { ...state, battlefield, objects }, 4, { multiplayerBoardLayout: "split" });
  const opponents = page.locator("[data-split-seats] [data-play-surface]");
  await expect(opponents).toHaveCount(3);
  for (const opponent of await opponents.all()) {
    await expect(opponent.locator("[data-creature-row] [data-permanent-card]").first()).toBeVisible();
  }
  await expect(page.locator(rows).filter({ has: page.locator("[data-permanent-card='1000']") })).toHaveCSS("padding-right", "0px");
});