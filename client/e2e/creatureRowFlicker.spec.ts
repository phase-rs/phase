/// <reference lib="dom" />
import { expect, test, type Page } from "@playwright/test";
import type { GameState } from "../src/adapter/types.ts";
import {
  creatureRow, crowdedBoard, desktop, equippedRailBoard, loadRailBoard, openRailAttachmentBoard,
  openRailBoard, prepareSmallLane, quietRail, railSelector, smallRailBoard, smallViewport, staggeredBoard, withManyLinkedExiles,
} from "./railFixture";

const docked = `${creatureRow}[data-rail-padded="dock"]`;
const budget = `${creatureRow} [data-rail-line-width]`;
const card = (id: number) => `${creatureRow} [data-permanent-card='${id}']`;
// Cover main's delayed remeasure passes, the fit's settle pass, and a quiet tail.
const OBSERVE_MS = 1_600;
// After a cold load the cards may still take their final size once, about a second after the first paint.
const SETTLED_MS = 2_000;

type Layout = { padding: string; sizes: string; lines: string };
type Trace = {
  layouts: Layout[]; changedAt: number; sampledAt: number; sawHint: boolean;
  signal: string; firstSignalAt: number; signalFrames: number; overlaps: string[];
};
type TraceWindow = Window & { __creatureTrace: Trace };

async function recordCreatureLayout(page: Page) {
  await page.addInitScript(({ creatureRow, railSelector }) => {
    if (window !== window.top) return;
    const trace: Trace = {
      layouts: [], changedAt: 0, sampledAt: 0, sawHint: false,
      signal: "", firstSignalAt: 0, signalFrames: 0, overlaps: [],
    };
    (window as unknown as TraceWindow).__creatureTrace = trace;
    const visibleBox = (element: Element, requireWhole = false) => {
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
      if (requireWhole && Math.max(left - bounds.left, bounds.right - right, top - bounds.top, bounds.bottom - bottom) > 0.5) return null;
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
      const sampledAt = performance.now();
      const signal = rail && faces.length && trace.signal ? row?.querySelector(trace.signal) : null;
      if (signal) {
        trace.firstSignalAt ||= sampledAt;
        trace.signalFrames++;
      }
      if (trace.firstSignalAt && (!signal || !visibleBox(signal, true))) {
        const lost = `missing or clipped: ${trace.signal}`;
        if (!trace.overlaps.includes(lost)) trace.overlaps.push(lost);
      }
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
      trace.sampledAt = sampledAt;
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
      surfaces.forEach((surface) => {
        const box = visibleBox(surface);
        if (box && controls.some((part) =>
          Math.min(box.right, part.right) - Math.max(box.left, part.left) > 0.5 &&
          Math.min(box.bottom, part.bottom) - Math.max(box.top, part.top) > 0.5)) {
          const overlap = surface.getAttribute("data-permanent-card") ?? surface.outerHTML.slice(0, 100);
          if (!trace.overlaps.includes(overlap)) trace.overlaps.push(overlap);
        }
      });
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

// Waits until the board holds still, then starts recording afresh: a row that keeps changing never gets here.
async function settle(page: Page) {
  await expect.poll(() => page.evaluate(() => {
    const trace = (window as unknown as TraceWindow).__creatureTrace;
    return trace.layouts.length ? trace.sampledAt - trace.changedAt : 0;
  }), { timeout: 15_000 }).toBeGreaterThanOrEqual(SETTLED_MS);
  await arm(page, "");
}

async function expectSteady(page: Page, {
  hint = false, signal = false, keepGutter = false, keepSizes = false, duration = OBSERVE_MS,
} = {}) {
  const started = await page.evaluate(() => performance.now());
  await expect.poll(() => page.evaluate(({ started, hint, signal, duration }) => {
    const trace = (window as unknown as TraceWindow).__creatureTrace;
    return (!hint || trace.sawHint) && (!signal || trace.signalFrames > 1) &&
      trace.sampledAt >= Math.max(started, trace.firstSignalAt) + duration;
  }, { started, hint, signal, duration })).toBe(true);
  const trace = await page.evaluate(() => (window as unknown as TraceWindow).__creatureTrace);
  for (const metric of ["padding", "sizes", "lines"] as const) {
    const values = trace.layouts.map((layout) => layout[metric]);
    const transitions = values.filter((value, i) => i === 0 || value !== values[i - 1]);
    expect(transitions).toEqual([...new Set(transitions)]);
    if ((keepGutter && metric === "padding") || (keepSizes && metric === "sizes")) expect(transitions).toHaveLength(1);
  }
  expect(trace.sampledAt - trace.changedAt).toBeGreaterThanOrEqual(600);
  expect(trace.overlaps).toEqual([]);
}

test.use({ viewport: desktop });

test("a full creature row does not bounce on cold load with first-run hints", async ({ page }) => {
  await recordCreatureLayout(page);
  await loadRailBoard(page, crowdedBoard(24));
  await expect(page.locator(`${railSelector} [data-commander-home] [data-command-dock]`)).toBeVisible();
  await settle(page);
  await expectSteady(page, { hint: true, keepGutter: true, keepSizes: true, duration: 3_000 });
});

test("creatures 21 through 24 arrive clear of the dock without returning to a previous fit", async ({ page }) => {
  await recordCreatureLayout(page);
  let state = crowdedBoard(20);
  const { deliver } = await openRailBoard(page, state, { dismissedFlowHelpNudge: true, tapRotation: "mtga" });
  await settle(page);
  await expectSteady(page);
  let lastId = 0;
  for (let count = 21; count <= 24; count++) {
    lastId = state.next_object_id;
    await arm(page, card(lastId));
    state = crowdedBoard(count);
    deliver({ ...state }, []);
    await expect(page.locator(card(lastId))).toBeAttached();
    await expectSteady(page, { signal: true });
  }
  const tapped = `${card(lastId)}[data-tap-angle="8"]`;
  await arm(page, tapped);
  deliver({ ...crowdedBoard(24, true) }, [{ type: "PermanentTapped", data: { object_id: lastId } }]);
  await expect(page.locator(tapped)).toBeVisible();
  await expectSteady(page, { signal: true, keepGutter: true });
});

test("opening a short creature pile makes room beside the dock", async ({ page }) => {
  await recordCreatureLayout(page);
  await openRailBoard(page, crowdedBoard(4), { dismissedFlowHelpNudge: true });
  await expect(page.locator(docked)).toHaveCount(0);
  await expectSteady(page);
  const expanded = `${creatureRow} [data-expanded-groups]`;
  await arm(page, `${expanded} [data-permanent-card='3001']`);
  await page.locator(creatureRow).getByRole("button", { name: "Expand Grizzly Bears group" }).click();
  await expect(page.locator(expanded)).toBeVisible();
  await expect(page.locator(docked)).toBeVisible();
  await expectSteady(page, { signal: true });
});

test("four staggered creature piles include their offsets and stay clear of the dock", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await recordCreatureLayout(page);
  const { deliver } = await openRailBoard(page, staggeredBoard(1), {
    dismissedFlowHelpNudge: true, tapRotation: "classic",
  });
  await expect(page.locator(budget)).toHaveAttribute("data-rail-line-width", /^\d+$/);
  const singleWidth = Number(await page.locator(budget).getAttribute("data-rail-line-width"));
  // Four unshrunk 200×150 faces must have room to reach their diagonal in a quarter turn.
  expect(singleWidth).toBeGreaterThanOrEqual(4 * Math.hypot(200, 150));
  await expectSteady(page);
  const pile = `${creatureRow} [data-staggered-group]`;
  await arm(page, `${pile} [data-permanent-card='1065']`);
  deliver({ ...staggeredBoard(4) }, []);
  await expect(page.locator(pile)).toHaveCount(4);
  await expect(page.locator(budget)).toHaveAttribute("data-rail-line-width", String(singleWidth + 4 * 3 * 20));
  await expect(page.locator(docked)).toBeVisible();
  await expectSteady(page, { signal: true });
});

test("staggered faces need the gutter even when the base line fits beside the rail", async ({ page }) => {
  // Leave more than the ~992px base budget but less than the 1064px staggered
  // line between the panel and its mirror across the centre of the board.
  await page.setViewportSize({ width: 1380, height: 1080 });
  const { deliver } = await openRailBoard(page, staggeredBoard(1), {
    dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
    logPanelLastChoice: "closed", tapRotation: "mtga",
  });
  const line = page.locator(budget);
  const gutter = page.locator(docked);
  const rail = page.locator(railSelector);
  const panelSelector = `${railSelector} [data-action-button-panel]`;
  const panel = page.locator(panelSelector);
  await expect(line).toHaveAttribute("data-rail-line-width", /^\d+$/);
  const base = Number(await line.getAttribute("data-rail-line-width"));

  // Lift the real dock into the creatures' band without changing its horizontal reach.
  await expect(panel).toBeVisible();
  const single = (await page.locator(card(1062)).boundingBox())!;
  const controls = (await panel.boundingBox())!;
  const bottom = await rail.evaluate((element) => parseFloat(getComputedStyle(element).bottom));
  const lift = controls.y + controls.height / 2 - (single.y + single.height / 2);
  await page.addStyleTag({ content: `${railSelector} { bottom: ${bottom + lift}px !important; }` });
  await expect(gutter).toHaveCount(0);

  deliver({ ...staggeredBoard(4) }, []);
  await expect(gutter).toHaveCount(1);
  const lastFace = page.locator(card(1065));
  const contact = () => lastFace.evaluate((face, selector) => {
    const card = face.getBoundingClientRect();
    const rail = document.querySelector(selector)!.getBoundingClientRect();
    return {
      gap: rail.left - card.right,
      overlapX: Math.min(card.right, rail.right) - Math.max(card.left, rail.left),
      overlapY: Math.min(card.bottom, rail.bottom) - Math.max(card.top, rail.top),
    };
  }, panelSelector);
  await expect.poll(async () => (await contact()).gap).toBeGreaterThan(2);

  // Keep the piles and dock fixed, but feed the reserve the width without offsets.
  await line.evaluate((element, width) => element.setAttribute("data-rail-line-width", String(width)), base);
  await expect(gutter).toHaveCount(0);
  await expect.poll(async () => {
    const { overlapX, overlapY } = await contact();
    return Math.min(overlapX, overlapY);
  }).toBeGreaterThan(2);
});

test("a creature and its attachments stay clear when their fan opens", async ({ page }) => {
  await recordCreatureLayout(page);
  await openRailAttachmentBoard(page, 1050, 4);
  const host = page.locator(card(1050));
  const peeks = host.locator(":scope > [data-attach-peek]");
  await expect(page.locator(docked)).toBeVisible();
  await expect(peeks).toHaveCount(1);
  await expectSteady(page);
  await arm(page, `${card(1050)} > :nth-child(4 of [data-attach-peek])`);
  await host.click();
  await expect(peeks).toHaveCount(4);
  await expect(peeks.last()).toBeVisible();
  await expect(host).toHaveAttribute("data-fan-reserve", /^[1-9]\d*$/);
  await expect(page.locator("[data-attachment-fan]")).toHaveCount(0);
  await expectSteady(page, { signal: true });
});

test("many linked exiles do not feed back into the creature gutter", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 768 });
  await recordCreatureLayout(page);
  const state = withManyLinkedExiles(16, 1050, 1);
  const { deliver } = await openRailBoard(page, state, { dismissedFlowHelpNudge: true });
  const host = page.locator(card(1050));
  const ghost = `${card(1050)} [data-exile-ghost='${state.exile[0]}']`;
  await expect(page.locator(ghost)).toBeVisible();
  await expect(page.locator(docked)).toBeVisible();
  await expectSteady(page);
  await arm(page, `${card(1050)} [aria-label="+31 more exiled"]`);
  deliver({ ...withManyLinkedExiles(16, 1050, 32) }, []);
  await expect(host.getByLabel("+31 more exiled")).toBeInViewport();
  await expect(host.locator(":scope > [data-exile-ghost]")).toHaveCount(1);
  await expectSteady(page, { signal: true, keepGutter: true });
});

test("a custom action rail does not use the counted creature reserve", async ({ page }) => {
  await openRailBoard(page, crowdedBoard(24), {
    flexLayout: { activePreset: "custom", widgets: { actionRail: { dx: -1800, dy: -160 } } },
  });
  await expect(page.locator(budget)).toHaveCount(0);
  await expect(page.locator(docked)).toHaveCount(0);
});

async function openSmallLane(page: Page, state: GameState, gap = 40, tapRotation = "mtga") {
  await page.setViewportSize(smallViewport);
  await recordCreatureLayout(page);
  const { deliver, row, panel, nearestControl } = await prepareSmallLane(page, gap, tapRotation);
  const lastFace = page.locator(card(1070));
  await arm(page, card(1070));
  deliver({ ...state }, []);
  await expect(lastFace).toBeVisible();
  const bounds = await row.evaluate((element) => {
    const lane = element.getBoundingClientRect();
    const area = element.parentElement!;
    return { bottom: lane.bottom, right: lane.right, floor: area.getBoundingClientRect().bottom - parseFloat(getComputedStyle(area).paddingBottom) };
  });
  const controls = (await panel.boundingBox())!;
  expect(controls.y).toBeGreaterThan(bounds.bottom + 2);
  expect(controls.y).toBeLessThan(bounds.floor);
  expect(bounds.right - controls.x).toBeGreaterThan(150);
  expect(Math.abs(await nearestControl() - bounds.bottom - gap)).toBeLessThan(1);
  return row;
}

test("one linked exile keeps the gutter with controls far below the lane", async ({ page }) => {
  await openSmallLane(page, smallRailBoard(1070, 1));
  await expect(page.locator(`${card(1070)} [data-exile-ghost]`)).toBeVisible();
  await expect(page.locator(docked)).toBeVisible();
  await expectSteady(page, { signal: true });
});

test("opening two interior exiles keeps the unlinked end creature clear of the rail", async ({ page }) => {
  await openSmallLane(page, smallRailBoard(1058, 2));
  const host = page.locator(card(1058));
  const ghosts = host.locator(":scope > [data-exile-ghost]");
  const neighbour = page.locator(card(1070));
  await expect(ghosts).toHaveCount(1);
  await expect(neighbour.locator("[data-exile-ghost]")).toHaveCount(0);
  await expectSteady(page, { signal: true });
  await expect(page.locator(docked)).toBeVisible();
  expect((await neighbour.boundingBox())!.x).toBeGreaterThan((await host.boundingBox())!.x);
  // Keep the same trace from before selection through deselection, including hover frames.
  await arm(page, card(1070));
  for (const visible of [2, 1]) {
    await host.click();
    await page.mouse.move(1, 1);
    await expect(ghosts).toHaveCount(visible);
    await expectSteady(page, { signal: true, keepGutter: true, keepSizes: true });
    await expect(ghosts).toHaveCount(visible);
    await expect(ghosts.last()).toBeVisible();
  }
});

for (const rotation of ["classic", "mtga"]) {
  for (const tapped of [false, true]) {
    test(`a ${tapped ? "tapped" : "standing"} interior host keeps its attachment control and unlinked end neighbour clear of the rail (${rotation})`, async ({ page }) => {
      await checkInteriorFan(page, rotation, tapped);
    });
  }
}

async function checkInteriorFan(page: Page, rotation: string, tapped: boolean) {
  await openSmallLane(page, equippedRailBoard(1054, 3, tapped), 4, rotation);
  const host = page.locator(card(1054));
  const neighbour = page.locator(card(1070));
  const peeks = host.locator(":scope > [data-attach-peek]");
  await expect(peeks).toHaveCount(1);
  if (tapped) await expect(host).toHaveAttribute("data-tap-angle", rotation === "classic" ? "90" : "8");
  else await expect(host).not.toHaveAttribute("data-tap-angle");
  await expect(host.locator(":scope > [data-attachment-control]")).toBeInViewport();
  await expect(neighbour.locator("[data-attach-peek], [data-exile-ghost]")).toHaveCount(0);
  await expect(page.locator(docked)).toBeVisible();
  await expectSteady(page, { signal: true });
  expect((await neighbour.boundingBox())!.x).toBeGreaterThan((await host.boundingBox())!.x);

  await arm(page, card(1070));
  await host.click();
  await page.mouse.move(1, 1);
  await expect(peeks).toHaveCount(3);
  await expect(peeks.last()).toBeVisible();
  await expect(host).toHaveAttribute("data-fan-reserve", /^[1-9]\d*$/);
  await expectSteady(page, { signal: true, keepGutter: tapped && rotation === "classic", keepSizes: true });
  await expect(peeks).toHaveCount(3);
  expect((await neighbour.boundingBox())!.x).toBeGreaterThan((await host.boundingBox())!.x);
}

test("opening twelve linked exiles on a short line stays clear of the dock", async ({ page }) => {
  await recordCreatureLayout(page);
  await openRailBoard(page, smallRailBoard(1058, 12, 3), quietRail);
  const host = page.locator(card(1058));
  const ghosts = host.locator(":scope > [data-exile-ghost]");
  await expect(ghosts).toHaveCount(1);
  await expect(page.locator(docked)).toBeVisible();
  await expectSteady(page);
  await arm(page, card(1058));
  await host.click();
  await page.mouse.move(1, 1);
  await expect(ghosts).toHaveCount(12);
  await expect(ghosts.last()).toBeInViewport();
  await expectSteady(page, { signal: true, keepGutter: true });
  await expect(ghosts).toHaveCount(12);
});

test("six ordinary creatures keep their full lane with controls far below it", async ({ page }) => {
  const row = await openSmallLane(page, smallRailBoard(1070, 0));
  await expectSteady(page, { signal: true, keepGutter: true });
  await expect(page.locator(docked)).toHaveCount(0);
  const heights = await row.locator("[data-permanent-card]").evaluateAll((faces) =>
    faces.map((face) => face.getBoundingClientRect().height));
  expect(heights).toHaveLength(6);
  // The unpadded ~776px lane fits the six upright faces at about 91px on main.
  expect(Math.min(...heights)).toBeGreaterThanOrEqual(86);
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