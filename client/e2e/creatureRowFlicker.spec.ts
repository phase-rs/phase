/// <reference lib="dom" />
import { expect, test, type Page } from "@playwright/test";
import { addBear, creatureRow, crowdedBoard, desktop, loadRailBoard, openRailAttachmentBoard, openRailBoard, railSelector, withManyLinkedExiles } from "./railFixture";

const docked = `${creatureRow}[data-rail-padded="dock"]`;
const budget = `${creatureRow} [data-rail-line-width]`;
const card = (id: number) => `${creatureRow} [data-permanent-card='${id}']`;
// Cover main's delayed remeasure passes, the fit's settle pass, and a quiet tail.
const OBSERVE_MS = 1_600;

type Layout = { padding: string; sizes: string; lines: string };
type Trace = {
  layouts: Layout[]; changedAt: number; sampledAt: number; sawHint: boolean;
  signal: string; firstSignalAt: number; signalFrames: number; overlaps: string[]; lastOverlaps: string[];
};
type TraceWindow = Window & { __creatureTrace: Trace };

async function recordCreatureLayout(page: Page) {
  await page.addInitScript(({ creatureRow, railSelector }) => {
    if (window !== window.top) return;
    const trace: Trace = {
      layouts: [], changedAt: 0, sampledAt: 0, sawHint: false,
      signal: "", firstSignalAt: 0, signalFrames: 0, overlaps: [], lastOverlaps: [],
    };
    (window as unknown as TraceWindow).__creatureTrace = trace;
    const visibleBox = (element: Element) => {
      const bounds = element.getBoundingClientRect();
      let { left, right, top, bottom } = bounds;
      left = Math.max(0, left); right = Math.min(innerWidth, right);
      top = Math.max(0, top); bottom = Math.min(innerHeight, bottom);
      if (getComputedStyle(element).visibility !== "visible") return null;
      for (let parent: Element | null = element; parent; parent = parent.parentElement) {
        const { overflowX, overflowY, opacity } = getComputedStyle(parent);
        if (Number(opacity) === 0) return null;
        if (parent === element || (overflowX === "visible" && overflowY === "visible")) continue;
        const clip = parent.getBoundingClientRect();
        if (overflowX !== "visible") { left = Math.max(left, clip.left); right = Math.min(right, clip.right); }
        if (overflowY !== "visible") { top = Math.max(top, clip.top); bottom = Math.min(bottom, clip.bottom); }
      }
      return right > left && bottom > top ? { left, right, top, bottom } : null;
    };
    // Sample after the frame's layout callbacks, not between reserve and fit.
    const channel = new MessageChannel();
    const next = () => requestAnimationFrame(() => channel.port2.postMessage(null));
    channel.port1.onmessage = () => {
      next();
      const rail = document.querySelector(railSelector);
      const row = document.querySelector<HTMLElement>(creatureRow);
      const lane = row?.querySelector("[data-battlefield-row='creatures']") ?? row;
      const faces = Array.from(row?.querySelectorAll<HTMLElement>("[data-permanent-card]") ?? [])
        .filter((face) => face.offsetWidth > 0 && !face.parentElement?.closest("[data-permanent-card]"));
      if (!rail || !row || !faces.length) return;
      const lines: { top: number; bottom: number; ids: string[] }[] = [];
      for (const face of faces) {
        // Layout offsets ignore the tap and shared-layout springs.
        const unit = face.closest<HTMLElement>("[data-row-unit], [data-staggered-group]") ?? face;
        let top = unit.offsetTop;
        for (let parent = unit.offsetParent; parent instanceof HTMLElement && parent !== lane; parent = parent.offsetParent) {
          top += parent.offsetTop;
        }
        const bottom = top + unit.offsetHeight;
        let line = lines.find((entry) => entry.top < bottom && entry.bottom > top);
        if (!line) { line = { top, bottom, ids: [] }; lines.push(line); }
        line.ids.push(face.dataset.permanentCard!);
      }
      const layout = {
        padding: `${row.style.paddingLeft}/${row.style.paddingRight}`,
        sizes: [...new Set(faces.map((face) => `${face.offsetWidth}x${face.offsetHeight}`))].sort().join(),
        lines: lines.map(({ ids }) => ids.join(",")).join("/"),
      };
      trace.sawHint ||= rail.querySelector("[data-rail-nudge]") !== null;
      trace.sampledAt = performance.now();
      if (JSON.stringify(layout) !== JSON.stringify(trace.layouts.at(-1))) {
        trace.changedAt = trace.sampledAt;
        trace.layouts.push(layout);
      }
      const controls = Array.from(rail.querySelectorAll(
        "[data-testid='turn-status-line'], button:not(.corner-action-offers button, .corner-action-fading button), " +
        ".corner-action-offers, .corner-action-panel, [data-combat-phase-indicator], [data-commander-home] [data-command-dock]",
      )).flatMap((part) => {
        if (part.closest("[data-rail-nudge]")) return [];
        const box = visibleBox(part);
        return box ? [box] : [];
      });
      const surfaces = row.querySelectorAll("[data-permanent-card], [data-exile-ghost], [data-attach-peek], [data-attachment-control]");
      trace.lastOverlaps = Array.from(surfaces).flatMap((surface) => {
        const box = visibleBox(surface);
        return box && controls.some((part) =>
          Math.min(box.right, part.right) - Math.max(box.left, part.left) > 0.5 &&
          Math.min(box.bottom, part.bottom) - Math.max(box.top, part.top) > 0.5)
          ? [surface.getAttribute("data-permanent-card") ?? surface.outerHTML.slice(0, 100)] : [];
      });
      const signal = trace.signal && document.querySelector(trace.signal);
      if (signal) {
        trace.firstSignalAt ||= trace.sampledAt;
        trace.signalFrames++;
        if (!visibleBox(signal)) trace.overlaps.push(`clipped: ${trace.signal}`);
        for (const overlap of trace.lastOverlaps) if (!trace.overlaps.includes(overlap)) trace.overlaps.push(overlap);
      }
    };
    next();
  }, { creatureRow, railSelector });
}

async function arm(page: Page, signal: string) {
  await page.evaluate((selector) => {
    const trace = (window as unknown as TraceWindow).__creatureTrace;
    trace.layouts = trace.layouts.slice(-1);
    trace.signal = selector;
    trace.firstSignalAt = 0;
    trace.signalFrames = 0;
    trace.overlaps = [];
  }, signal);
}

async function expectSteady(page: Page, { hint = false, signal = false, checkFit = true } = {}) {
  const started = await page.evaluate(() => performance.now());
  await expect.poll(() => page.evaluate(({ started, hint, signal, duration }) => {
    const trace = (window as unknown as TraceWindow).__creatureTrace;
    return (!hint || trace.sawHint) && (!signal || trace.signalFrames > 1) &&
      trace.sampledAt >= Math.max(started, trace.firstSignalAt) + duration;
  }, { started, hint, signal, duration: OBSERVE_MS })).toBe(true);
  const trace = await page.evaluate(() => (window as unknown as TraceWindow).__creatureTrace);
  if (checkFit) {
    for (const metric of ["padding", "sizes", "lines"] as const) {
      const values = trace.layouts.map((layout) => layout[metric]);
      const transitions = values.filter((value, i) => i === 0 || value !== values[i - 1]);
      expect(transitions).toEqual([...new Set(transitions)]);
    }
    expect(trace.sampledAt - trace.changedAt).toBeGreaterThanOrEqual(600);
  }
  expect(trace.lastOverlaps).toEqual([]);
  if (signal) expect(trace.overlaps).toEqual([]);
}

test.use({ viewport: desktop });

test("a full creature row does not bounce on cold load with first-run hints", async ({ page }) => {
  await recordCreatureLayout(page);
  await loadRailBoard(page, crowdedBoard(24));
  await expect(page.locator(`${railSelector} [data-commander-home] [data-command-dock]`)).toBeVisible();
  await expectSteady(page, { hint: true });
});

test("creatures 21 through 24 arrive clear of the dock without returning to a previous fit", async ({ page }) => {
  await recordCreatureLayout(page);
  let state = crowdedBoard(20);
  const { deliver } = await openRailBoard(page, state, { dismissedFlowHelpNudge: true, tapRotation: "mtga" });
  await expectSteady(page);
  let lastId = 0;
  for (let count = 21; count <= 24; count++) {
    lastId = state.next_object_id;
    await arm(page, card(lastId));
    state = addBear(state, count);
    deliver({ ...state }, []);
    await expect(page.locator(card(lastId))).toBeAttached();
    await expectSteady(page, { signal: true });
  }
  const tapped = `${card(lastId)}[data-tap-angle="8"]`;
  await arm(page, tapped);
  deliver({ ...state, objects: { ...state.objects, [lastId]: { ...state.objects[lastId], tapped: true } } },
    [{ type: "PermanentTapped", data: { object_id: lastId } }]);
  await expect(page.locator(tapped)).toBeVisible();
  await expectSteady(page, { signal: true, checkFit: false });
});

test("opening a short creature pile makes room beside the dock", async ({ page }) => {
  await openRailBoard(page, crowdedBoard(4), { dismissedFlowHelpNudge: true });
  await expect(page.locator(docked)).toHaveCount(0);
  await page.locator(creatureRow).getByRole("button", { name: "Expand Grizzly Bears group" }).click();
  await expect(page.locator(`${creatureRow} [data-expanded-groups]`)).toBeVisible();
  await expect(page.locator(docked)).toBeVisible();
});

test("a creature and its attachments stay clear when their fan opens", async ({ page }) => {
  await recordCreatureLayout(page);
  await openRailAttachmentBoard(page, 1050, 32);
  const host = page.locator(card(1050));
  const gutter = await page.locator(docked).evaluate((row) => (row as HTMLElement).style.paddingRight);
  await arm(page, "[data-attachment-fan]");
  await host.getByRole("button", { name: "Show 31 hidden attached cards" }).click();
  const fan = page.locator("[data-attachment-fan]");
  await expect(fan.locator("[data-object-id]")).toHaveCount(33);
  await expect(page.locator(docked)).toHaveCSS("padding-right", gutter);
  await expectSteady(page, { signal: true, checkFit: false });
});

test("many linked exiles do not feed back into the creature gutter", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 768 });
  await recordCreatureLayout(page);
  const state = crowdedBoard(16);
  const { deliver } = await openRailBoard(page, withManyLinkedExiles(state, 1050, 1), { dismissedFlowHelpNudge: true });
  const host = page.locator(card(1050));
  const ghost = `${card(1050)} [data-exile-ghost='${state.next_object_id}']`;
  await expect(page.locator(ghost)).toBeVisible();
  const gutter = await page.locator(docked).evaluate((row) => (row as HTMLElement).style.paddingRight);
  await arm(page, `${card(1050)} [aria-label="+31 more exiled"]`);
  deliver({ ...withManyLinkedExiles(state, 1050, 32) }, []);
  await expect(host.getByLabel("+31 more exiled")).toBeInViewport();
  await expect(host.locator(":scope > [data-exile-ghost]")).toHaveCount(1);
  await expect(page.locator(docked)).toHaveCSS("padding-right", gutter);
  await expectSteady(page, { signal: true, checkFit: false });
});

test("a custom action rail does not use the counted creature reserve", async ({ page }) => {
  await openRailBoard(page, crowdedBoard(24), {
    flexLayout: { activePreset: "custom", widgets: { actionRail: { dx: -1800, dy: -160 } } },
  });
  await expect(page.locator(budget)).toHaveCount(0);
  await expect(page.locator(docked)).toHaveCount(0);
});

test("compact resize hands off the creature gutter and restores it on desktop", async ({ page }) => {
  await openRailBoard(page, crowdedBoard(24), { dismissedFlowHelpNudge: true });
  const row = page.locator(creatureRow);
  await expect(page.locator(docked)).toBeVisible();
  const gutter = await row.evaluate((element) => element.style.paddingRight);
  await page.setViewportSize({ width: 1024, height: 499 });
  await expect(page.locator(budget)).toHaveCount(0);
  await expect(page.locator(docked)).toHaveCount(0);
  await expect.poll(() => row.evaluate((element) => Boolean(
    (element.style.paddingLeft || element.style.paddingRight) && !element.dataset.railPadded,
  ))).toBe(false);
  await page.setViewportSize(desktop);
  await expect(page.locator(docked)).toBeVisible();
  await expect(row).toHaveCSS("padding-right", gutter);
  expect(await row.evaluate((element) => element.style.paddingLeft)).toBe("");
});