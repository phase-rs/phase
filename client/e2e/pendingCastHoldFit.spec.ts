/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

// A viewer-cast Lightning Bolt waiting for its target choice, exported by the
// real engine: player 0's Bolt is on the stack and in their hand, with
// WaitingFor TargetSelection and pending_cast. Loaded through the shipped
// Load Game State UI and real WASM adapter (real printed card name only).
interface SavedObject { name: string; mana_cost: unknown; card_types: unknown }
interface TargetSave {
  state: {
    objects: Record<string, SavedObject>;
    waiting_for: { type: string; data: { player: number; pending_cast: { object_id: number } } };
  };
}
const save = JSON.parse(readFileSync(new URL("./fixtures/gameChromeTargetSave.json", import.meta.url), "utf8")) as TargetSave;
const objects = Object.values(save.state.objects);
const database = Object.fromEntries(objects.map((card) => [card.name.toLowerCase(), {
  name: card.name, mana_cost: card.mana_cost, card_type: card.card_types,
  power: null, toughness: null, loyalty: null, defense: null, oracle_text: null,
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
}]));

const HOLD = '[data-pending-cast-hold="1"]';
const HOLD_MODE = "[data-pending-cast-hold-mode]";
const STACK_ENTRY = '[data-stack-entry="1"]';
const STACK_TAB = '[data-testid="stack-collapsed-tab"]';
const STACK_PANEL = '[data-testid="stack-panel"]';
const PILE_SCROLLER = "[data-stack-pile-scroller]";
const LOG_PANEL = "[data-game-log-panel]";
const BOLT_HAND_CARD = '[data-hand-card][data-object-id="1"]';

async function loadPendingCast(
  page: Page,
  viewport: { width: number; height: number },
  boardLayout: "split" | "focused",
  logOpen: boolean,
  collapsed: boolean,
): Promise<void> {
  await page.setViewportSize(viewport);
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript((layout) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 1,
        boardBackground: "none", logPanelLastChoice: "closed",
        multiplayerBoardLayout: layout, multiplayerSplitLayoutNudgeDismissed: true,
        priorityPassingMode: "FullControl",
      },
    }));
  }, boardLayout);
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(save));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  // Once the held copy is drawn in-slot the flight veil hides the real entry,
  // so wait for it to exist; mode-specific visibility is checked later.
  await expect(page.locator(STACK_ENTRY)).toBeAttached({ timeout: 30_000 });
  if (logOpen) {
    await page.getByRole("button", { name: "Game menu", exact: true }).click();
    await page.getByRole("button", { name: "Open Game Log", exact: true }).click();
    await expect(page.locator(LOG_PANEL)).toBeVisible();
  } else {
    await expect(page.locator(LOG_PANEL)).toHaveCount(0);
  }
  if (collapsed) {
    await page.getByRole("button", { name: "Collapse stack panel", exact: true }).click();
    await expect(page.locator(STACK_TAB)).toBeVisible({ timeout: 10_000 });
  }
  await expect(page.locator(HOLD_MODE)).toHaveCount(1, { timeout: 10_000 });
}

interface Box { left: number; top: number; right: number; bottom: number; width: number; height: number }
interface Placement {
  mode: string | null;
  holdCount: number;
  hold: Box | null;
  holdVisible: boolean;
  holdOutline: string;
  badge: Box | null;
  badgeText: string | null;
  badgeClass: string | null;
  badgeInsidePanel: boolean;
  holdCaster: Box | null;
  holdCasterText: string | null;
  holdCasterVisible: boolean;
  holdCasterInsidePanel: boolean;
  entryPill: Box | null;
  entryPillText: string | null;
  entryPillVisible: boolean;
  panel: Box | null;
  inside: boolean;
  fullyOnScreen: boolean;
  handOverlaps: Box[];
  zoneFanOverlaps: Box[];
  logOverlaps: Box[];
  battlefieldOverlaps: Box[];
  entryVisible: boolean;
  tabVisible: boolean;
  boltHandCardVisible: boolean;
  panelVisibleBox: Box | null;
  entryRect: Box | null;
  tabRect: Box | null;
  viewport: { width: number; height: number };
}

/** The panel's painted box (panel, clipping shell and pile scroller,
 *  intersected with every clipping ancestor and the viewport), the held
 *  copy's box and its "Casting…" tag judged against it, and what they
 *  overlap. */
const placement = (page: Page) => page.evaluate((selectors): Placement | null => {
  const holdEl = document.querySelector<HTMLElement>(selectors.hold);
  const modeEl = document.querySelector<HTMLElement>(selectors.mode);
  const panelEl = document.querySelector<HTMLElement>(selectors.panel);
  const scrollerEl = document.querySelector<HTMLElement>(selectors.scroller);
  const clips = (value: string) => value === "auto" || value === "clip" || value === "hidden" || value === "scroll";
  const scrollport = (el: HTMLElement): DOMRect => {
    const frame = el.getBoundingClientRect();
    if (!el.offsetWidth || !el.offsetHeight) return frame;
    const sx = frame.width / el.offsetWidth;
    const sy = frame.height / el.offsetHeight;
    return new DOMRect(
      frame.left + el.clientLeft * sx, frame.top + el.clientTop * sy,
      el.clientWidth * sx, el.clientHeight * sy,
    );
  };
  const band = (el: Element, start: Box): Box => {
    let left = Math.max(start.left, 0);
    let top = Math.max(start.top, 0);
    let right = Math.min(start.right, window.innerWidth);
    let bottom = Math.min(start.bottom, window.innerHeight);
    for (let node = el.parentElement; node && node !== document.body; node = node.parentElement) {
      const style = getComputedStyle(node);
      const clipsX = clips(style.overflowX);
      const clipsY = clips(style.overflowY);
      if (!clipsX && !clipsY) continue;
      const port = scrollport(node as HTMLElement);
      if (clipsX) { left = Math.max(left, port.left); right = Math.min(right, port.right); }
      if (clipsY) { top = Math.max(top, port.top); bottom = Math.min(bottom, port.bottom); }
    }
    return right > left && bottom > top
      ? { left, top, right, bottom, width: right - left, height: bottom - top }
      : { left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0 };
  };
  const intersect = (a: Box, b: Box): Box => {
    const left = Math.max(a.left, b.left);
    const top = Math.max(a.top, b.top);
    const right = Math.min(a.right, b.right);
    const bottom = Math.min(a.bottom, b.bottom);
    return right > left && bottom > top
      ? { left, top, right, bottom, width: right - left, height: bottom - top }
      : { left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0 };
  };
  const toBox = (rect: DOMRect): Box => ({
    left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom, width: rect.width, height: rect.height,
  });
  let panel: Box | null = null;
  if (panelEl) {
    panel = band(panelEl, toBox(panelEl.getBoundingClientRect()));
    if (scrollerEl) panel = intersect(panel, band(scrollerEl, toBox(scrollport(scrollerEl))));
    if (!(panel.width > 0 && panel.height > 0)) panel = null;
  }
  const rectOf = (selector: string): Box | null => {
    const el = document.querySelector<HTMLElement>(selector);
    return el ? toBox(el.getBoundingClientRect()) : null;
  };
  const hold = holdEl ? toBox(holdEl.getBoundingClientRect()) : null;
  const drawn = hold !== null && hold.width > 0 && hold.height > 0;
  const holdVisible = holdEl !== null && drawn
    && getComputedStyle(holdEl).visibility !== "hidden"
    && Number(getComputedStyle(holdEl).opacity) > 0;
  const holdOutline = holdEl ? getComputedStyle(holdEl).outlineStyle : "";
  const badgeEl = holdEl?.querySelector<HTMLElement>("span.bg-cyan-500") ?? null;
  const badgeRect = badgeEl ? toBox(badgeEl.getBoundingClientRect()) : null;
  const badge = badgeRect !== null && badgeEl !== null
    && badgeRect.width > 0 && badgeRect.height > 0
    && getComputedStyle(badgeEl).visibility !== "hidden"
    && Number(getComputedStyle(badgeEl).opacity) > 0
    ? badgeRect : null;
  const within = (box: Box, area: Box) =>
    box.left >= area.left - 1 && box.top >= area.top - 1
    && box.right <= area.right + 1 && box.bottom <= area.bottom + 1;
  const badgeInsidePanel = badge !== null && panel !== null && within(badge, panel);
  const inside = hold !== null && panel !== null && within(hold, panel) && badgeInsidePanel;
  const casterEl = holdEl?.querySelector<HTMLElement>('[data-testid="pending-cast-hold-caster"]') ?? null;
  const casterPillEl = casterEl?.querySelector<HTMLElement>('[data-testid="stack-controller-name-pill"]') ?? null;
  const casterRect = casterEl ? toBox(casterEl.getBoundingClientRect()) : null;
  const holdCaster = casterRect !== null && casterRect.width > 0 && casterRect.height > 0 ? casterRect : null;
  const holdCasterVisible = holdCaster !== null && holdVisible && casterEl !== null
    && getComputedStyle(casterEl).visibility !== "hidden"
    && Number(getComputedStyle(casterEl).opacity) > 0;
  const holdCasterText = casterPillEl?.textContent?.trim() ?? null;
  const holdCasterInsidePanel = holdCaster !== null && panel !== null && within(holdCaster, panel);
  const entryPillEl = document.querySelector<HTMLElement>(
    `${selectors.entry} [data-testid="stack-controller-name-pill"]`,
  );
  const entryPillRect = entryPillEl ? toBox(entryPillEl.getBoundingClientRect()) : null;
  const entryPill = entryPillRect !== null && entryPillRect.width > 0 && entryPillRect.height > 0 ? entryPillRect : null;
  const entryPillVisible = entryPill !== null && entryPillEl !== null
    && getComputedStyle(entryPillEl).visibility !== "hidden"
    && Number(getComputedStyle(entryPillEl).opacity) > 0;
  const entryPillText = entryPillEl?.textContent?.trim() ?? null;
  const fullyOnScreen = hold !== null
    && hold.left >= -0.5 && hold.top >= -0.5
    && hold.right <= window.innerWidth + 0.5 && hold.bottom <= window.innerHeight + 0.5
    && (badge === null || (badge.left >= -0.5 && badge.top >= -0.5
      && badge.right <= window.innerWidth + 0.5 && badge.bottom <= window.innerHeight + 0.5));
  const overlaps = (a: Box, b: Box) =>
    a.left < b.right - 0.5 && a.right > b.left + 0.5 && a.top < b.bottom - 0.5 && a.bottom > b.top + 0.5;
  const boxes = (selector: string) => Array.from(document.querySelectorAll<HTMLElement>(selector), (node) => toBox(node.getBoundingClientRect()))
    .filter((box) => box.width > 0 && box.height > 0);
  const drawnBoxes = [hold, badge].filter((box): box is Box => box !== null && box.width > 0 && box.height > 0);
  // A veiled card (the Bolt's own hand copy while it is cast) paints nothing, so it cannot overlap the hold;
  // boltHandCardVisible asserts separately that it stays unpainted.
  const paintedBoxes = (selector: string) => Array.from(document.querySelectorAll<HTMLElement>(selector))
    .filter((node) => {
      const style = getComputedStyle(node);
      return style.visibility !== "hidden" && Number(style.opacity) > 0;
    })
    .map((node) => toBox(node.getBoundingClientRect()))
    .filter((box) => box.width > 0 && box.height > 0);
  const holdOverlaps = (selector: string, painted = false): Box[] => {
    if (drawnBoxes.length === 0) return [];
    return (painted ? paintedBoxes(selector) : boxes(selector)).filter((box) => drawnBoxes.some((drawnBox) => overlaps(drawnBox, box)));
  };
  const battlefieldOverlaps: Box[] = [];
  for (const drawnBox of drawnBoxes) {
    for (const box of boxes(selectors.battlefield)) {
      if (!overlaps(drawnBox, box)) continue;
      const left = Math.max(drawnBox.left, box.left);
      const top = Math.max(drawnBox.top, box.top);
      const right = Math.min(drawnBox.right, box.right);
      const bottom = Math.min(drawnBox.bottom, box.bottom);
      if (!(right > left && bottom > top)) continue;
      const insidePanel = panel !== null
        && left >= panel.left - 1 && right <= panel.right + 1
        && top >= panel.top - 1 && bottom <= panel.bottom + 1;
      if (!insidePanel) battlefieldOverlaps.push({ left, top, right, bottom, width: right - left, height: bottom - top });
    }
  }
  const boundedVisible = (selector: string): boolean => {
    const el = document.querySelector<HTMLElement>(selector);
    if (!el) return false;
    const style = getComputedStyle(el);
    const rect = el.getBoundingClientRect();
    return style.visibility !== "hidden" && Number(style.opacity) > 0 && rect.width > 0 && rect.height > 0;
  };
  const boltHandCardVisible = Array.from(document.querySelectorAll<HTMLElement>(selectors.boltHand)).some((el) => {
    const style = getComputedStyle(el);
    const rect = el.getBoundingClientRect();
    return style.visibility !== "hidden" && Number(style.opacity) > 0 && rect.width > 0 && rect.height > 0;
  });
  return {
    mode: modeEl?.getAttribute("data-pending-cast-hold-mode") ?? null,
    holdCount: document.querySelectorAll(selectors.hold).length,
    hold,
    holdVisible,
    holdOutline,
    badge,
    badgeText: badgeEl?.textContent?.trim() ?? null,
    badgeClass: badgeEl?.className ?? null,
    badgeInsidePanel,
    holdCaster,
    holdCasterText,
    holdCasterVisible,
    holdCasterInsidePanel,
    entryPill,
    entryPillText,
    entryPillVisible,
    panel,
    inside,
    fullyOnScreen,
    handOverlaps: holdOverlaps(selectors.hand, true),
    zoneFanOverlaps: holdOverlaps(selectors.zoneFan),
    logOverlaps: holdOverlaps(selectors.log),
    battlefieldOverlaps,
    entryVisible: boundedVisible(selectors.entry),
    tabVisible: boundedVisible(selectors.tab),
    boltHandCardVisible,
    panelVisibleBox: panel,
    entryRect: rectOf(selectors.entry),
    tabRect: rectOf(selectors.tab),
    viewport: { width: window.innerWidth, height: window.innerHeight },
  };
}, {
  hold: HOLD, mode: HOLD_MODE, panel: STACK_PANEL, scroller: PILE_SCROLLER, log: LOG_PANEL,
  hand: "[data-hand-card]", zoneFan: "[data-zone-fan-card]", battlefield: "[data-play-surface]",
  entry: STACK_ENTRY, tab: STACK_TAB, boltHand: BOLT_HAND_CARD,
});

type ExpectedMode = "in-slot" | "none" | "fallback";
const CASES: Array<{
  width: number; height: number; boardLayout: "split" | "focused"; logOpen: boolean;
  stack: "expanded" | "collapsed"; mode: ExpectedMode;
}> = [
  // Re-measured 2026-12-19 on 5ac953d7f5 (the older 44-49px band no
  // longer holds): the split layouts have room for a >=40px-wide scaled copy under
  // its Casting tag, so they draw it in-slot (390x844 log open: visible box
  // 198x209; 568x320 log closed/open: visible box 198x92). The focused
  // 568x320 layouts still draw none and leave the real entry visible.
  { width: 390, height: 844, boardLayout: "split", logOpen: false, stack: "expanded", mode: "in-slot" },
  { width: 390, height: 844, boardLayout: "split", logOpen: true, stack: "expanded", mode: "in-slot" },
  { width: 568, height: 320, boardLayout: "split", logOpen: false, stack: "expanded", mode: "in-slot" },
  { width: 568, height: 320, boardLayout: "split", logOpen: true, stack: "expanded", mode: "in-slot" },
  { width: 568, height: 320, boardLayout: "focused", logOpen: false, stack: "expanded", mode: "none" },
  { width: 568, height: 320, boardLayout: "focused", logOpen: true, stack: "expanded", mode: "none" },
  // Desktop: the 44px collapsed tab cannot hold a >=40px copy (its inner box
  // is 34px), so collapsed draws none and leaves the tab visible; expanded
  // fits the card in the roomy panel.
  { width: 1920, height: 1080, boardLayout: "focused", logOpen: false, stack: "collapsed", mode: "none" },
  { width: 1366, height: 1024, boardLayout: "focused", logOpen: false, stack: "collapsed", mode: "none" },
  { width: 1920, height: 1080, boardLayout: "focused", logOpen: false, stack: "expanded", mode: "in-slot" },
  { width: 1366, height: 1024, boardLayout: "focused", logOpen: false, stack: "expanded", mode: "in-slot" },
];

function holdDiagnostics(result: Placement | null): Record<string, unknown> {
  if (!result) return { placement: null };
  return {
    mode: result.mode,
    holdCount: result.holdCount,
    holdVisible: result.holdVisible,
    viewport: result.viewport,
    panelVisibleBox: result.panelVisibleBox,
    entryRect: result.entryRect,
    tabRect: result.tabRect,
    hold: result.hold,
    badge: result.badge,
    holdCaster: result.holdCaster,
    holdCasterText: result.holdCasterText,
    holdCasterVisible: result.holdCasterVisible,
    holdCasterInsidePanel: result.holdCasterInsidePanel,
    entryPill: result.entryPill,
    entryPillText: result.entryPillText,
    entryPillVisible: result.entryPillVisible,
    entryVisible: result.entryVisible,
    tabVisible: result.tabVisible,
  };
}

for (const { width, height, boardLayout, logOpen, stack, mode } of CASES) {
  const collapsed = stack === "collapsed";
  test(`${width}x${height} ${boardLayout} layout, game log ${logOpen ? "open" : "closed"}, stack ${stack}: hold mode ${mode}`, async ({ page }, testInfo) => {
    await loadPendingCast(page, { width, height }, boardLayout, logOpen, collapsed);
    let measured: Placement | null = null;
    try {
      await expect.poll(async () => {
        measured = await placement(page);
        if (!measured) return null;
        return {
          mode: measured.mode,
          holds: measured.holdCount,
          drawn: measured.holdVisible,
        };
      }, { timeout: 10_000 }).toEqual({
        mode,
        holds: mode === "none" ? 0 : 1,
        drawn: mode !== "none",
      });
    } catch (error) {
      const last = measured ?? await placement(page);
      const payload = holdDiagnostics(last);
      await testInfo.attach("hold-placement-diagnostic", {
        body: JSON.stringify(payload, null, 2),
        contentType: "application/json",
      });
      throw new Error(`${error instanceof Error ? error.message : String(error)}\nmeasured: ${JSON.stringify(payload)}`);
    }

    const result = await placement(page);
    expect(result).not.toBeNull();
    const placed = result!;
    // The Bolt is still being cast: its hand copy must never paint, in any mode.
    expect(placed.boltHandCardVisible).toBe(false);
    await testInfo.attach("hold-placement", {
      body: JSON.stringify(holdDiagnostics(placed), null, 2),
      contentType: "application/json",
    });
    if (mode === "none") {
      expect(collapsed ? placed.tabVisible : placed.entryVisible).toBe(true);
      expect(placed.badge).toBeNull();
      expect(placed.badgeText).toBeNull();
      expect(placed.holdOutline).toBe("");
      expect(placed.holdCasterVisible).toBe(false);
      if (collapsed) {
        // Main's collapsed tab carries no controller name.
        expect(placed.tabVisible).toBe(true);
        expect(placed.entryPillVisible).toBe(false);
      } else {
        // With the copy not drawn, the real stack entry stays as main draws it,
        // including its controller pill. The fixture's Bolt is seat 0's cast by
        // the viewer (seat 0), so the pill reads "You".
        expect(placed.entryVisible).toBe(true);
        expect(placed.entryPillVisible).toBe(true);
        expect(placed.entryPillText).toBe("You");
      }
    } else {
      expect(placed.fullyOnScreen).toBe(true);
      expect(placed.handOverlaps).toEqual([]);
      expect(placed.zoneFanOverlaps).toEqual([]);
      expect(placed.logOverlaps).toEqual([]);
      expect(placed.battlefieldOverlaps).toEqual([]);
      expect(placed.holdOutline).not.toBe("dashed");
      if (mode === "in-slot") {
        expect(placed.inside).toBe(true);
        expect(placed.badgeInsidePanel).toBe(true);
        expect(placed.badge).not.toBeNull();
        expect(placed.badgeText ?? "").toMatch(/Casting/);
        expect(placed.badgeClass ?? "").toContain("bg-cyan-500");
        expect(placed.badgeClass ?? "").toContain("animate-pulse");
        expect(placed.holdCaster).not.toBeNull();
        expect(placed.holdCasterVisible).toBe(true);
        expect(placed.holdCasterInsidePanel).toBe(true);
        expect(placed.holdCasterText).toBe("You");
      } else {
        expect(placed.badge).toBeNull();
        expect(placed.badgeText).toBeNull();
      }
    }
  });
}
