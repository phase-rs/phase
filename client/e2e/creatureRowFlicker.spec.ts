/// <reference lib="dom" />
/// <reference lib="es2024.promise" />
import { expect, test, type Page } from "@playwright/test";
import { addBear, addLinkedSupport, creatureRow, crowdedBoard, desktop, loadRailBoard, openRailBoard, railSelector, viewer, withSupportTargetChoice } from "./railFixture";

const rows = `${viewer} [data-rail-yield]`;
const support = `${viewer} [data-flex-zone='support-col']`;
const cardSurfaces = "[data-permanent-card], [data-staggered-group], [data-exile-ghost], [data-zone-summary], " +
  "[data-creature-pile-launcher], [data-command-dock] [data-object-id]";
const railParts = "[data-testid='turn-status-line'], button:not(.corner-action-fading button), .corner-action-panel, " +
  "[data-combat-phase-indicator], [data-commander-home] [data-command-dock]";

type Row = { name: string; padding: string; cardSize: string; lines: string };
type Trace = { frames: Row[][]; changedAt: number; sampledAt: number; sawHint: boolean };
type TraceWindow = { __railTrace: Trace };

async function recordLayout(page: Page) {
  await page.addInitScript(({ rows, railSelector }) => {
    if (window !== window.top) return;
    const trace: Trace = { frames: [], changedAt: 0, sampledAt: 0, sawHint: false };
    (window as unknown as TraceWindow).__railTrace = trace;
    let previous = "";
    // Sample after the frame's layout callbacks, not between the reserve and fit passes.
    const channel = new MessageChannel();
    const next = () => requestAnimationFrame(() => channel.port2.postMessage(null));
    channel.port1.onmessage = () => {
      const rail = document.querySelector(railSelector);
      if (!rail) { next(); return; }
      const layout = Array.from(document.querySelectorAll<HTMLElement>(rows), (row): Row => {
        const cards = Array.from(row.querySelectorAll<HTMLElement>("[data-permanent-card]"))
          .filter((card) => card.offsetWidth > 0 && !card.parentElement?.closest("[data-permanent-card]"));
        const lanes = new Map<Element, { top: number; bottom: number; ids: string[] }[]>();
        for (const card of cards) {
          // Layout offsets ignore the tap and shared-layout springs. Group by
          // battlefield row first, so adjacent lands and support stay separate.
          const lane = card.closest("[data-battlefield-row]") ?? row;
          const unit = card.closest<HTMLElement>("[data-row-unit], [data-staggered-group]") ?? card;
          let top = unit.offsetTop;
          for (let parent = unit.offsetParent; parent instanceof HTMLElement && parent !== lane; parent = parent.offsetParent) {
            top += parent.offsetTop;
          }
          const bottom = top + unit.offsetHeight;
          let lines = lanes.get(lane);
          if (!lines) lanes.set(lane, lines = []);
          let line = lines.find((candidate) => candidate.top < bottom && candidate.bottom > top);
          if (!line) { line = { top, bottom, ids: [] }; lines.push(line); }
          line.ids.push(card.dataset.permanentCard ?? "");
        }
        return {
          name: row.matches("[data-debug-label='Creatures']") ? "creatures" : row.querySelector("[data-debug-label='Middle Row']") ? "support" : "other",
          padding: `${row.style.paddingLeft || "0px"}/${row.style.paddingRight || "0px"}`,
          cardSize: [...new Set(cards.map((card) => `${card.offsetWidth}x${card.offsetHeight}`))].sort().join(),
          lines: Array.from(lanes.values(), (lines) => lines.map(({ ids }) => ids.join(",")).join("/")).join("|"),
        };
      });
      if (layout.some((row) => row.name === "creatures" && row.cardSize)) {
        trace.sawHint ||= rail.querySelector("[data-rail-nudge]") !== null;
        const key = JSON.stringify(layout);
        trace.sampledAt = performance.now();
        if (key !== previous) {
          trace.changedAt = trace.sampledAt;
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
  // The rail and the fan remeasure at 450/500ms. Require quiet past either
  // timer, measured by frames after the last observed change.
  await page.waitForFunction((requireHint) => {
    const { changedAt, sampledAt, sawHint } = (window as unknown as TraceWindow).__railTrace;
    return sampledAt - changedAt >= 600 && (!requireHint || sawHint);
  }, requireHint, { timeout: 10_000 });
}

async function expectNoReturns(page: Page, firstRun = false) {
  await settledLayout(page, firstRun);
  const trace = await page.evaluate(() => (window as unknown as TraceWindow).__railTrace);
  for (const name of ["creatures", "support"]) {
    const layouts = trace.frames.flatMap((frame) => frame.filter((row) => row.name === name));
    expect(layouts.length, `${name} was sampled`).toBeGreaterThan(0);
    for (const metric of ["padding", "cardSize", "lines"] as const) {
      const values = layouts.map((layout) => layout[metric]).filter(Boolean);
      const transitions = values.filter((value, i) => i === 0 || value !== values[i - 1]);
      expect(transitions, `${name} ${metric} must not return after changing`).toEqual([...new Set(transitions)]);
    }
  }
}

type RailSample = {
  covered: { card: string | null; by: string | null }[];
  arrivalVisible: boolean;
  ghostVisible: boolean;
  lines: string[][];
  choosing: boolean;
};
type RailSampleWindow = { __supportSample: Promise<RailSample> };
type SupportSample = { card: string; ghost: string; signal: string };

async function sampleClearRail(page: Page, arrival?: SupportSample) {
  return page.evaluate(({ cardSurfaces, railParts, railSelector, arrival }) => {
    const visibleBox = (element: Element) => {
      const { left, right, top, bottom } = element.getBoundingClientRect();
      const box = { left: Math.max(0, left), right: Math.min(innerWidth, right), top: Math.max(0, top), bottom: Math.min(innerHeight, bottom) };
      if (getComputedStyle(element).visibility !== "visible" || Number(getComputedStyle(element).opacity) === 0) return null;
      for (let parent = element.parentElement; parent; parent = parent.parentElement) {
        const { overflowX, overflowY, opacity } = getComputedStyle(parent);
        if (Number(opacity) === 0) return null;
        if (overflowX === "visible" && overflowY === "visible") continue;
        const clip = parent.getBoundingClientRect();
        if (overflowX !== "visible") { box.left = Math.max(box.left, clip.left); box.right = Math.min(box.right, clip.right); }
        if (overflowY !== "visible") { box.top = Math.max(box.top, clip.top); box.bottom = Math.min(box.bottom, clip.bottom); }
      }
      return box.right > box.left && box.bottom > box.top ? box : null;
    };
    const sample = (): RailSample => {
      const rail = document.querySelector(railSelector)!;
      const controls = Array.from(rail.querySelectorAll(railParts)).flatMap((part) => {
        if (part.closest("[data-rail-nudge]")) return [];
        const box = visibleBox(part);
        return box ? [{ box, label: part.closest("[data-commander-home]") ? "commander" : part.getAttribute("data-testid") ?? part.textContent }] : [];
      });
      const covered = Array.from(document.querySelectorAll(`[data-play-surface] :is(${cardSurfaces})`)).flatMap((card) => {
        const box = visibleBox(card);
        if (!box) return [];
        const control = controls.find(({ box: part }) => Math.min(box.right, part.right) - Math.max(box.left, part.left) > 0.5 &&
          Math.min(box.bottom, part.bottom) - Math.max(box.top, part.top) > 0.5);
        return control ? [{ card: card.getAttribute("data-permanent-card") ?? card.textContent, by: control.label }] : [];
      });
      const card = arrival && document.querySelector(arrival.card);
      const ghost = arrival && document.querySelector(arrival.ghost);
      const prompt = document.querySelector("[data-targeting-prompt]");
      const lane = card?.closest("[data-battlefield-row]");
      const lines: { center: number; ids: string[] }[] = [];
      for (const unit of Array.from(lane?.children ?? [])) {
        if (!(unit instanceof HTMLElement)) continue;
        const face = unit.matches("[data-permanent-card]") ? unit : unit.querySelector("[data-permanent-card]");
        if (!face || !visibleBox(face)) continue;
        // Flex aligns these items by their centers; offset geometry ignores springs.
        const center = unit.offsetTop + unit.offsetHeight / 2;
        let line = lines.find((line) => Math.abs(line.center - center) <= 1);
        if (!line) { line = { center, ids: [] }; lines.push(line); }
        line.ids.push(face.getAttribute("data-permanent-card")!);
      }
      return {
        covered, arrivalVisible: !!(arrival && document.querySelector(arrival.signal) && card && visibleBox(card)),
        ghostVisible: !!(ghost && visibleBox(ghost)),
        choosing: !!(prompt && visibleBox(prompt)), lines: lines.map(({ ids }) => ids),
      };
    };
    if (!arrival) return sample();
    const { promise, resolve } = Promise.withResolvers<RailSample>();
    (window as unknown as RailSampleWindow).__supportSample = promise;
    const deadline = performance.now() + 5_000;
    const channel = new MessageChannel();
    const next = () => requestAnimationFrame(() => channel.port2.postMessage(null));
    channel.port1.onmessage = () => {
      if (document.querySelector(arrival.signal) || performance.now() > deadline) {
        // Read after the next frame's reserve and fit callbacks.
        channel.port1.onmessage = () => {
          channel.port1.close();
          channel.port2.close();
          resolve(sample());
        };
      }
      next();
    };
    next();
  }, { cardSurfaces, railParts, railSelector, arrival });
}

async function expectClearRail(page: Page) {
  expect((await sampleClearRail(page))?.covered).toEqual([]);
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
      trace.changedAt = performance.now();
    });
    state = addBear(state, count);
    deliver({ ...state }, []);
    await expect(page.locator(`${creatureRow} [data-permanent-card='${id}']`)).toBeAttached();
    await expectNoReturns(page);
    await expectClearRail(page);
  }
});

for (const compact of [false, true]) {
  test(`${compact ? "compact viewport" : "custom rail"} keeps painted-overlap reservation`, async ({ page }) => {
    if (compact) await page.setViewportSize({ width: 1200, height: 490 });
    await openRailBoard(page, crowdedBoard(24), compact ? {} : {
      flexLayout: { activePreset: "custom", widgets: { actionRail: { dx: -1800, dy: -160 } } },
    });
    await expect(page.locator(`${viewer} [data-rail-line-width]`)).toHaveCount(0);
    await expect(page.locator(`${rows}[data-rail-padded="dock"]`)).toHaveCount(0);
    if (compact) {
      await expect(page.locator(`${viewer} [data-player-hud-anchor]`)).toBeVisible();
    } else {
      await expect.poll(() => page.locator(rows).evaluateAll((elements) =>
        elements.some((row) => parseFloat((row as HTMLElement).style.paddingLeft) > 0))).toBe(true);
    }
  });
}

for (const choice of [false, true]) {
  test(`a live support arrival and tap stay clear of the rail ${choice ? "with" : "without"} a choice open`, async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 768 });
    let state = crowdedBoard(20, 2, 6);
    if (choice) state = withSupportTargetChoice(state);
    const { actions, deliver } = await openRailBoard(page, state, { collapseSupport: "off" });
    if (choice) await expect(page.locator("[data-targeting-prompt]")).toBeVisible();
    const cards = page.locator(`${support} [data-permanent-card]`);
    await expect(cards).toHaveCount(6);
    const lineCount = () => cards.evaluateAll((cards) =>
      new Set(cards.map((card) => (card as HTMLElement).offsetTop)).size);
    await expect.poll(lineCount).toBe(1);
    await expect(page.locator(rows).filter({ has: page.locator("[data-permanent-card='1080']") }))
      .not.toHaveCSS("padding-right", "0px");
    const count = 16;
    const id = state.next_object_id + count - 1;
    const card = `${support} [data-permanent-card='${id}']`;
    const ghost = `${card} [data-exile-ghost='${id + 1}']`;
    await sampleClearRail(page, { card, ghost, signal: card });
    state = addLinkedSupport(state, count);
    deliver({ ...state }, []);
    const sampled = await page.evaluate(() => (window as unknown as RailSampleWindow).__supportSample);
    expect(sampled.covered).toEqual([]);
    expect(sampled.arrivalVisible).toBe(true);
    expect(sampled.ghostVisible).toBe(true);
    expect(sampled.choosing).toBe(choice);
    const arrivalLine = sampled.lines.find((line) => line.includes(String(id)));
    expect(arrivalLine).toBeDefined();
    expect(sampled.lines.some((line) => line !== arrivalLine && line.includes("1080"))).toBe(true);
    await sampleClearRail(page, { card, ghost, signal: `${card}[data-tap-angle]` });
    deliver({ ...state, objects: { ...state.objects, [id]: { ...state.objects[id], tapped: true } } }, []);
    const tapped = await page.evaluate(() => (window as unknown as RailSampleWindow).__supportSample);
    expect(tapped.covered).toEqual([]);
    expect(tapped.arrivalVisible).toBe(true);
    expect(tapped.ghostVisible).toBe(true);
    expect(tapped.choosing).toBe(choice);
    if (choice) {
      await page.locator("[data-permanent-card='1150']").click();
      await expect.poll(() => actions.map(({ action }) => action)).toContainEqual({
        type: "ChooseTarget", data: { target: { Object: 1150 } },
      });
    }
  });
}

test("the dock leaves a lands-only middle row at full width", async ({ page }) => {
  await openRailBoard(page, crowdedBoard(20, 2, 0));
  const middle = page.locator(rows).filter({ has: page.locator("[data-debug-label='Middle Row']") });
  await expect(middle).toHaveCSS("padding-right", "0px");
});