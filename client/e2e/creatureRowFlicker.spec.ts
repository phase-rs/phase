/// <reference lib="dom" />
/// <reference lib="es2024.promise" />
import { expect, test, type Locator, type Page } from "@playwright/test";
import { addBear, addLinkedSupport, addSupport, creatureRow, crowdedBoard, desktop, loadRailBoard, openRailAttachmentBoard, openRailBoard, railSelector, showLandCounters, tapRailCard, viewer, withManyLinkedExiles, withSupportTargetChoice } from "./railFixture";

const rows = `${viewer} [data-rail-yield]`;
const support = `${viewer} [data-flex-zone='support-col']`;
const lands = `${viewer} [data-flex-zone='lands-col']`;
const cardSurfaces = "[data-permanent-card], [data-staggered-group], [data-exile-ghost], [data-zone-summary], [data-attachment-control], " +
  "[data-creature-pile-launcher], [data-command-dock] [data-object-id]";
const railParts = "[data-testid='turn-status-line'], button:not(.corner-action-fading button), .corner-action-panel, " +
  "[data-combat-phase-indicator], [data-commander-home] [data-command-dock]";

type Row = { name: string; padding: string; cardSize: string; lines: string };
type Trace = { frames: Row[][]; changedAt: number; sampledAt: number; sawHint: boolean };
type TraceWindow = { __railTrace: Trace };
// Cover the 450/500ms remeasures, the 900ms row settle, and a quiet tail.
const OBSERVE_MS = 1_600;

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

async function layoutWindow(page: Page, firstRun = false) {
  await expect.poll(() => page.evaluate((requireHint) => {
    const { frames, sawHint } = (window as unknown as TraceWindow).__railTrace;
    return frames.length > 0 && (!requireHint || sawHint);
  }, firstRun)).toBe(true);
  return page.evaluate(async (windowMs) => {
    const { promise, resolve } = Promise.withResolvers<void>();
    setTimeout(resolve, windowMs);
    await promise;
    return (window as unknown as TraceWindow).__railTrace;
  }, OBSERVE_MS);
}

async function expectNoReturns(page: Page, firstRun = false) {
  const trace = await layoutWindow(page, firstRun);
  for (const name of ["creatures", "support"]) {
    const layouts = trace.frames.flatMap((frame) => frame.filter((row) => row.name === name));
    expect(layouts.length).toBeGreaterThan(0);
    for (const metric of ["padding", "cardSize", "lines"] as const) {
      const values = layouts.map((layout) => layout[metric]).filter(Boolean);
      const transitions = values.filter((value, i) => i === 0 || value !== values[i - 1]);
      expect({ name, metric, transitions }).toEqual({ name, metric, transitions: [...new Set(transitions)] });
    }
  }
  expect(trace.sampledAt - trace.changedAt).toBeGreaterThanOrEqual(600);
}

type RailSample = {
  covered: { card: string | null; by: string | null }[];
  arrivalVisible: boolean;
  ghostVisible: boolean;
  lines: string[][];
  choosing: boolean;
  rotation: number;
  tapFlash: boolean;
  missing: string[];
  paddingRight: string | null;
};
type RailSampleWindow = { __supportSample: Promise<RailSample[]> };
type SupportSample = { card: string; ghost?: string; signal: string; existingCards?: string[] };

async function sampleClearRail(page: Page, {
  arrival,
  surfaces = `[data-play-surface] :is(${cardSurfaces}), [data-attachment-fan] [data-object-id]`,
}: { arrival?: SupportSample; surfaces?: string } = {}) {
  return page.evaluate(({ surfaces, railParts, railSelector, arrival, windowMs }) => {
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
    const sample = (includeLines = false): RailSample => {
      const rail = document.querySelector(railSelector)!;
      const controls = Array.from(rail.querySelectorAll(railParts)).flatMap((part) => {
        if (part.closest("[data-rail-nudge]")) return [];
        const box = visibleBox(part);
        return box ? [{ box, label: part.closest("[data-commander-home]") ? "commander" : part.getAttribute("data-testid") ?? part.textContent }] : [];
      });
      const covered = Array.from(document.querySelectorAll(surfaces)).flatMap((card) => {
        const box = visibleBox(card);
        if (!box) return [];
        const control = controls.find(({ box: part }) => Math.min(box.right, part.right) - Math.max(box.left, part.left) > 0.5 &&
          Math.min(box.bottom, part.bottom) - Math.max(box.top, part.top) > 0.5);
        return control ? [{ card: card.getAttribute("data-permanent-card") ?? card.textContent, by: control.label }] : [];
      });
      const card = arrival && document.querySelector(arrival.card);
      const ghost = arrival?.ghost && document.querySelector(arrival.ghost);
      const prompt = document.querySelector("[data-targeting-prompt]");
      const lane = includeLines ? card?.closest("[data-battlefield-row]") : null;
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
      const transform = card?.hasAttribute("data-tap-angle") ? getComputedStyle(card).transform : "none";
      const turn = transform === "none" ? null : new DOMMatrixReadOnly(transform);
      return {
        covered, arrivalVisible: !!(arrival && document.querySelector(arrival.signal) && card && visibleBox(card)),
        ghostVisible: !!(ghost && visibleBox(ghost)),
        choosing: !!(prompt && visibleBox(prompt)), lines: lines.map(({ ids }) => ids),
        rotation: turn ? Math.atan2(turn.b, turn.a) * 180 / Math.PI : 0,
        tapFlash: !!card?.querySelector("[data-tap-flash]"),
        missing: (arrival?.existingCards ?? []).filter((selector) => {
          const existing = document.querySelector(selector);
          return !existing || !visibleBox(existing);
        }),
        paddingRight: card?.closest<HTMLElement>("[data-rail-yield]")?.style.paddingRight ?? null,
      };
    };
    if (!arrival) return sample();
    const { promise, resolve } = Promise.withResolvers<RailSample[]>();
    (window as unknown as RailSampleWindow).__supportSample = promise;
    const samples: RailSample[] = [];
    const channel = new MessageChannel();
    let frame = 0;
    let stop = setTimeout(finish, 5_000);
    function finish() {
      clearTimeout(stop);
      cancelAnimationFrame(frame);
      channel.port1.close();
      channel.port2.close();
      resolve(samples);
    }
    const next = () => {
      channel.port2.postMessage(null);
      frame = requestAnimationFrame(next);
    };
    channel.port1.onmessage = () => {
      if (samples.length === 0) {
        if (!document.querySelector(arrival.signal)) return;
        clearTimeout(stop);
        stop = setTimeout(finish, windowMs);
      }
      // Include the signal frame, then sample after each frame's layout callbacks.
      samples.push(sample(samples.length === 0));
    };
    frame = requestAnimationFrame(next);
  }, { surfaces, railParts, railSelector, arrival, windowMs: OBSERVE_MS });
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
  const initial = await layoutWindow(page);
  expect(initial.sampledAt - initial.changedAt).toBeGreaterThanOrEqual(600);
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

test("a custom rail keeps its painted-overlap reservation on the left", async ({ page }) => {
  await openRailBoard(page, crowdedBoard(24), {
    flexLayout: { activePreset: "custom", widgets: { actionRail: { dx: -1800, dy: -160 } } },
  });
  await expect(page.locator(`${viewer} [data-rail-line-width]`)).toHaveCount(0);
  await expect(page.locator(`${rows}[data-rail-padded="dock"]`)).toHaveCount(0);
  await expect.poll(() => page.locator(rows).evaluateAll((elements) =>
    elements.some((row) => parseFloat((row as HTMLElement).style.paddingLeft) > 0))).toBe(true);
});

test("resizing to compact uses painted-overlap padding and gives it back on desktop", async ({ page }) => {
  await openRailBoard(page, addLinkedSupport(crowdedBoard(24), 16), {
    collapseSupport: "off", cardSize: "large", dismissedFlowHelpNudge: true,
    dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
  });
  const dockedRows = page.locator(`${rows}[data-rail-padded="dock"]`);
  const mainRows = page.locator(`${rows}[data-rail-padded]:not([data-rail-padded="dock"])`);
  const orphans = () => page.locator(rows).evaluateAll((items) => items.filter((item) => {
    const { style, dataset } = item as HTMLElement;
    return dataset.railPadded === undefined && !!(style.paddingLeft || style.paddingRight || dataset.railCrowded !== undefined);
  }).length);
  await expect(dockedRows.first()).toBeVisible();

  await page.setViewportSize({ width: 1024, height: 499 });
  await expect(page.locator(`${viewer} [data-player-hud-anchor]`)).toBeVisible();
  await expect(dockedRows).toHaveCount(0);
  await expect.poll(() => mainRows.evaluateAll((items) => items.some((item) => {
    const { paddingLeft, paddingRight } = (item as HTMLElement).style;
    return (parseFloat(paddingLeft) || 0) + (parseFloat(paddingRight) || 0) > 0;
  }))).toBe(true);
  await expect.poll(orphans).toBe(0);

  await page.setViewportSize(desktop);
  await expect(dockedRows.first()).toBeVisible();
  await expect(mainRows).toHaveCount(0);
  await expect(page.locator(`${rows}[data-rail-crowded]`)).toHaveCount(0);
  await expect.poll(orphans).toBe(0);
});

for (const { zone, hostId, width, choice } of [
  { zone: "support", hostId: 1085, width: 1280, choice: false },
  { zone: "support", hostId: 1085, width: 1024, choice: true },
  { zone: "lands", hostId: 1000, width: 1024, choice: false },
]) {
  test(`an expanded 32-Aura ${zone} stack leaves support clear of the dock${choice ? " during an attachment choice" : ""}`, async ({ page }) => {
    await page.setViewportSize({ width, height: 768 });
    await openRailAttachmentBoard(page, hostId, 32, { choice });
    const host = page.locator(`${viewer} [data-flex-zone='${zone}-col'] [data-permanent-card='${hostId}']`);
    const docked = page.locator(`${rows}[data-rail-padded="dock"]`).filter({ has: host });
    const peeks = host.locator(":scope > [data-attach-peek]");
    await expect(docked).toBeVisible();
    if (!choice) {
      await expect(peeks).toHaveCount(1);
      await host.click();
    }
    await expect(peeks).toHaveCount(32);
    const middle = docked.locator("[data-debug-label='Middle Row']");
    await expect.poll(() => middle.evaluate((row) => {
      const column = row.querySelector("[data-flex-zone='support-col']")!;
      return column.getBoundingClientRect().right - row.getBoundingClientRect().right;
    })).toBeLessThanOrEqual(1);
    await expect.poll(async () =>
      (await sampleClearRail(page, { surfaces: `${support} [data-permanent-card]` }))?.covered).toEqual([]);
  });
}

test("a docked two-Aura fan keeps its attachment control and ring unclipped at 2× scale", async ({ page }) => {
  await page.setViewportSize({ width: 3840, height: 2160 });
  const ids = await openRailAttachmentBoard(page, 1085, 2);
  const host = page.locator(`${support} [data-permanent-card='1085']`);
  const docked = page.locator(`${rows}[data-rail-padded="dock"]`).filter({ has: host });
  await expect(docked).toBeVisible();
  await host.click();
  const control = host.getByRole("button", { name: /^View .+ 2 attached cards$/ });
  await expect.poll(() => control.evaluate((button: HTMLButtonElement) => {
    const box = button.getBoundingClientRect();
    // The control's ring-2 is an outer 2 CSS px shadow, outside its border box.
    const ring = 2 * box.width / button.offsetWidth;
    const clippedBy: string[] = [];
    for (let parent = button.parentElement; parent; parent = parent.parentElement) {
      const { overflowX, overflowY } = getComputedStyle(parent);
      const bounds = parent.getBoundingClientRect();
      const scale = bounds.width / parent.offsetWidth;
      const left = bounds.left + parent.clientLeft * scale;
      const top = bounds.top + parent.clientTop * scale;
      const right = left + parent.clientWidth * scale;
      const bottom = top + parent.clientHeight * scale;
      if ((overflowX !== "visible" && (box.left - ring < left - 0.5 || box.right + ring > right + 0.5)) ||
          (overflowY !== "visible" && (box.top - ring < top - 0.5 || box.bottom + ring > bottom + 0.5))) {
        clippedBy.push(parent.getAttribute("data-battlefield-row") ?? parent.className);
      }
      if (parent.matches("[data-rail-yield]")) break;
    }
    return clippedBy;
  })).toEqual([]);
  await control.click();
  await expect(page.locator("[data-attachment-fan] [data-object-id]")).toHaveCount(ids.length + 1);
});

function expectSupportFrames(frames: RailSample[], choosing: boolean) {
  expect(frames.length).toBeGreaterThan(1);
  expect(frames.flatMap(({ covered }, frame) => covered.map((overlap) => ({ frame, ...overlap })))).toEqual([]);
  expect(frames.findIndex((sample) => !sample.arrivalVisible || !sample.ghostVisible || sample.choosing !== choosing)).toBe(-1);
}

for (const choice of [false, true]) {
  test(`a live support arrival and tap stay clear of the rail ${choice ? "with" : "without"} a choice open`, async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 768 });
    await page.emulateMedia({ reducedMotion: "no-preference" });
    let state = crowdedBoard(20, 2, 6);
    if (choice) state = withSupportTargetChoice(state);
    const { actions, deliver } = await openRailBoard(page, state, { collapseSupport: "off", tapRotation: "mtga" });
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
    await sampleClearRail(page, { arrival: { card, ghost, signal: card } });
    state = addLinkedSupport(state, count);
    deliver({ ...state }, []);
    const arrived = await page.evaluate(() => (window as unknown as RailSampleWindow).__supportSample);
    expectSupportFrames(arrived, choice);
    const lines = arrived[0].lines;
    const arrivalLine = lines.find((line) => line.includes(String(id)));
    expect(arrivalLine).toBeDefined();
    expect(lines.some((line) => line !== arrivalLine && line.includes("1080"))).toBe(true);
    await sampleClearRail(page, { arrival: { card, ghost, signal: `${card}[data-tap-angle]` } });
    deliver({ ...tapRailCard(state, id) }, [
      { type: "PermanentTapped", data: { object_id: id } },
    ]);
    const tapped = await page.evaluate(() => (window as unknown as RailSampleWindow).__supportSample);
    expectSupportFrames(tapped, choice);
    expect(tapped.some(({ tapFlash, rotation }) => tapFlash && rotation > 0.25 && rotation < 7.75)).toBe(true);
    expect(Math.max(...tapped.map(({ rotation }) => rotation))).toBeGreaterThan(8.1);
    expect(tapped.at(-1)!.rotation).toBeCloseTo(8, 1);
    if (choice) {
      await page.locator("[data-permanent-card='1150']").click();
      await expect.poll(() => actions.map(({ action }) => action)).toContainEqual({
        type: "ChooseTarget", data: { target: { Object: 1150 } },
      });
    }
  });
}

// Layout geometry ignores Motion's transforms. The cards' centers coincide
// within rounding error when they share an items-center flex line.
const supportCards = `${support} [data-battlefield-row='support'] > [data-permanent-card]`;
const middleYield = `${rows}[data-rail-padded="dock"]:has([data-debug-label='Middle Row'])`;
const lineCount = (cards: Locator) => cards.evaluateAll((faces) => {
  const centers: number[] = [];
  for (const face of faces) {
    const card = face as HTMLElement;
    const center = card.offsetTop + card.offsetHeight / 2;
    if (!centers.some((y) => Math.abs(y - center) <= 1)) centers.push(center);
  }
  return centers.length;
});

async function justBelowOneLine(page: Page, cards: Locator) {
  // Calibrate the settled *after* snapshot, then replay the transition. This
  // keeps each case on the actual boundary even when the choice changes the
  // rail's width or the card-size tokens change.
  await page.evaluate(async () => { await document.fonts.ready; });
  const height = 900;
  const linesAt = async (width: number) => {
    await page.setViewportSize({ width, height });
    // Let resize, layout and dock-reserve callbacks observe the new viewport.
    await page.evaluate(() => {
      const { promise, resolve } = Promise.withResolvers<void>();
      let remaining = 3;
      const next = () => { if (--remaining > 0) requestAnimationFrame(next); else resolve(); };
      requestAnimationFrame(next);
      return promise;
    });
    return lineCount(cards);
  };
  let wrapped = 1024;
  let single = 1920;
  expect(await linesAt(wrapped)).toBeGreaterThan(1);
  expect(await linesAt(single)).toBe(1);
  while (single - wrapped > 1) {
    const width = Math.floor((single + wrapped) / 2);
    if (await linesAt(width) === 1) single = width;
    else wrapped = width;
  }
  expect(await linesAt(wrapped - 4)).toBe(2);
}

for (const choosing of [false, true]) {
  for (const operation of ["arrival", "classic tap"] as const) {
    test(`a support ${operation} wraps on its first frame ${choosing ? "with" : "without"} a choice open`, async ({ page }) => {
      await page.emulateMedia({ reducedMotion: "no-preference" });
      let before = addSupport(crowdedBoard(8, 2, 7, 0), 15);
      if (choosing) before = withSupportTargetChoice(before);
      const id = operation === "arrival" ? before.next_object_id : before.next_object_id - 1;
      const after = operation === "arrival" ? addSupport(before, 1) : tapRailCard(before, id);
      // No lands: support owns all available room other than the dock and
      // still stays at the right edge. The last card alone tips the balance.
      const { deliver } = await openRailBoard(page, after, {
        collapseSupport: "off", battlefieldCardDisplay: "full_card", tapRotation: "classic",
        dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
      });
      const prompt = page.locator("[data-targeting-prompt]");
      if (choosing) await expect(prompt).toBeVisible();
      else await expect(prompt).toHaveCount(0);
      const cards = page.locator(supportCards);
      await expect(cards).toHaveCount(operation === "arrival" ? 23 : 22);
      const middle = page.locator(middleYield);
      await expect(middle).toBeVisible();
      await justBelowOneLine(page, cards);

      deliver({ ...before }, []);
      await expect(cards).toHaveCount(22);
      await expect.poll(() => lineCount(cards)).toBe(1);
      const paddingRight = await middle.evaluate((row) => (row as HTMLElement).style.paddingRight);
      expect(parseFloat(paddingRight)).toBeGreaterThan(0);
      const ids = await cards.evaluateAll((faces) => faces.map((face) => face.getAttribute("data-permanent-card")!));
      const card = `${supportCards}[data-permanent-card='${id}']`;
      const existingCards = ids.map((existing) => `${supportCards}[data-permanent-card='${existing}']`);
      const signal = operation === "arrival" ? card : `${card}[data-tap-angle="90"]`;
      await expect(page.locator(signal)).toHaveCount(0);

      await sampleClearRail(page, { arrival: { card, signal, existingCards } });
      deliver({ ...after }, operation === "arrival" ? [] : [{ type: "PermanentTapped", data: { object_id: id } }]);
      const frames = await page.evaluate(() => (window as unknown as RailSampleWindow).__supportSample);
      expect(frames.length).toBeGreaterThan(1);
      expect(frames[0].lines).toHaveLength(2);
      expect(frames.flatMap(({ covered, missing }, frame) => [
        ...covered.map((overlap) => ({ frame, ...overlap })), ...missing.map((clipped) => ({ frame, clipped })),
      ])).toEqual([]);
      expect(frames.findIndex((frame) =>
        !frame.arrivalVisible || frame.choosing !== choosing || frame.paddingRight !== paddingRight)).toBe(-1);
      if (operation === "classic tap") {
        expect(frames.some(({ tapFlash, rotation }) => tapFlash && rotation > 1 && rotation < 89)).toBe(true);
        expect(frames.at(-1)!.rotation).toBeCloseTo(90, 1);
      }
    });
  }
}

test("docked lands and support each keep one line when both fit", async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 768 });
  await openRailBoard(page, showLandCounters(crowdedBoard(12)), { collapseLands: "off", collapseSupport: "off" });
  await expect(page.locator(middleYield)).toBeVisible();
  const landCards = page.locator(`${lands} [data-battlefield-row='lands'] > :is([data-permanent-card], [data-group-shell])`);
  const supportFaces = page.locator(supportCards);
  await expect(landCards).toHaveCount(7);
  await expect(supportFaces).toHaveCount(7);
  await expect.poll(() => lineCount(landCards)).toBe(1);
  await expect.poll(() => lineCount(supportFaces)).toBe(1);
  const middle = await page.locator(`${middleYield} [data-debug-label='Middle Row']`).boundingBox();
  const firstLand = await landCards.first().boundingBox();
  const lastSupport = await supportFaces.last().boundingBox();
  expect(firstLand!.x - middle!.x).toBeLessThan(32);
  expect(middle!.x + middle!.width - lastSupport!.x - lastSupport!.width).toBeLessThan(32);
  await expectClearRail(page);
});

for (const { name, row, hostId, label } of [
  { name: "creature", row: creatureRow, hostId: 1050, label: "Grizzly Bears" },
  { name: "support", row: support, hostId: 1080, label: "Sol Ring" },
]) {
  test(`a ${name} with 32 linked exiles is readable and clickable at rest`, async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 768 });
    const state = crowdedBoard(16);
    const { deliver } = await openRailBoard(page, withManyLinkedExiles(state, hostId, 1), {
      collapseSupport: "off", dismissedFlowHelpNudge: true,
    });
    const host = page.locator(`${row} [data-permanent-card='${hostId}']`);
    const docked = page.locator(`${rows}[data-rail-padded="dock"]`).filter({ has: host });
    await expect(docked).toBeVisible();
    const oneLinkPadding = await docked.evaluate((lane) => parseFloat(getComputedStyle(lane).paddingRight));

    deliver({ ...withManyLinkedExiles(state, hostId, 32) }, []);
    const count = host.getByLabel("+31 more exiled");
    const ghosts = host.locator(":scope > [data-exile-ghost]");
    const nameBar = host.locator(":scope > :not([data-exile-ghost]) [data-card-label='name']").filter({ hasText: label });
    await expect(count).toBeInViewport();
    await expect(ghosts).toHaveCount(1);
    const manyLinksPadding = await docked.evaluate((lane) => parseFloat(getComputedStyle(lane).paddingRight));
    expect(manyLinksPadding - oneLinkPadding).toBeLessThan(64);
    await expect(nameBar).toBeInViewport({ ratio: 1 });
    await expect.poll(() => host.evaluate((face) => face.getBoundingClientRect().height)).toBeGreaterThanOrEqual(44);
    await expectClearRail(page);
    // Test a real pointer target without hovering: hover itself unfolds all
    // 32 ghosts, which is no longer the resting layout under test.
    await host.click({ trial: true });
  });
}

test("the dock leaves a lands-only middle row at full width", async ({ page }) => {
  await openRailBoard(page, crowdedBoard(20, 2, 0));
  const middle = page.locator(rows).filter({ has: page.locator("[data-debug-label='Middle Row']") });
  await expect(middle).toHaveCSS("padding-right", "0px");
});