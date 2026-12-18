/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { expect, test, type Page, type Locator } from "@playwright/test";
import { expectReach44 } from "./hitTargetReach";

interface SavedCard {
  id: number;
  name: string;
  zone: string;
  mana_cost: unknown;
  card_types: unknown;
  power: number | null;
  toughness: number | null;
  loyalty: number | null;
}

// Reuse printed permanents from a committed WASM save, but restore a neutral
// priority window: no stack, animations or first-run hints in the action rail.
const { state: saved } = JSON.parse(readFileSync(new URL("./fixtures/gameChromeDockSave.json", import.meta.url), "utf8")) as {
  state: { objects: Record<string, SavedCard>; format_config: object };
};
const { data: { state: defaults } } = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8")) as {
  data: { state: { players: object[] } };
};
const cards = [saved.objects[1], saved.objects[102], saved.objects[121], saved.objects[195], saved.objects[197]];
const database = Object.fromEntries(cards.map((card) => [card.name.toLowerCase(), {
  name: card.name, mana_cost: card.mana_cost, card_type: card.card_types,
  power: card.power === null ? null : String(card.power),
  toughness: card.toughness === null ? null : String(card.toughness),
  loyalty: card.loyalty === null ? null : String(card.loyalty), defense: null, oracle_text: null,
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
}]));

const CREATURE_NAMES = ["Serra Angel", "Llanowar Elves", "Savannah Lions", "Mother of Runes", "Birds of Paradise"];
for (const name of CREATURE_NAMES) database[name.toLowerCase()] = { ...database["grizzly bears"], name };

function boardState(seats: number, oneRow = false, crowded = 0, creatures = 1, piles = false, bearPile = false, melded = false, handSize = 6) {
  let id = 1;
  const objects: SavedCard[] = [];
  const add = (card: SavedCard, owner: number, zone: string) => {
    const object = { ...card, id: id++, owner, controller: owner, zone };
    objects.push(object);
    return object.id;
  };
  const [forest, bears, needle, sorin, commander] = cards;
  const seatOrder = Array.from({ length: seats }, (_, seat) => seat);
  const players = seatOrder.map((seat) => {
    add(bears, seat, "Battlefield");
    for (const name of CREATURE_NAMES.slice(0, creatures - 1)) add({ ...bears, name, base_name: name } as SavedCard, seat, "Battlefield");
    // Two more Grizzly Bears, so the first creature is a pile of three.
    if (bearPile) { add(bears, seat, "Battlefield"); add(bears, seat, "Battlefield"); }
    // One oversized face in the row: a melded creature is drawn 1.4 times a card's size.
    if (melded) add({ ...bears, name: "Brisela, Voice of Nightmares", base_name: "Brisela, Voice of Nightmares", merge_kind: "Meld", merged_components: [] } as SavedCard, seat, "Battlefield");
    add(forest, seat, "Battlefield");
    add(needle, seat, "Battlefield");
    // Piles like a mid-game board: eight lands and four copies of the artifact.
    if (piles) {
      for (let i = 0; i < 7; i++) add(forest, seat, "Battlefield");
      for (let i = 0; i < 3; i++) add(needle, seat, "Battlefield");
    }
    // Distinct names, so they stay separate cards instead of one group.
    for (let extra = 0; extra < crowded; extra++) add({ ...needle, name: `${needle.name} ${extra}`, base_name: `${needle.name} ${extra}` } as SavedCard, seat, "Battlefield");
    if (!oneRow) {
      if (seat === 0) add(sorin, seat, "Battlefield");
      add(commander, seat, "Command");
    }
    return {
      ...defaults.players[0], id: seat, life: 40,
      library: Array.from({ length: 10 }, () => add(forest, seat, "Library")),
      hand: Array.from({ length: handSize }, () => add(forest, seat, "Hand")),
    };
  });
  return {
    ...defaults,
    format_config: { ...saved.format_config, max_players: seats },
    players, seat_order: seatOrder, next_object_id: id, turn_number: 2,
    priority_passing_modes: { 0: "FullControl" },
    objects: Object.fromEntries(objects.map((object) => [object.id, object])),
    battlefield: objects.filter((object) => object.zone === "Battlefield").map((object) => object.id),
    command_zone: objects.filter((object) => object.zone === "Command").map((object) => object.id),
  };
}

async function loadBoard(page: Page, seats: number, display: "full_card" | "art_crop",
  { oneRow = false, railScale = 1, crowded = 0, creatures = 1, collapseSupport = "auto", supportLeft = false, piles = false, bearPile = false, melded = false, handSize = 6, logOpen = false } = {}) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ layout, display, railScale, collapseSupport, supportLeft, logOpen }) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0,
        boardBackground: "none", battlefieldCardDisplay: display, cardSize: "medium",
        commandZoneDisplay: "inline", collapseSupport, multiplayerBoardLayout: layout,
        multiplayerSplitLayoutNudgeDismissed: true, priorityPassingMode: "FullControl",
        logPanelLastChoice: logOpen ? "open" : "closed", dismissedFlowHelpNudge: true,
        dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
        ...(railScale === 1 && !supportLeft ? {} : { flexLayout: {
          activePreset: "custom", widgets: {}, opponentHudByTableSize: {}, scales: { actionRail: railScale }, cellAlign: supportLeft ? { support: "start" } : {},
        } }),
      },
    }));
  }, { layout: seats === 2 ? "focused" : "split", display, railScale, collapseSupport, supportLeft, logOpen });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(boardState(seats, oneRow, crowded, creatures, piles, bearPile, melded, handSize)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
}

const traySelector = "[data-combat-phase-indicator]";
// The two actions are picked by accessible name: the primary's text also carries its aria-hidden hint.
async function markPrimaryActions(page: Page) {
  for (const name of ["Begin Combat", "Pass turn"]) {
    await page.locator("[data-mobile-action-right]").getByRole("button", { name, exact: true })
      .evaluateAll((buttons, action) => buttons.forEach((button) => button.setAttribute("data-probe-action", action)), name);
  }
}

const geometry = async (page: Page) => (await markPrimaryActions(page), page.evaluate((tray) => {
  const board = document.querySelector("[data-game-board-column]")!.getBoundingClientRect();
  // Two cards sharing the same pile/attachment surface (GroupedPermanent's
  // staggered render - each member its own [data-permanent-card] with no
  // coveredIds, so data-grouped-ids alone misses them) are intentionally
  // overlapping, not a collision (Astra R3-F3, 2026-12-14). Identity, not
  // geometry: this is the only exemption - containment is never exempted on
  // its own, since a summary fully covering an unrelated card is exactly the
  // regression cardOverlaps exists to catch.
  const surfaces = new Map<Element, number>();
  const surfaceOf = (element: Element) => {
    const surface = element.closest("[data-board-surface]");
    if (!surface) return null;
    if (!surfaces.has(surface)) surfaces.set(surface, surfaces.size);
    return surfaces.get(surface)!;
  };
  // Which collapsed creature row a card or its launcher belongs to, so the
  // launcher exemption below can be scoped to the one card it actually
  // overlays, not every other card in the same seat (Astra round 5 R5-F6,
  // 2026-12-14).
  const overviews = new Map<Element, number>();
  const overviewOf = (element: Element) => {
    const overview = element.closest("[data-creature-overview]");
    // Only the one-face layout has a launcher badge. Count mounted
    // faces, including any currently outside the scrollport.
    if (!overview || overview.querySelectorAll("[data-permanent-card]").length !== 1) return null;
    if (!overviews.has(overview)) overviews.set(overview, overviews.size);
    return overviews.get(overview)!;
  };
  // A seat-fitter trial clones the seat behind a still copy (useFitSeatZoom's
  // `hold()`): the clone strips every data- attribute not in its own paint
  // allowlist, so [data-permanent-card] already never matches inside one -
  // this is belt and suspenders for any selector that could. A card's own
  // rect is never clipped to what a scrolling ancestor actually shows,
  // though: two cards in different scrollports (or one scrolled card's
  // overflowing half) can read as colliding when neither is visibly over
  // the other (Astra R4-F1, 2026-12-14; GameBoard.tsx's crowded split grid
  // scrolls, index.css:2031-2037).
  // "scroll"/"auto" aren't the only ways an ancestor cuts off painted
  // geometry without a scrollbar to show for it - overflow-clip and
  // overflow-hidden do too (GameBoard.tsx's battlefield uses overflow-clip,
  // GamePage.tsx's outer column uses overflow-hidden), and the clip box
  // itself must be the CONTENT box (inside the border, via clientLeft/
  // clientTop/clientWidth/clientHeight), not the border box
  // getBoundingClientRect returns on its own - a border or a non-overlay
  // scrollbar is never part of what's actually visible (Astra round 5
  // R5-F3, 2026-12-14).
  const CLIPS = new Set(["auto", "scroll", "hidden", "clip"]);
  const clipToScrollport = (rect: { x: number; y: number; width: number; height: number }, element: Element) => {
    let box = { left: rect.x, top: rect.y, right: rect.x + rect.width, bottom: rect.y + rect.height };
    for (let node = element.parentElement; node; node = node.parentElement) {
      const style = getComputedStyle(node);
      if (!(CLIPS.has(style.overflowY) || CLIPS.has(style.overflowX))) continue;
      if (node.scrollHeight <= node.clientHeight + 1 && node.scrollWidth <= node.clientWidth + 1) continue;
      const frame = node.getBoundingClientRect();
      const sx = node.offsetWidth ? frame.width / node.offsetWidth : 1;
      const sy = node.offsetHeight ? frame.height / node.offsetHeight : 1;
      const left = frame.left + node.clientLeft * sx, top = frame.top + node.clientTop * sy;
      box = {
        left: CLIPS.has(style.overflowX) ? Math.max(box.left, left) : box.left,
        top: CLIPS.has(style.overflowY) ? Math.max(box.top, top) : box.top,
        right: CLIPS.has(style.overflowX) ? Math.min(box.right, left + node.clientWidth * sx) : box.right,
        bottom: CLIPS.has(style.overflowY) ? Math.min(box.bottom, top + node.clientHeight * sy) : box.bottom,
      };
    }
    return { x: box.left, y: box.top, width: Math.max(0, box.right - box.left), height: Math.max(0, box.bottom - box.top) };
  };
  const visible = (selector: string, sample = [0.5]) => Array.from(document.querySelectorAll(selector)).flatMap((element) => {
    // [data-seat-held] is the live content hidden for a trial's duration;
    // [data-seat-hold] is the still-copy cover itself. Both are excluded,
    // not just the former: the clone keeps aria-label (so a launcher
    // selector can still match inside it) even though it strips
    // [data-permanent-card] and other data-* attributes, and a measurement
    // mid-trial should never count as collision-free either way (Astra
    // round 5 R5-F4, 2026-12-14; useFitSeatZoom.ts:240,276).
    if (element.closest("[data-seat-held], [data-seat-hold]")) return [];
    const rect = element.getBoundingClientRect();
    const { x, y, width, height } = clipToScrollport(rect, element);
    const right = x + width, bottom = y + height;
    const style = getComputedStyle(element);
    if (!width || !height || style.visibility === "hidden" || Number(style.opacity) === 0) return [];
    return [{
      name: element.getAttribute("data-object-id") ?? element.getAttribute("data-probe-action") ?? element.getAttribute("aria-label") ?? element.textContent?.trim(),
      group: element.getAttribute("data-grouped-ids"),
      surface: surfaceOf(element),
      // Include the seat and zone so a failure identifies both sides of the collision.
      flexZone: element.closest<HTMLElement>("[data-flex-zone]")?.dataset.flexZone ?? null,
      seat: element.closest("[data-testid^='player-area-']")?.getAttribute("data-testid") ?? null,
      overview: overviewOf(element),
      enabled: !element.matches(":disabled") && !element.closest("[inert]"),
      exposed: width >= rect.width / 2 && height >= rect.height / 2,
      receivesPointer: sample.some((dx) => sample.some((dy) =>
        element.contains(document.elementFromPoint(x + width * dx, y + height * dy)))),
      x, y, width, height,
      inside: x >= board.left - 0.5 && y >= board.top - 0.5 && right <= board.right + 0.5 && bottom <= board.bottom + 0.5,
      // The resting hand row is a transparent strip the slim bar lifts over the
      // lowest battlefield row (its cards take taps, not the strip): reaching
      // the strip is not a corner control or tray taking the card's place.
      hit: element.matches(":disabled") || sample.some((dx) => sample.some((dy) => {
        const top = document.elementFromPoint(x + width * dx, y + height * dy);
        return element.contains(top) || (top?.closest("[data-flex-zone='playerHandRow']") != null && top.closest("[data-hand-card]") == null);
      })),
    }];
  });
  const own = "[data-testid='player-area-0']";
  // A full track exposes a drawer instead of inline cards. Audit the painted
  // launcher for clearance and open it below to verify the cards themselves.
  const creatures = `${own} button[aria-label^='Open creatures drawer']`;
  const cards = visible(`${own} [data-permanent-card], [data-command-dock='player'] [data-object-id], ${own} [data-zone-summary] button[data-grouped-ids], ${creatures}`, [0.2, 0.5, 0.8]);
  const creatureLauncher = cards.find((card) => card.name?.startsWith("Open creatures drawer"));
  const overviewIds = Array.from(document.querySelectorAll(`${own} [data-card-swing-clip] [data-permanent-card]`),
    (card) => card.getAttribute("data-permanent-card"));
  // Every seat, not just the viewer's own area - a battlefield-clearance rule
  // that only checked player-area-0 could never fail on an opponent-only
  // collision (Astra R3-F6, 2026-12-14).
  const allCards = visible("[data-testid^='player-area-'] [data-permanent-card], " +
    "[data-command-dock] [data-object-id], [data-testid^='player-area-'] [data-zone-summary] button[data-grouped-ids], " +
    "[data-testid^='player-area-'] button[aria-label^='Open creatures drawer']", [0.2, 0.5, 0.8]);
  const hand = visible("[data-flex-zone='playerHandRow'] [data-hand-card]");
  const trays = visible(tray);
  const phaseButtons = visible(`${tray} button`);
  const controls = visible("[data-mobile-action-right] button, [data-mobile-action-left] button");
  const overlap = (a: typeof cards[number], b: typeof cards[number]) =>
    Math.max(0, Math.min(a.x + a.width, b.x + b.width) - Math.max(a.x, b.x)) *
    Math.max(0, Math.min(a.y + a.height, b.y + b.height) - Math.max(a.y, b.y));
  const overlaps = (items: typeof controls, cardSurfaces: typeof cards) => items.flatMap((control) => cardSurfaces.flatMap((card) => {
    const area = overlap(control, card);
    return area > 0.5 ? [{ control: control.name, card: card.name, area: +area.toFixed(2) }] : [];
  }));
  // Every battlefield card against every other, every seat: two different
  // cards (or a pile/attachment stack's own members, which intentionally
  // share one surface - see `surfaceOf` above) covering each other is never
  // allowed, docked or detached (railOverlapGuard.spec.ts). Identity-only
  // exemption: containment is never exempted on its own (Astra R3-F3).
  // A drawer button may overlay its own sole face. overviewOf never
  // assigns a shared identity to a row with multiple cards.
  const isLauncher = (card: { name: string | null | undefined }) => card.name?.startsWith("Open creatures drawer");
  const cardOverlaps = allCards.flatMap((a, i) => allCards.slice(i + 1).flatMap((b) => {
    if (a.group && a.group === b.group) return [];
    if (a.surface !== null && a.surface === b.surface) return [];
    if (a.overview !== null && a.overview === b.overview && (isLauncher(a) || isLauncher(b))) return [];
    const area = overlap(a, b);
    return area > 0.5 ? [{
      a: { name: a.name, flexZone: a.flexZone, seat: a.seat },
      b: { name: b.name, flexZone: b.flexZone, seat: b.seat },
      area: +area.toFixed(2),
    }] : [];
  }));
  // One inventory, taken from production's own selector (useRailFootprintReserve.ts's
  // RAIL_PARTS, scoped to the rail), not two hand-written lists that can each
  // miss a piece the other catches (Astra R3-F6/R4, 2026-12-14: the old
  // railOverlapsAll selector omitted [data-mobile-action-left] button, which
  // railHandCoverage's own list did include).
  const RAIL_PARTS = "[data-flex-zone='actionRail'] :is([data-testid='turn-status-line'], " +
    "button:not(.corner-action-offers button), .corner-action-offers, .corner-action-panel, [data-combat-phase-indicator])";
  const railPieces = visible(RAIL_PARTS);
  const railOverlapsAll = overlaps(railPieces, allCards);
  // Exact area of possibly-overlapping rectangles' union (a panel and its own
  // buttons nest; summing their areas would double-count) - the fraction of
  // each hand card's OWN area that any rail piece covers in total, not one
  // control's fraction judged alone (Astra R3-F2, 2026-12-14: two disjoint
  // 15%/20% pieces must fail at 35%, not pass as two separate 15%/20% checks).
  const unionArea = (rects: { x: number; y: number; width: number; height: number }[]) => {
    const xs = Array.from(new Set(rects.flatMap((r) => [r.x, r.x + r.width]))).sort((p, q) => p - q);
    const ys = Array.from(new Set(rects.flatMap((r) => [r.y, r.y + r.height]))).sort((p, q) => p - q);
    let total = 0;
    for (let i = 0; i < xs.length - 1; i++) for (let j = 0; j < ys.length - 1; j++) {
      const cx = (xs[i] + xs[i + 1]) / 2, cy = (ys[j] + ys[j + 1]) / 2;
      if (rects.some((r) => cx >= r.x && cx <= r.x + r.width && cy >= r.y && cy <= r.y + r.height)) {
        total += (xs[i + 1] - xs[i]) * (ys[j + 1] - ys[j]);
      }
    }
    return total;
  };
  const railHandCoverage = hand.flatMap((card) => {
    const clipped = railPieces.flatMap((piece) => {
      const x = Math.max(piece.x, card.x), y = Math.max(piece.y, card.y);
      const right = Math.min(piece.x + piece.width, card.x + card.width), bottom = Math.min(piece.y + piece.height, card.y + card.height);
      return right > x && bottom > y ? [{ x, y, width: right - x, height: bottom - y }] : [];
    });
    if (!clipped.length) return [];
    // Full before rounded: rounding to 3 places before the "fully covers"
    // check turns a true 0.9996 into a flagged 1 (Astra R3-F2, 2026-12-14).
    // `full` is the exact comparison; `fraction` is only for display.
    const raw = unionArea(clipped) / (card.width * card.height);
    return [{ card: card.name, fraction: +raw.toFixed(3), full: raw >= 1 }];
  });
  return {
    boardWidth: board.width,
    boardHeight: board.height,
    fitting: document.querySelector("[data-seat-fit-pending], [data-seat-held], [data-seat-hold]") !== null,
    reachableIds: allCards.filter((card) => card.exposed && card.receivesPointer)
      .flatMap((card) => card.group?.split(" ") ?? [card.name]),
    trays, controls, cards, hand,
    localCards: cards.flatMap((card) => {
      if (creatureLauncher && overviewIds.includes(card.name ?? null)) return [];
      if (!card.inside || !card.hit) return [];
      if (card === creatureLauncher) return overviewIds;
      return card.group?.split(" ") ?? [card.name];
    }).sort(),
    phaseStops: phaseButtons.filter((button) => button.inside && button.hit).length,
    primaryActions: controls.filter((button) => button.name === "Begin Combat" || button.name === "Pass turn")
      .filter((button) => button.inside && button.hit).map((button) => button.name).sort(),
    trayOverlaps: overlaps(trays, cards),
    controlOverlaps: overlaps(controls, cards),
    // Unlike the lower battlefield, the resting hand fan may extend behind
    // the bottom action buttons. The phase tray must clear the hand too.
    trayHandOverlaps: overlaps(trays, hand),
    actionHandOverlaps: overlaps(controls, hand),
    // The viewer's plate and phase chips float over the rows.
    plateOverlaps: overlaps(visible("[data-player-hud-anchor] :is(button, [data-hud-plate])"), cards),
    // Everything the rail draws, not just its buttons: status line, hand badge and panel.
    railOverlaps: overlaps(visible("[data-flex-zone='actionRail'] [data-testid='turn-status-line'], " +
      "[data-mobile-action-right] button, .corner-action-panel, [data-flex-zone='actionRail'] [data-combat-phase-indicator]"), cards),
    cardOverlaps,
    railOverlapsAll,
    railHandCoverage,
  };
}, traySelector));

test("a creature drawer button cannot cover another card in its own overview", async ({ page }) => {
  // Exercise the geometry audit directly. Both faces remain hittable even
  // when the button crosses the second face by five pixels.
  await page.setContent(`
    <div data-game-board-column>
      <div data-testid="player-area-0" data-creature-overview>
        <button aria-label="Open creatures drawer" style="position:absolute;left:90px;top:10px;width:60px;height:24px;z-index:1"></button>
        <div data-permanent-card="1" data-object-id="1" style="position:absolute;left:10px;top:40px;width:60px;height:80px"></div>
        <div data-permanent-card="2" data-object-id="2" style="position:absolute;left:90px;top:40px;width:60px;height:80px"></div>
      </div>
    </div>`);
  expect((await geometry(page)).cardOverlaps).toEqual([]);
  await page.locator("button").evaluate((button) => { button.style.top = "21px"; });
  const layout = await geometry(page);
  expect(layout.reachableIds).toEqual(expect.arrayContaining(["1", "2"]));
  expect(layout.cardOverlaps).toEqual([{
    a: expect.objectContaining({ name: "Open creatures drawer" }),
    b: expect.objectContaining({ name: "2" }),
    area: 300,
  }]);
  // The same intersection is allowed when the row has a single face.
  await page.locator('[data-permanent-card="1"]').evaluate((card) => card.remove());
  expect((await geometry(page)).cardOverlaps).toEqual([]);
});

interface ErrorCaptureWindow extends Window {
  resizeObserverErrors: string[];
}

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => {
    const capture = window as unknown as ErrorCaptureWindow;
    capture.resizeObserverErrors = [];
    window.addEventListener("error", (event) => {
      if (event.message?.includes("ResizeObserver")) capture.resizeObserverErrors.push(event.message);
    });
  });
});

test.afterEach(async ({ page }) => {
  expect(await page.evaluate(() => (window as unknown as ErrorCaptureWindow).resizeObserverErrors ?? [])).toEqual([]);
});

const expectedClearance = {
  localCards: ["1", "2", "3", "4", "5"],
  primaryActions: ["Begin Combat", "Pass turn"],
  trayOverlaps: [],
  controlOverlaps: [],
  trayHandOverlaps: [],
};

async function checkDrawers(page: Page) {
  const area = page.getByTestId("player-area-0");
  for (const [zone, ids] of [["creatures", [1]], ["support", [3, 4]]] as const) {
    const open = area.getByRole("button", { name: new RegExp(`^Open ${zone} drawer`) });
    if (!await open.isVisible()) continue;
    await open.click();
    const drawer = page.getByRole("dialog", { name: new RegExp(`^${zone}`, "i") });
    for (const id of ids) {
      await drawer.locator(`[data-permanent-card="${id}"]`).click({ trial: true });
    }
    await page.keyboard.press("Escape");
    await expect(drawer).toBeHidden();
  }
}

async function openLog(page: Page) {
  await page.getByRole("button", { name: "Game menu", exact: true }).click();
  await page.getByRole("button", { name: "Open Game Log", exact: true }).click();
  await expect(page.getByRole("region", { name: "Game log panel", exact: true })).toBeVisible();
}

for (const [width, height, display = "full_card"] of [
  [1920, 1080], [2560, 1440], [3840, 2160], [1024, 768], [768, 1024], [1366, 1024], [1024, 1366],
  [1024, 768, "art_crop"],
] as const) {
  test.describe(`${width}x${height}${display === "art_crop" ? " art crop" : ""}`, () => {
    test.use({ viewport: { width, height }, hasTouch: width <= 1366 });
    for (const seats of [2, 4]) {
      test(`${seats} seats: corner controls clear battlefield and commander cards`, async ({ page }, testInfo) => {
        await loadBoard(page, seats, display);
        const ownArea = page.getByTestId("player-area-0");
        await expect(ownArea.locator("[data-command-dock='player'] [data-object-id]")).toBeVisible({ timeout: 30_000 });
        const support = ownArea.locator("[data-flex-zone='support-col']");
        // The full-height split has room for both support cards, including at 4K.
        await expect(support.locator("[data-permanent-card]")).toHaveCount(2);
        for (const id of [3, 4]) await expect(support.locator(`[data-permanent-card="${id}"]`)).toBeVisible();
        const tray = page.locator(traySelector);
        const phaseChip = page.getByRole("button", { name: /open phase stop settings/i });
        // The combat steps live on the slim player bar (or the touch sheet below
        // 1024px); the rail no longer carries a copy, so no tray covers anything.
        await expect(tray).toBeHidden();
        if (width < 1024) await expect(phaseChip).toBeVisible();
        const logPanel = page.getByRole("region", { name: "Game log panel", exact: true });
        let closed: Awaited<ReturnType<typeof geometry>> | undefined;
        for (const log of ["closed", "open"] as const) {
          if (log === "open") await openLog(page);
          else await expect(logPanel).toBeHidden();
          await expect.poll(async () => {
            const layout = await geometry(page);
            const boardReduced = !closed || (width < 1024 ? layout.boardHeight < closed.boardHeight : layout.boardWidth < closed.boardWidth);
            const creatureHeight = layout.cards.find((card) => card.name === "1")?.height ?? 0;
            const beforeHeight = closed?.cards.find((card) => card.name === "1")?.height ?? 0;
            return {
              ...layout,
              boardReduced,
              creatureHeightPreserved: display !== "art_crop" || creatureHeight >= beforeHeight - 0.5,
              wideHandClear: width < 1920 || layout.actionHandOverlaps.length === 0,
            };
          }).toMatchObject({
            ...expectedClearance, phaseStops: 0, boardReduced: true,
            creatureHeightPreserved: true, wideHandClear: true,
          });
          // Touch tablets take the phase stops on the slim bar: each live stop (or the button that opens them) takes a finger.
          if (width >= 1024 && width <= 1366) {
            await expectReach44(page.locator("[data-player-bar-layout]").getByRole("button", { name: /^Phase stop:|Open phase stop settings\.$/ }).filter({ visible: true }));
          }
          const layout = await geometry(page);
          if (log === "closed") closed = layout;
          await testInfo.attach(`${log} geometry`, { body: JSON.stringify(layout), contentType: "application/json" });
          await checkDrawers(page);
          const frames = process.env.CORNER_TRAY_FRAMES;
          if (frames) {
            const frame = `${width}x${height}-${seats}p-${log}${display === "art_crop" ? "-art" : ""}`;
            await page.screenshot({ path: join(frames, `${frame}.png`), animations: "disabled" });
          }
        }
      });
    }
  });
}

// The player's battlefield lays out beside the rail at every size where the rail is a column.
for (const [width, height] of [
  [568, 320], [844, 390], [900, 740], [1024, 768], [1024, 1366], [1180, 820], [1280, 480], [1366, 768], [1366, 1024], [1920, 1080],
] as const) {
  test.describe(`${width}x${height} rail footprint`, () => {
    test.use({ viewport: { width, height }, hasTouch: width <= 1366 });
    test("nothing in the action rail covers the player's cards", async ({ page }) => {
      await loadBoard(page, 2, "art_crop");
      await expect(page.locator("[data-mobile-action-right] button").filter({ visible: true }).first()).toBeVisible({ timeout: 30_000 });
      for (const log of width < 1024 ? ["closed"] : ["closed", "open"]) {
        if (log === "open") await openLog(page);
        // Premise: the cards are on the board to be covered.
        await expect.poll(async () => (await geometry(page)).cards.length, log).toBeGreaterThan(3);
        await expect.poll(async () => (await geometry(page)).railOverlaps, log).toEqual([]);
        // On the narrowest screen the plate has to sit over a support card.
        if (width > 568) await expect.poll(async () => (await geometry(page)).plateOverlaps, log).toEqual([]);
      }
      // Something in the rail restyling itself every frame costs no re-measurement of the rows.
      await page.waitForTimeout(1500);
      // And at rest the reservation holds still: nothing it moves changes what it measured.
      expect(await page.evaluate(async () => {
        const seen = new Set<string>();
        for (let step = 0; step < 30; step += 1) {
          await new Promise(requestAnimationFrame);
          seen.add(Array.from(document.querySelectorAll<HTMLElement>("[data-testid='player-area-0'] :is([data-rail-yield], [data-player-hud-anchor])"),
            (element) => element.getAttribute("style")).join("|"));
        }
        return seen.size;
      })).toBe(1);
      expect(await page.evaluate(async () => {
        const rows = Array.from(document.querySelectorAll<HTMLElement>("[data-testid='player-area-0'] [data-rail-yield]"));
        let measured = 0;
        for (const row of rows) {
          const read = row.getBoundingClientRect.bind(row);
          row.getBoundingClientRect = () => (measured += 1, read());
        }
        const button = document.querySelector<HTMLElement>("[data-mobile-action-right] button")!;
        for (let step = 0; step < 30; step += 1) {
          button.style.opacity = String(1 - step / 100);
          await new Promise(requestAnimationFrame);
        }
        return { rows: rows.length > 0, measured };
      })).toEqual({ rows: true, measured: 0 });
    });
  });
}

// Narrowed beside the rail, a full row of creatures shrinks: none scrolls out of sight or under the rail.
for (const [width, height] of [[568, 320], [844, 390]] as const) {
  test(`six different creatures at ${width}x${height} all stay in view beside the rail`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadBoard(page, 2, "art_crop", { creatures: 6 });
    await expect(page.locator("[data-mobile-action-right] button").filter({ visible: true }).first()).toBeVisible({ timeout: 30_000 });
    await expect.poll(async () => (await geometry(page)).railOverlaps).toEqual([]);
    // All four corners of a 44px square on each card reach that card: none is hidden, scrolled away
    // or sharing its target with a neighbour.
    await expect.poll(() => page.evaluate(() => Array.from(document.querySelectorAll<HTMLElement>(
      "[data-testid='player-area-0'] [data-battlefield-row='creatures'] [data-permanent-card]")).filter((card) => {
      const box = card.getBoundingClientRect();
      const x = box.left + box.width / 2, y = box.top + box.height / 2;
      return [[-21, -21], [21, -21], [-21, 21], [21, 21]].every(([dx, dy]) => card.contains(document.elementFromPoint(x + dx, y + dy)));
    }).length)).toBe(6);
    // Once the cards have finished sliding, real taps at those corners reach that card and no other.
    await page.waitForTimeout(1500);
    const taps = await page.evaluate(() => {
      const hit: string[] = [];
      (window as unknown as { hit: string[] }).hit = hit;
      // Read where each tap lands and stop it there, so no tap opens anything over the next card.
      for (const type of ["touchstart", "touchend", "pointerdown", "pointerup", "click"]) window.addEventListener(type, (event) => {
        if (type === "pointerdown") hit.push((event.target as Element).closest<HTMLElement>("[data-permanent-card]")?.dataset.permanentCard ?? "none");
        event.stopImmediatePropagation();
      }, true);
      return Array.from(document.querySelectorAll<HTMLElement>("[data-testid='player-area-0'] [data-battlefield-row='creatures'] [data-permanent-card]"), (card) => {
        const box = card.getBoundingClientRect();
        return { id: card.dataset.permanentCard!, x: box.left + box.width / 2, y: box.top + box.height / 2 };
      });
    });
    for (const { id, x, y } of taps) {
      for (const [dx, dy] of [[-16, -18], [16, 18]] as const) {
        await page.evaluate(() => (window as unknown as { hit: string[] }).hit.splice(0));
        await page.touchscreen.tap(x + dx, y + dy);
        expect(await page.evaluate(() => (window as unknown as { hit: string[] }).hit[0]), `${id} ${dx},${dy}`).toBe(id);
      }
    }
  });
}

for (const [name, width, height, options] of [
  ["a saved 2× rail on a short landscape screen", 844, 390, { railScale: 2 }],
  ["a crowded support row", 1024, 768, { crowded: 20, collapseSupport: "off", railScale: 1.5 }],
] as const) {
  test(`${name}: nothing in the action rail covers the player's cards`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadBoard(page, 2, "art_crop", options);
    await expect(page.locator("[data-mobile-action-right] button").filter({ visible: true }).first()).toBeVisible({ timeout: 30_000 });
    await expect.poll(async () => (await geometry(page)).cards.length).toBeGreaterThan(3);
    // Premise: with collapsing off, the support cards are on the board one by one.
    if ("crowded" in options) {
      await expect(page.locator("[data-testid='player-area-0'] [data-flex-zone='support-col'] [data-permanent-card]")).toHaveCount(22);
      // ... and too wide for the narrowed row, so they wrap inside it instead of pushing its end back under the rail.
      await expect(page.locator("[data-rail-yield][data-rail-crowded]")).toHaveCount(1);
      await expect.poll(() => page.locator("[data-rail-yield] [data-debug-label='Middle Row']")
        .evaluate((row) => row.scrollWidth - row.clientWidth)).toBeLessThanOrEqual(1);
      const viewport = page.locator("[data-rail-yield] [data-seat-rows-scroller]");
      await expect.poll(() => viewport.evaluate((el) => el.scrollHeight - el.clientHeight)).toBeGreaterThan(1);
      await viewport.evaluate((el) => { el.scrollTop = el.scrollHeight; });
      await settledGeometry(page);
      expect(await viewport.evaluate((el) => el.scrollTop)).toBeGreaterThan(0);
      expect(await viewport.evaluate((el) => el.scrollHeight - el.clientHeight - el.scrollTop)).toBeLessThanOrEqual(1);
    }
    await expect.poll(async () => (await geometry(page)).railOverlaps).toEqual([]);
  });
}

test.use({ hasTouch: true });

test("a rail dragged off its dock is cleared where it is, and a card beside it keeps its place", async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 768 });
  await loadBoard(page, 2, "art_crop", { railScale: 2 });
  await openLog(page);
  const drag = async (dx: number, dy: number) => {
    await page.keyboard.press("Control+Shift+L");
    const box = (await page.locator("[data-mobile-action-right] .corner-action-panel").boundingBox())!;
    await page.mouse.move(box.x + box.width / 2, box.y + 12);
    await page.mouse.down();
    await page.mouse.move(box.x + box.width / 2 + dx, box.y + 12 + dy, { steps: 8 });
    await page.mouse.up();
    await page.keyboard.press("Control+Shift+L");
  };
  for (const [dx, dy] of [[-120, -110], [-60, -220]] as const) {
    await drag(dx, dy);
    // Premise: the first move leaves it painted enlarged.
    if (dx === -120) expect(await page.locator("[data-flex-zone='actionRail']").evaluate((rail) => rail.getBoundingClientRect().width / (rail as HTMLElement).offsetWidth)).toBeGreaterThan(1.1);
    await expect.poll(async () => (await geometry(page)).railOverlaps, `${dx},${dy}`).toEqual([]);
  }
});

test("a rail dragged clear of every card leaves the rows as they are", async ({ page }) => {
  await page.setViewportSize({ width: 1366, height: 768 });
  await loadBoard(page, 2, "art_crop");
  await expect(page.locator("[data-rail-yield]").first()).toBeAttached({ timeout: 30_000 });
  const rows = () => page.evaluate(() => ({
    padding: document.querySelector<HTMLElement>("[data-rail-yield]:has([data-flex-zone='support-col'])")!.style.paddingRight,
    support: Math.round(document.querySelector<HTMLElement>("[data-flex-zone='support-col'] [data-permanent-card]")!.getBoundingClientRect().left),
  }));
  await expect.poll(async () => (await geometry(page)).railOverlaps).toEqual([]);
  // Into the empty board between the creatures and the support cards at their right.
  await page.keyboard.press("Control+Shift+L");
  const panel = page.locator("[data-mobile-action-right] .corner-action-panel");
  const box = (await panel.boundingBox())!;
  await page.mouse.move(box.x + box.width / 2, box.y + 12);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width / 2 - 480, box.y + 12, { steps: 8 });
  await page.mouse.up();
  await page.keyboard.press("Control+Shift+L");
  const right = await panel.boundingBox().then((at) => at!.x + at!.width);
  // Premise: the support cards now lie wholly to the right of the panel.
  await expect.poll(async () => (await rows()).support).toBeGreaterThan(right);
  // Their row gives the panel no room.
  await expect.poll(async () => (await rows()).padding).toBe("");
  await expect.poll(async () => (await geometry(page)).railOverlaps).toEqual([]);
});

test("the commander and a collapsed support tile are cleared like any card", async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 768 });
  await loadBoard(page, 2, "art_crop", { crowded: 10, collapseSupport: "on" });
  await expect(page.locator("[data-rail-yield] [data-zone-summary]").first()).toBeVisible({ timeout: 30_000 });
  await expect.poll(() => page.evaluate(() => {
    const parts = Array.from(document.querySelectorAll("[data-mobile-action-right] button, .corner-action-panel, [data-testid='turn-status-line']"),
      (part) => part.getBoundingClientRect()).filter((part) => part.width);
    return Array.from(document.querySelectorAll("[data-rail-yield] :is([data-zone-summary], [data-command-dock] [data-object-id])"), (tile) => tile.getBoundingClientRect())
      .filter((tile) => parts.some((part) => tile.left < part.right && tile.right > part.left && tile.top < part.bottom && tile.bottom > part.top)).length;
  })).toBe(0);
});

/** What the viewer's plate and phase chips are over, read in one pass of the page. */
const plateClearance = (page: Page) => page.evaluate(() => {
    const anchor = document.querySelector<HTMLElement>("[data-rail-yield] [data-player-hud-anchor]")!;
    const drawn = Array.from(anchor.querySelectorAll(":is(button, [data-hud-plate])"), (part) => part.getBoundingClientRect()).filter((box) => box.width);
    const on = (surfaces: string) => {
      const under = Array.from(document.querySelectorAll(surfaces), (surface) => surface.getBoundingClientRect());
      return drawn.filter((box) => under.some((card) => box.left < card.right - 0.5 && box.right > card.left + 0.5 && box.top < card.bottom - 0.5 && box.bottom > card.top + 0.5)).length;
    };
    return {
      offScreen: drawn.filter((box) => box.left < 0 || box.top < 0 || box.right > innerWidth || box.bottom > innerHeight).length,
      onCards: on("[data-testid='player-area-0'] [data-permanent-card], [data-command-dock='player'] [data-object-id]"),
      onHand: on("[data-hand-card]"),
    };
});

// A split seat fitted to a small screen is zoomed (useFitSeatZoom): what the plate is moved by is in its pixels.
for (const [width, height] of [[568, 320], [640, 360], [667, 375]] as const) {
  test(`the moved plate clears the cards in a fitted split seat at ${width}x${height}`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadBoard(page, 3, "art_crop", { piles: true, crowded: 1, collapseSupport: "off" });
    await expect(page.locator("[data-rail-yield]").first()).toBeAttached({ timeout: 30_000 });
    // Premise: the seat is zoomed, and the plate has been moved.
    await expect.poll(() => page.evaluate(() => Number(document.querySelector<HTMLElement>("[data-rail-yield]")!.parentElement!.style.zoom || 1))).toBeLessThan(1);
    await expect.poll(() => page.evaluate(() => document.querySelector<HTMLElement>("[data-rail-yield] [data-player-hud-anchor]")!.style.getPropertyValue("--rail-shift"))).not.toBe("");
    // Once settled, read in one go: clear of the cards and the hand, and nothing it draws off the screen.
    await expect.poll(() => plateClearance(page)).toEqual({ offScreen: 0, onCards: 0, onHand: 0 });
  });
}

// The hand moved under the plate leaves no spot at its own height, so it has to lift clear.
for (const [width, height] of [[640, 360], [667, 375]] as const) {
  test(`a fitted seat's plate lifts over a hand it cannot pass at ${width}x${height}`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadBoard(page, 3, "art_crop", { piles: true, crowded: 1, collapseSupport: "off" });
    await expect.poll(() => page.evaluate(() => document.querySelector<HTMLElement>("[data-rail-yield] [data-player-hud-anchor]")?.style.getPropertyValue("--rail-shift"))).toBeTruthy();
    await page.addStyleTag({ content: "[data-player-hand] { transform: translate(-120px, -40px); }" });
    // A resize places it again, against the hand where it now is.
    await page.setViewportSize({ width: width - 1, height });
    await page.setViewportSize({ width, height });
    await expect.poll(() => page.evaluate(() => parseFloat(document.querySelector<HTMLElement>("[data-rail-yield] [data-player-hud-anchor]")!.style.getPropertyValue("--rail-drop")))).toBeLessThan(0);
    await expect.poll(() => page.evaluate(() => Number(document.querySelector<HTMLElement>("[data-rail-yield]")!.parentElement!.style.zoom || 1))).toBeLessThan(1);
    await expect.poll(() => plateClearance(page)).toEqual({ offScreen: 0, onCards: 0, onHand: 0 });
  });
}

async function checkDockedCorner(page: Page) {
  await expect.poll(() => page.evaluate(() => {
    const field = document.querySelector('[data-flex-zone="battlefield"]')!.getBoundingClientRect();
    const grid = document.querySelector("[data-board-grid]")!.getBoundingClientRect();
    const board = document.querySelector("[data-game-board-column]")!;
    const dock = document.querySelector("[data-action-dock]")!.getBoundingClientRect();
    const reserve = parseFloat(getComputedStyle(board).getPropertyValue("--corner-hand-reserve"));
    return {
      fullWidth: Math.abs(field.left - grid.left) < 1 && Math.abs(field.right - grid.right) < 1,
      corner: reserve > 0 && Math.abs(reserve - dock.width) < 1,
    };
  })).toEqual({ fullWidth: true, corner: true });
  await expect.poll(async () => (await geometry(page)).railOverlaps).toEqual([]);
}

test("1024x768 with the log open: the enlarged rail fits, detaches and returns to its reserved track", async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 768 });
  await loadBoard(page, 2, "art_crop");
  await openLog(page);
  await expect.poll(() => geometry(page)).toMatchObject({ ...expectedClearance, phaseStops: 0 });
  // A wider font can push the commander label past the card at half
  // scale. The one-line fit must still use the space the cards occupy.
  await page.addStyleTag({ content: "[data-command-dock=player] .whitespace-nowrap { letter-spacing: 0.5px; }" });
  // Only a row that runs out of space beside the enlarged rail may shrink.
  // Measure its natural contents before resizing, including the two gaps,
  // the lands inset and the command cell's trailing inset.
  const before = await settledGeometry(page);
  const middle = page.locator("[data-rail-yield] [data-debug-label='Middle Row']");
  const natural = await middle.evaluate((row) => {
    const cells = Array.from(row.children);
    const gap = parseFloat(getComputedStyle(row).columnGap);
    const insets = cells.reduce((sum, cell) => {
      const css = getComputedStyle(cell);
      return sum + parseFloat(css.paddingLeft) + parseFloat(css.paddingRight);
    }, 0);
    const content = Array.from(row.querySelectorAll("[data-battlefield-row], [data-command-dock]"),
      (el) => el.getBoundingClientRect().width);
    const ids = Array.from(row.querySelectorAll("[data-object-id]"), (el) => el.getAttribute("data-object-id"));
    return { ids, fixed: insets + (cells.length - 1) * gap, width: content.reduce((a, b) => a + b, 0) };
  });
  expect(natural.width).toBeGreaterThan(0);
  await page.keyboard.press("Control+Shift+L");

  const rail = page.locator("[data-flex-zone='actionRail']");
  const grip = rail.getByRole("slider", { name: "Resize", exact: true });
  await expect(grip).toBeVisible();
  const resize = (await grip.boundingBox())!;
  await page.mouse.move(resize.x + resize.width / 2, resize.y + resize.height / 2);
  await page.mouse.down();
  await page.mouse.move(resize.x + resize.width / 2 - 185, resize.y + resize.height / 2, { steps: 12 });
  await page.mouse.up();
  // The drag saved an enlargement, so a small painted scale is the limit at work and not an idle grip.
  await expect.poll(() => page.evaluate(() =>
    JSON.parse(localStorage.getItem("phase-preferences") ?? "{}").state?.flexLayout?.scales?.actionRail ?? 1)).toBeGreaterThan(1.5);
  // A tall rail gets its own side track. Its width must still leave room
  // for the piles and the minimum 265px bar, even with the log docked.
  const checkRowFit = async () => {
    const layout = await settledGeometry(page);
    expect(layout.cardOverlaps).toEqual([]);
    const width = await middle.evaluate((row) => row.clientWidth);
    const fit = Math.min(1, (width - natural.fixed) / natural.width);
    expect(before.cards.every((prior) => {
      const scale = prior.name && natural.ids.includes(prior.name) ? fit : 1;
      return layout.cards.some((card) => card.name === prior.name &&
        card.width >= prior.width * scale - 0.5 && card.height >= prior.height * scale - 0.5);
    })).toBe(true);
    return layout;
  };
  const checkScaledDock = async () => {
    await expect.poll(() => rail.evaluate((element) => {
      const { a, e, f } = new DOMMatrixReadOnly(getComputedStyle(element).transform);
      const bar = document.querySelector("[data-player-bar-slot]")!;
      const css = getComputedStyle(bar);
      return {
        enlarged: a > 1 && a < 2,
        moved: [e, f],
        barFits: bar.clientWidth - parseFloat(css.paddingLeft) - parseFloat(css.paddingRight) >= 265,
      };
    })).toEqual({ enlarged: true, moved: [0, 0], barFits: true });
    await checkDockedCorner(page);
    const layout = await checkRowFit();
    expect(layout).toMatchObject({ ...expectedClearance, phaseStops: 0 });
    await checkDrawers(page);
  };
  await page.keyboard.press("Escape");
  await checkScaledDock();

  await page.keyboard.press("Control+Shift+L");
  // Drag the outlined widget using its rail, not a button.
  const dragRail = async (dx: number, dy: number) => {
    const box = (await rail.boundingBox())!;
    const x = box.x + box.width - 4;
    const y = box.y + 3;
    await page.mouse.move(x, y);
    await page.mouse.down();
    await page.mouse.move(x + dx, y + dy, { steps: 8 });
    await page.mouse.up();
  };
  const translation = () => rail.evaluate((element) => {
    const { e, f } = new DOMMatrixReadOnly(getComputedStyle(element).transform);
    return [Math.round(e), Math.round(f)];
  });
  await dragRail(-46, -65);
  await expect.poll(translation).toEqual([-46, -65]);
  // The board makes room where the player put the rail.
  await expect.poll(async () => (await geometry(page)).railOverlaps).toEqual([]);
  // Detached from its dock, the rail reserves nothing: the hand gets its
  // corner back, same as it would floating over it (Howard's rule - docked
  // is the default, not the only option). A reserve that stays non-zero here
  // leaves a phantom hole where the rail no longer is (Astra F2, 2026-12-14).
  const reserve = () => page.evaluate(() =>
    parseFloat(getComputedStyle(document.querySelector("[data-game-board-column]")!).getPropertyValue("--corner-hand-reserve")));
  await expect.poll(reserve).toBe(0);
  await page.keyboard.press("Escape");
  expect((await checkRowFit()).railOverlapsAll).toEqual([]);
  expect(await translation()).toEqual([-46, -65]);
  expect(await reserve()).toBe(0);
  await page.keyboard.press("Control+Shift+L");
  await dragRail(46, 65);
  await expect.poll(translation).toEqual([0, 0]);
  // Redocking restores the reservation.
  await expect.poll(reserve).toBeGreaterThan(0);
  await page.keyboard.press("Escape");
  await checkScaledDock();

  // Without the desktop bar the full saved enlargement comes back.
  const saved = await page.evaluate(() => JSON.parse(localStorage.getItem("phase-preferences")!).state.flexLayout.scales.actionRail);
  await page.setViewportSize({ width: 900, height: 768 });
  await expect.poll(() => rail.evaluate((element) =>
    new DOMMatrixReadOnly(getComputedStyle(element).transform).a,
  )).toBeCloseTo(saved, 3);
});

test("1366x1024 with the log open: moving support leaves the enlarged rail in its side track", async ({ page }) => {
  await page.setViewportSize({ width: 1366, height: 1024 });
  await loadBoard(page, 2, "art_crop", { oneRow: true, railScale: 2 });
  await openLog(page);
  const rail = page.locator("[data-flex-zone='actionRail']");
  await expect(rail).toBeVisible({ timeout: 30_000 });
  await expect.poll(async () => (await geometry(page)).actionHandOverlaps).toEqual([]);
  await page.keyboard.press("Control+Shift+L");
  const ownArea = page.getByTestId("player-area-0");
  const painted = () => rail.evaluate((element) => {
    const { transform } = getComputedStyle(element);
    const { a, e, f } = new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
    return { scale: a, moved: [e, f] };
  });
  // The editor moves the support card *inside* the field. No card position
  // should change the reserved track or the scale that fits beside it: the
  // rail's own reserved-track model (not upstream's board-clearing scale cap,
  // superseded by this branch) never has to react to a surface moving, so a
  // bare click (not a real drag) is enough to prove nothing else re-looks.
  const support = ownArea.locator("[data-flex-zone='support-col'] [data-permanent-card]");
  for (const side of ["left", "right", "left"]) {
    await ownArea.locator("[data-cell-align='support']").getByRole("button", { name: new RegExp(`align ${side}`, "i") }).click();
    await expect.poll(() => support.evaluate((card, side) => {
      const cell = card.closest("[data-flex-zone='support-col']")!.getBoundingClientRect();
      const bounds = card.getBoundingClientRect();
      const center = bounds.left + bounds.width / 2;
      return side === "left" ? center < cell.left + cell.width / 2 : center > cell.left + cell.width / 2;
    }, side)).toBe(true);
    await expect.poll(painted, `support ${side}`).toEqual({ scale: 2, moved: [0, 0] });
    await checkDockedCorner(page);
    await expect.poll(async () => (await geometry(page)).controlOverlaps, `support ${side}`).toEqual([]);
  }
  await page.keyboard.press("Escape");
});

test.describe("action rail tooltips", () => {
  test.use({ hasTouch: false });
  test("768x1024: hovering the turn status in the action rail opens its tooltip", async ({ page }) => {
    await page.setViewportSize({ width: 768, height: 1024 });
    await loadBoard(page, 2, "full_card");
    const status = page.locator("[data-flex-zone='actionRail']").getByTestId("turn-status-line").filter({ visible: true });
    await expect(status).toBeVisible();
    const box = (await status.boundingBox())!;
    // Move the real pointer: locator.hover() would refuse a covered target before showing anything.
    await page.mouse.move(box.x + box.width / 2 - 2, box.y + box.height / 2);
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2, { steps: 3 });
    await expect(page.getByRole("tooltip")).toBeVisible();
  });
});

test("only the visible part of a scrolling local row reserves rail clearance", async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 768 });
  await loadBoard(page, 2, "art_crop", { oneRow: true, railScale: 2 });
  const row = page.locator("[data-rail-yield]:has([data-seat-rows-scroller])");
  const viewport = row.locator("[data-seat-rows-scroller]");
  await expect(viewport).toBeVisible();
  // Give the last card enough travel to leave even the tallest available
  // middle row. Fix the viewport first so the spacer itself cannot grow it.
  await viewport.evaluate((el) => {
    const height = el.clientHeight;
    (el as HTMLElement).style.maxHeight = `${height}px`;
    (el.firstElementChild as HTMLElement).style.paddingBottom = `${height + 20}px`;
  });
  for (const visible of [true, false, true]) {
    await viewport.evaluate((el, show) => { el.scrollTop = show ? 0 : el.scrollHeight; }, visible);
    await expect.poll(() => viewport.evaluate(el => {
      const band = el.getBoundingClientRect();
      return Array.from(el.querySelectorAll("[data-permanent-card]")).some(card => {
        const box = card.getBoundingClientRect();
        return box.top < band.bottom && box.bottom > band.top;
      });
    })).toBe(visible);
    await expect.poll(() => row.evaluate((el) => el.hasAttribute("data-rail-padded"))).toBe(visible);
    if (!visible) await expect.poll(() => row.evaluate(el =>
      parseFloat(getComputedStyle(el.parentElement!).paddingBottom))).toBe(32);
    const layout = await settledGeometry(page);
    expect(layout.railOverlaps).toEqual([]);
  }
});

test("scrolling a rail in a fixed pane releases and restores the rows' clearance", async ({ page }) => {
  await page.setViewportSize({ width: 667, height: 375 });
  await loadBoard(page, 3, "art_crop", { piles: true, crowded: 1, collapseSupport: "off" });
  const dock = page.locator("[data-action-dock]");
  const panel = page.locator(".corner-action-panel").first();
  await expect(panel).toBeVisible();
  // Give the real panel travel below its last control, without resizing the
  // seat. At scrollTop 0 all buttons sit just above the reversed scrollport.
  await page.addStyleTag({ content: `
    [data-action-dock] { height: 140px !important; overflow-y: auto; flex-direction: column-reverse; justify-content: flex-start; }
    [data-mobile-action-right] { padding-bottom: 160px; }
  ` });
  const read = () => page.getByTestId("player-area-0").evaluate((area) => {
    const pane = area.getBoundingClientRect();
    const rows = Array.from(area.querySelectorAll<HTMLElement>("[data-rail-yield]"));
    return {
      pane: [pane.width, pane.height],
      padding: Math.max(...rows.map((row) => (parseFloat(row.style.paddingRight) || 0) *
        row.getBoundingClientRect().width / row.offsetWidth)),
    };
  });
  const { pane } = await read();
  const seat = page.locator("[data-fit-middle-row]");
  for (const scrollTop of [-160, 0, -160]) {
    await dock.evaluate((element, offset) => { element.scrollTop = offset; }, scrollTop);
    await expect.poll(async () => {
      const box = (await panel.boundingBox())!;
      return box.y + box.height > (await dock.boundingBox())!.y;
    }).toBe(scrollTop !== 0);
    const layout = await settledGeometry(page);
    const after = await read();
    expect(after.pane).toEqual(pane);
    if (scrollTop === 0) {
      expect(after.padding).toBe(0);
    } else {
      await expect(panel).toBeInViewport({ ratio: 0.1 });
      expect(after.padding).toBeGreaterThan(0);
      expect(layout.railOverlapsAll).toEqual([]);
    }
  }
  // A shorter viewport can hide the top controls without changing the
  // rail's own dimensions. Only the painted portion can displace a card.
  await dock.evaluate((element) => { element.style.setProperty("height", "100px", "important"); });
  const resized = await settledGeometry(page);
  await expect(panel).toBeInViewport({ ratio: 0.1 });
  expect((await read()).pane).toEqual(pane);
  expect(resized.railOverlapsAll).toEqual([]);
  const edge = (await dock.boundingBox())!.y;
  const parts = (await seat.getAttribute("data-fit-rail"))!.split(",").map(Number);
  expect(parts.length).toBeGreaterThanOrEqual(4);
  for (let i = 2; i < parts.length; i += 4) expect(parts[i]).toBeGreaterThanOrEqual(Math.floor(edge));
});

test("the local commander stays at its edge across a resize when the hand gap clears the docked rail", async ({ page }) => {
  await page.setViewportSize({ width: 1366, height: 768 });
  await loadBoard(page, 2, "art_crop");
  const commander = page.locator("[data-command-dock='player'] [data-object-id]").first();
  await expect(commander).toBeVisible();
  const read = () => commander.evaluate(card => {
    const box = card.getBoundingClientRect();
    return { right: innerWidth - box.right, top: box.top };
  });
  let home;
  for (const width of [1366, 1121, 1119, 1046, 1366]) {
    await page.setViewportSize({ width, height: 768 });
    const layout = await settledGeometry(page);
    expect(layout.railOverlaps).toEqual([]);
    const box = await read();
    home ??= box;
    expect(box.right, `commander inset at ${width}`).toBeCloseTo(home.right, 0);
    if (width === 1366) expect(box.top).toBeCloseTo(home.top, 0);
    await page.waitForTimeout(500);
    expect(await read()).toEqual(box);
  }
});

test("a height-capped command row keeps horizontal clearance when a lift would clip the commander", async ({ page }) => {
  await page.setViewportSize({ width: 1046, height: 768 });
  // One card leaves the horizontal alternative clear of the organizer.
  await loadBoard(page, 2, "art_crop", { handSize: 1 });
  const commander = page.locator("[data-command-dock='player'] [data-object-id]").first();
  await expect(commander).toBeVisible();
  await settledGeometry(page);
  // Preserve space for the creature lane. The row can now shrink at its
  // bottom, but cannot move its top when the fan needs more room.
  const row = page.locator("[data-rail-yield]:has([data-seat-rows-scroller])");
  await row.evaluate(el => {
    const area = el.parentElement!;
    const reserved = area.clientHeight - parseFloat(getComputedStyle(area).paddingTop) - 32 - el.clientHeight - 16;
    (el as HTMLElement).style.maxHeight = `calc(100% - ${reserved}px)`;
    (el as HTMLElement).style.height = "100%";
  });
  await expect.poll(() => row.evaluate(el => el.hasAttribute("data-rail-padded"))).toBe(true);
  expect((await settledGeometry(page)).railOverlaps).toEqual([]);
  await expect(commander).toBeInViewport({ ratio: 0.99 });
});

test("moving the lands and support divider adds the row's room for the rail and gives it back", async ({ page }) => {
  await page.setViewportSize({ width: 1366, height: 768 });
  // The resting fan lifts this row above the default rail. Enlarge the
  // rail so its painted controls overlap the row's vertical range.
  await loadBoard(page, 2, "art_crop", { supportLeft: true, railScale: 1.5 });
  await expect(page.locator("[data-rail-yield]").first()).toBeAttached({ timeout: 30_000 });
  const commander = page.locator("[data-command-dock='player'] [data-object-id]");
  await expect(commander).toBeVisible();
  await page.keyboard.press("Control+Shift+L");
  const splitter = page.locator("[data-flex-splitter='lands-support']");
  const drag = async (x: number) => {
    // The padding change also moves the grip. Let the cell finish its
    // layout animation and hit-test the new position before grabbing it.
    await settledGeometry(page);
    await splitter.hover();
    const box = (await splitter.boundingBox())!;
    await page.mouse.down();
    await page.mouse.move(x, box.y + box.height / 2, { steps: 10 });
    await page.mouse.up();
    await expect.poll(async () => {
      const lands = (await page.locator("[data-flex-zone='lands-col']").boundingBox())!;
      const support = (await page.locator("[data-flex-zone='support-col']").boundingBox())!;
      return lands.width > support.width;
    }).toBe(x > box.x);
  };
  const room = () => page.evaluate(() => document.querySelector<HTMLElement>("[data-rail-yield]:has([data-debug-label='Middle Row'])")!.style.paddingRight);
  for (const [x, padded] of [[1360, true], [200, false], [1360, true]] as const) {
    await drag(x);
    await expect.poll(async () => (await room()) !== "", `divider at ${x}`).toBe(padded);
    await expect(commander).toBeVisible();
    await expect.poll(async () => (await geometry(page)).railOverlaps, `divider at ${x}`).toEqual([]);
  }
});

test("a rail dragged to the left half is cleared there, and a card to its right keeps its place", async ({ page }) => {
  await page.setViewportSize({ width: 1366, height: 1024 });
  await loadBoard(page, 2, "art_crop", { railScale: 2 });
  await expect(page.locator("[data-rail-yield]").first()).toBeAttached({ timeout: 30_000 });
  await openLog(page);
  await expect.poll(async () => (await geometry(page)).railOverlaps).toEqual([]);
  const forest = page.locator("[data-testid='player-area-0'] [data-flex-zone='lands-col'] [data-permanent-card]").first();
  const support = page.locator("[data-testid='player-area-0'] [data-flex-zone='support-col'] [data-permanent-card]").last();
  const card = (await forest.boundingBox())!;
  const panel = page.locator("[data-mobile-action-right] .corner-action-panel");
  const drag = async (x: number, y: number) => {
    await page.keyboard.press("Control+Shift+L");
    await expect(page.getByRole("button", { name: "Done", exact: true })).toBeVisible();
    const from = (await panel.boundingBox())!;
    const widget = (await page.locator("[data-flex-zone='actionRail']").boundingBox())!;
    const gripX = widget.x + widget.width - 4;
    const gripY = widget.y + 6;
    await page.mouse.move(gripX, gripY);
    await page.mouse.down();
    await page.mouse.move(gripX + x - from.x - from.width / 2, gripY + y - from.y - from.height / 2, { steps: 12 });
    await page.mouse.up();
    await page.keyboard.press("Control+Shift+L");
  };
  // First out of everyone's way, up the board: where the support card sits with nothing to clear.
  await drag(400, 200);
  await expect.poll(async () => (await panel.boundingBox())!.y).toBeLessThan(250);
  await expect.poll(async () => (await geometry(page)).railOverlaps).toEqual([]);
  await page.waitForTimeout(1500);
  const supportAt = (await support.boundingBox())!;
  // Then onto the Forest.
  await drag(card.x + card.width / 2, card.y + card.height / 2);
  // Premise: it moved to the left half.
  const to = (await panel.boundingBox())!;
  expect(to.x + to.width).toBeLessThan(1366 / 2);
  await expect.poll(async () => (await geometry(page)).railOverlaps).toEqual([]);
  // Clearance can precede the end of the card's layout animation.
  await expect.poll(async () => {
    const after = (await support.boundingBox())!;
    return [Math.round(after.x), Math.round(after.y), Math.round(after.width)];
  }).toEqual([Math.round(supportAt.x), Math.round(supportAt.y), Math.round(supportAt.width)]);
});

test("a pile's expand badge is cleared when the rail covers only the badge", async ({ page }) => {
  await page.setViewportSize({ width: 1366, height: 768 });
  await loadBoard(page, 2, "art_crop", { piles: true });
  const badge = page.locator("[data-testid='player-area-0'] [data-flex-zone='lands-col'] button[aria-label^='Expand'][aria-label$='group']").first();
  await expect(badge).toBeVisible({ timeout: 30_000 });
  await expect.poll(async () => (await geometry(page)).railOverlaps).toEqual([]);
  const at = (await badge.boundingBox())!;
  const face = (await badge.locator("..").locator("[data-permanent-card]").boundingBox())!;
  // Premise: the badge stands proud of the card it counts.
  expect(at.y).toBeLessThan(face.y - 6);
  const panel = page.locator("[data-mobile-action-right] .corner-action-panel");
  const from = (await panel.boundingBox())!;
  // The panel's lower left corner stops inside the badge, above the card's face and right of nothing else.
  const bottom = face.y - 3;
  await page.keyboard.press("Control+Shift+L");
  await page.mouse.move(from.x + from.width / 2, from.y + 12);
  await page.mouse.down();
  await page.mouse.move(at.x + at.width - 8 + from.width / 2, from.y + 12 + (bottom - from.y - from.height), { steps: 12 });
  await page.mouse.up();
  await page.keyboard.press("Control+Shift+L");
  await expect.poll(() => badge.evaluate((button) => {
    const box = button.getBoundingClientRect();
    return Array.from(document.querySelectorAll("[data-mobile-action-right] button, .corner-action-panel, [data-testid='turn-status-line']"), (part) => part.getBoundingClientRect())
      .filter((part) => part.width && part.left < box.right && part.right > box.left && part.top < box.bottom && part.bottom > box.top).length;
  })).toBe(0);
  await badge.click();
  await expect(page.locator("[data-testid='player-area-0'] [data-flex-zone='lands-col'] button[aria-label^='Collapse']")).toBeVisible();
});

/** A touch at each offset from each card's centre reaches that card and no other. */
async function expectOwnTaps(page: Page, cards: Locator, offsets: [number, number][]) {
  // Once the cards have finished sliding.
  await page.waitForTimeout(1500);
  await page.evaluate(() => {
    const hit: string[] = [];
    (window as unknown as { hit: string[] }).hit = hit;
    // Read where each tap lands and stop it there, so no tap opens anything over the next card.
    for (const type of ["touchstart", "touchend", "pointerdown", "pointerup", "click"]) window.addEventListener(type, (event) => {
      if (type === "pointerdown") hit.push((event.target as Element).closest<HTMLElement>("[data-permanent-card]")?.dataset.permanentCard ?? "none");
      event.stopImmediatePropagation();
    }, true);
  });
  for (let index = 0; index < await cards.count(); index++) {
    await cards.nth(index).scrollIntoViewIfNeeded();
    const id = await cards.nth(index).getAttribute("data-permanent-card");
    const box = (await cards.nth(index).boundingBox())!;
    for (const [dx, dy] of offsets) {
      await page.evaluate(() => (window as unknown as { hit: string[] }).hit.splice(0));
      await page.touchscreen.tap(box.x + box.width / 2 + dx, box.y + box.height / 2 + dy);
      expect(await page.evaluate(() => (window as unknown as { hit: string[] }).hit[0]), `card ${index} ${dx},${dy}`).toBe(id);
    }
  }
}

test("an open creature pile beside the rail keeps a finger's room for each card", async ({ browser }) => {
  // Without the open pile ruling the small size out, this width draws its faces 42px apart.
  const context = await browser.newContext({ hasTouch: true, viewport: { width: 516, height: 320 } });
  const page = await context.newPage();
  // Five cards: they would fit one line 44px apart, but the open pile's own cards stay 4px apart.
  await loadBoard(page, 2, "art_crop", { creatures: 3, bearPile: true });
  const row = page.locator("[data-rail-padded] [data-battlefield-row='creatures']");
  await row.locator("button[aria-label^='Expand']").click({ timeout: 30_000 });
  const cards = row.locator("[data-permanent-card]");
  await expect(cards).toHaveCount(5);
  // The pile's collapse and regroup buttons hold the top corners, as on a row of any size. Just past
  // 20px out is where two 44px targets 42px apart would meet.
  await expectOwnTaps(page, cards, [[-21, 18], [21, 18], [0, 0]]);
  await context.close();
});

test("a melded creature's extra width is counted in the one-line size beside the rail", async ({ browser }) => {
  // Five 44px pitches plus a 32px face fit in this lane. The extra
  // 40% width of the melded face is what pushes it onto a second line.
  const context = await browser.newContext({ hasTouch: true, viewport: { width: 556, height: 320 } });
  const page = await context.newPage();
  await loadBoard(page, 2, "art_crop", { creatures: 5, melded: true });
  const cards = page.locator("[data-rail-padded] [data-battlefield-row='creatures'] [data-permanent-card]");
  await expect(cards).toHaveCount(6, { timeout: 30_000 });
  // At this size the row takes the floor: its lines scroll inside their own band.
  const row = page.locator("[data-rail-padded] [data-battlefield-row='creatures']");
  await expect.poll(() => row.evaluate((r) => [getComputedStyle(r).overflowY, r.getBoundingClientRect().height <= r.parentElement!.getBoundingClientRect().height + 0.5])).toEqual(["auto", true]);
  const widths = await cards.evaluateAll((elements) => elements.map((card) => card.getBoundingClientRect().width));
  expect(Math.max(...widths) / Math.min(...widths)).toBeCloseTo(1.4, 1);
  await expectOwnTaps(page, cards, [[-16, -18], [16, -18], [-16, 18], [16, 18]]);
  await context.close();
});

// Asserts the gesture actually moved the rail by exactly (dx, dy) - a
// gesture that silently failed (wrong grab point, a future UI change moving
// the handle) must not let the detached branch below pass by vacuously
// having nothing to measure (Astra R3-F5, 2026-12-14).
const railTransform = (rail: ReturnType<Page["locator"]>) => rail.evaluate((element) => {
  const { e, f } = new DOMMatrixReadOnly(getComputedStyle(element).transform);
  return [Math.round(e), Math.round(f)];
});

// (dx, dy) is the gesture's own movement, not the rail's resulting absolute
// offset - a redock gesture ends back near [0,0], not at its own (dx,dy)
// (Astra R3-F5, 2026-12-14: verify the gesture actually moved the rail by
// what was asked, from wherever it already was).
async function dragActionRail(page: Page, dx: number, dy: number) {
  const rail = page.locator("[data-flex-zone='actionRail']");
  await page.keyboard.press("Control+Shift+L");
  await expect(page.getByRole("button", { name: "Done", exact: true })).toBeVisible();
  // The toolbar can change the grid size and the grip's position after
  // its first paint. Start only after the outline is stable and hittable.
  await expect.poll(() => rail.evaluate(async el => {
    const before = el.getBoundingClientRect();
    await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
    const after = el.getBoundingClientRect();
    return before.x === after.x && before.y === after.y && before.height === after.height;
  })).toBe(true);
  // The horizontal hand splitter can cross the rail's upper edge after
  // detachment. Press an exposed point on the outline, then verify travel.
  const { x, y } = await rail.evaluate((el) => {
    const box = el.getBoundingClientRect();
    const x = box.right - 4;
    for (const y of [box.top + 3, box.top + box.height / 2, box.bottom - 4]) {
      if (el.contains(document.elementFromPoint(x, y))) return { x, y };
    }
    throw new Error("No exposed drag point on the rail");
  });
  const [startE, startF] = await railTransform(rail);
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x + dx, y + dy, { steps: 8 });
  await page.mouse.up();
  await expect.poll(() => railTransform(rail)).not.toEqual([startE, startF]);
  await page.keyboard.press("Control+Shift+L");
  // useDraggableWidget clamps the drop to its own fit bounds, so a large
  // request (e.g. detachActionRail's corner target) can land short of
  // [startE+dx, startF+dy] - wait for the transform to stop changing, then
  // confirm it actually moved, rather than demand the exact unclamped sum
  // (Astra R3-F5/R3-F7, 2026-12-14).
  let settled: [number, number] = [startE, startF];
  await expect.poll(async () => {
    const next = await railTransform(rail);
    const stable = next[0] === settled[0] && next[1] === settled[1];
    settled = next as [number, number];
    return stable;
  }).toBe(true);
  if (dx !== 0 || dy !== 0) expect(settled, "drag gesture had no effect on the rail's transform").not.toEqual([startE, startF]);
  return settled;
}

// A modest nudge off the dock, not a relocation to an arbitrary screen
// corner: useDraggableWidget only fits the rail within the frame's own
// edges, it does not avoid battlefield cards (Astra R3-F7), so parking it in
// a far corner of a crowded multi-seat board can land it on an opponent's
// permanents - a real finding, but not what this regression check is after.
// The pre-existing drag test below (line ~650) already proved this exact
// magnitude clears SNAP_HOME_PX (28px) and stays clean at 1024x768.
async function detachActionRail(page: Page) {
  return dragActionRail(page, -46, -65);
}

// useRailFootprintReserve settles its padding/plate pass on a rAF after a
// 450ms debounce (SETTLE_MS); sampling geometry immediately after a gesture
// can race that (Astra R3-F5).
// useFitSeatZoom's SETTLE_MS is 900ms, and its still-copy trial can run up
// to SETTLE_MS * 4 (3.6s) before abandoning; two matching 100ms-apart reads
// can land inside that window and lock in a still-copy's transient geometry
// as "settled" (Astra round 4, confirmed against useFitSeatZoom.ts:101,208).
// Require 3 consecutive matches at 300ms apart, for at least that long.
const settledGeometry = async (page: Page) => {
  let prev: Awaited<ReturnType<typeof geometry>> | null = null;
  let streak = 0;
  for (let i = 0; i < 20; i++) {
    const next = await geometry(page);
    streak = prev && JSON.stringify(prev) === JSON.stringify(next) ? streak + 1 : 0;
    prev = next;
    if (!next.fitting && streak >= 3) return next;
    await page.waitForTimeout(300);
  }
  throw new Error("Board geometry did not settle after 20 samples");
};

async function checkBoardInventory(page: Page, layout: Awaited<ReturnType<typeof geometry>>, seats: number) {
  const fixture = boardState(seats);
  for (const id of [...fixture.battlefield, ...fixture.command_zone]) {
    if (layout.reachableIds.includes(String(id))) continue;
    // A card outside a real scroller can still be reached. Let Playwright
    // scroll to its face or drawer and verify the pointer reaches it.
    const target = page.locator(`[data-permanent-card="${id}"], [data-command-dock] [data-object-id="${id}"], [data-zone-summary] button[data-grouped-ids~="${id}"]`);
    await target.click({ trial: true, timeout: 3000 });
    await expect(target).toBeInViewport({ ratio: 0.5 });
    const revealed = await geometry(page);
    expect(revealed.cardOverlaps, `after revealing ${id}`).toEqual([]);
    expect(revealed.railOverlapsAll, `after revealing ${id}`).toEqual([]);
  }
}

// Load once per seat count and input type. Each viewport still gets a
// real drag and redock, and opening the log while detached exercises the
// transition without dragging the rail four times per viewport.
for (const { input, sizes } of [
  { input: "touch", sizes: [[1366, 1024], [1024, 1366], [1024, 768]] },
  { input: "mouse", sizes: [[1440, 900], [1920, 1080], [3840, 2160]] },
] as const) {
  test.describe(`railOverlapGuard ${input}`, () => {
    test.use({ hasTouch: input === "touch" });
    for (const seats of [2, 4, 6]) {
      test(`${seats} seats: no card overlap, rail never covers the battlefield or the whole hand`, async ({ page }) => {
        await page.setViewportSize({ width: sizes[0][0], height: sizes[0][1] });
        await loadBoard(page, seats, "art_crop");
        const rail = page.locator("[data-flex-zone='actionRail']");
        const panel = page.getByRole("region", { name: "Game log panel", exact: true });
        await expect(rail).toBeVisible({ timeout: 30_000 });
        const check = async (label: string, detached: boolean) => {
          const layout = await settledGeometry(page);
          expect((await railTransform(rail)).some((offset) => offset !== 0), label).toBe(detached);
          const docked = await page.locator("[data-action-dock]").evaluate((el) => el.hasAttribute("data-rail-docked"));
          expect(docked, label).toBe(!detached);
          expect(layout.hand, label).toHaveLength(6);
          expect(layout.controls, label).toContainEqual(expect.objectContaining({
            name: "Pass turn", enabled: true, exposed: true, receivesPointer: true,
          }));
          await checkBoardInventory(page, layout, seats);
          expect(layout.cardOverlaps, `${label}: card-on-card overlap`).toEqual([]);
          expect(layout.railOverlapsAll, `${label}: rail over a battlefield card`).toEqual([]);
          for (const hit of layout.railHandCoverage) {
            expect(hit.full, `${label}: rail fully covering ${hit.card} (${hit.fraction})`).toBe(false);
          }
        };
        for (const [width, height] of sizes) {
          await test.step(`${width}x${height}`, async () => {
            await page.setViewportSize({ width, height });
            await expect(panel).toBeHidden();
            await check("closed, docked", false);
            await detachActionRail(page);
            await check("closed, detached", true);
            await openLog(page);
            await check("open, detached", true);
            const [dx, dy] = await railTransform(rail);
            await dragActionRail(page, -dx, -dy);
            await check("open, docked", false);
            await panel.getByRole("button", { name: /close/i }).click();
            await expect(panel).toBeHidden();
          });
        }
      });
    }
  });
}

// Exercise a fresh load too, without a preceding detach and redock.
for (const [width, height] of [[1024, 768], [1366, 1024]] as const) {
  test.describe(`crowded split log-open overlap ${width}x${height}`, () => {
    test.use({ viewport: { width, height }, hasTouch: width <= 1366 });
    test(`stays fixed: ${width}x${height} 6 seats, fresh load, log open`, async ({ page }) => {
      await loadBoard(page, 6, "art_crop", { logOpen: true });
      await expect(page.locator("[data-flex-zone='actionRail']")).toBeVisible({ timeout: 30_000 });
      await expect(page.getByRole("region", { name: "Game log panel", exact: true })).toBeVisible();
      const layout = await settledGeometry(page);
      await checkBoardInventory(page, layout, 6);
      expect(layout.cardOverlaps, "card-on-card overlap (the Middle Row containment fix should remove this pattern entirely)").toEqual([]);
    });
  });
}

// Check containment directly, even if adjacent cards happen to miss each other.
test.describe("middle row fit: scrollWidth never exceeds its own column", () => {
  test.use({ viewport: { width: 1024, height: 768 } });
  test("1024x768, 6 seats, log open: every Middle Row fits its own column", async ({ page }) => {
    await loadBoard(page, 6, "art_crop");
    await expect(page.locator("[data-flex-zone='actionRail']")).toBeVisible({ timeout: 30_000 });
    await openLog(page);
    await settledGeometry(page);
    const overflowing = await page.evaluate(() =>
      Array.from(document.querySelectorAll<HTMLElement>("[data-debug-label='Middle Row']"))
        .map((el) => ({ scrollWidth: el.scrollWidth, clientWidth: el.clientWidth }))
        .filter((m) => m.scrollWidth > m.clientWidth + 1)); // +1px rounding tolerance
    expect(overflowing, "Middle Row(s) whose content is wider than their own column").toEqual([]);
    const widths = await opponentFaceWidths(page);
    expect(widths).toHaveLength(10);
    expect(Math.min(...widths)).toBeGreaterThanOrEqual(44);
    const leaders = page.locator("[data-split-seats] [data-command-dock] [data-object-id]");
    await expect(leaders).toHaveCount(5);
    for (const leader of await leaders.all()) {
      await leader.scrollIntoViewIfNeeded();
      await expect(leader).toBeInViewport({ ratio: 0.99 });
      const box = (await leader.boundingBox())!;
      expect(Math.min(box.width, box.height)).toBeGreaterThanOrEqual(44);
    }
  });
});

const opponentFaceWidths = (page: Page) => page.locator("[data-split-seats] [data-debug-label='Middle Row'] [data-permanent-card]")
  .evaluateAll((cards) => cards.map((card) => card.getBoundingClientRect().width));

test("middle row fit: closing the log restores the same ten opponent cards", async ({ page }) => {
  await page.setViewportSize({ width: 1366, height: 1024 });
  await loadBoard(page, 6, "art_crop");
  await expect(page.locator("[data-flex-zone='actionRail']")).toBeVisible();
  await settledGeometry(page);
  const original = await opponentFaceWidths(page);
  expect(original).toHaveLength(10);
  await openLog(page);
  await settledGeometry(page);
  const narrowed = await opponentFaceWidths(page);
  expect(narrowed).toHaveLength(10);
  expect(Math.min(...narrowed)).toBeGreaterThanOrEqual(44);
  expect(narrowed.some((width, i) => width < original[i])).toBe(true);
  await page.getByRole("region", { name: "Game log panel", exact: true }).getByRole("button", { name: /close/i }).click();
  await settledGeometry(page);
  expect(await opponentFaceWidths(page)).toEqual(original);
});

// A shrink-to-fit mechanism driven by a ResizeObserver can oscillate: shrink,
// fits, relax, overflow, shrink again - the lead's concern once the earlier
// self-trigger bug (51f7914d67) was found and fixed. Wraps the real
// ResizeObserver (not app code) to count callback invocations, and samples
// the settled fit value every 500ms for 2s: a genuinely settled mechanism
// should produce near-zero further callbacks and at most one more fit
// change (settledGeometry's own 3x300ms-apart-match loop may still be
// mid-stream on the very last sample it accepts).
test.describe("middle row fit: stable after settle, no unbounded ResizeObserver churn", () => {
  test.use({ viewport: { width: 1024, height: 768 } });
  test("1024x768, 6 seats, log open", async ({ page }) => {
    await page.addInitScript(() => {
      const Native = window.ResizeObserver;
      (window as unknown as { __roCallbacks: number }).__roCallbacks = 0;
      window.ResizeObserver = class extends Native {
        constructor(callback: ResizeObserverCallback) {
          super((entries, observer) => {
            (window as unknown as { __roCallbacks: number }).__roCallbacks++;
            callback(entries, observer);
          });
        }
      };
    });
    await loadBoard(page, 6, "art_crop");
    await expect(page.locator("[data-flex-zone='actionRail']")).toBeVisible({ timeout: 30_000 });
    await openLog(page);
    await settledGeometry(page);
    // The first row in DOM order need not be the constrained one. Give
    // one opponent a narrow track and prove full size overflows it before
    // measuring stability. The containment test covers unmodified columns.
    const row = page.getByTestId("player-area-1").locator("[data-middle-row-fit]");
    const naturalOverflow = await row.evaluate((element: HTMLElement) => {
      element.style.maxWidth = "160px";
      const saved = element.style.getPropertyValue("--middle-row-fit");
      element.style.setProperty("--middle-row-fit", "1");
      const overflow = element.scrollWidth - element.clientWidth;
      element.style.setProperty("--middle-row-fit", saved);
      return overflow;
    });
    expect(naturalOverflow).toBeGreaterThan(1);
    await settledGeometry(page);
    const readFit = async () => {
      const { fit, overflow } = await row.evaluate((element) => ({
        fit: Number(element.getAttribute("data-middle-row-fit")),
        overflow: element.scrollWidth - element.clientWidth,
      }));
      expect(overflow).toBeLessThanOrEqual(1);
      return fit;
    };
    await page.evaluate(() => { (window as unknown as { __roCallbacks: number }).__roCallbacks = 0; });
    const samples: number[] = [await readFit()];
    for (let i = 0; i < 4; i++) {
      await page.waitForTimeout(500);
      samples.push(await readFit());
    }
    for (const fit of samples) {
      expect(fit).toBeGreaterThan(0);
      expect(fit).toBeLessThan(1);
    }
    const changes = samples.slice(1).filter((value, i) => value !== samples[i]).length;
    expect(changes, `middleRowFit should be stable after settle; samples over 2s: ${JSON.stringify(samples)}`).toBeLessThanOrEqual(1);
    const callbacks = await page.evaluate(() => (window as unknown as { __roCallbacks: number }).__roCallbacks);
    expect(callbacks, "ResizeObserver callback count over the same 2s window should stay bounded, not churn unboundedly").toBeLessThan(20);
  });
});

// Nothing shrinks where the row already fits (item 3 option 3, 2026-12-14):
// middleRowFit must stay exactly 1 at seat counts/sizes with plenty of
// column room, both before and after the fix (it is a no-op there either
// way - this guards against the mechanism itself becoming eager).
test.describe("middle row fit: unchanged where the row already fits", () => {
  for (const [width, height, seats] of [[1920, 1080, 6], [1366, 1024, 2], [1366, 1024, 4]] as const) {
    test.describe(`${width}x${height} ${seats} seats`, () => {
      test.use({ viewport: { width, height }, hasTouch: width <= 1366 });
      test("middleRowFit stays 1", async ({ page }) => {
        await loadBoard(page, seats, "art_crop");
        await expect(page.locator("[data-flex-zone='actionRail']")).toBeVisible({ timeout: 30_000 });
        await openLog(page);
        await settledGeometry(page);
        const fits = await page.evaluate(() =>
          Array.from(document.querySelectorAll<HTMLElement>("[data-middle-row-fit]"))
            .map((el) => Number(el.getAttribute("data-middle-row-fit"))));
        expect(fits.length, "expected at least one Middle Row on the page").toBeGreaterThan(0);
        for (const fit of fits) expect(fit, "middleRowFit should stay 1 where the row already fits").toBe(1);
      });
    });
  }
});
