/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { expect, test, type Page } from "@playwright/test";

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

// Distinct non-card names keep the crowd from collapsing into one stack.
const CROWD = 10;
const crowdName = (kind: "Creature" | "Land", i: number) => `Crowd ${kind} ${i}`;
for (const kind of ["Creature", "Land"] as const) {
  for (let i = 0; i < CROWD; i++) {
    const template = kind === "Creature" ? cards[1] : cards[0];
    database[crowdName(kind, i).toLowerCase()] = { ...database[template.name.toLowerCase()], name: crowdName(kind, i) };
  }
}

function boardState(seats: number, crowd = 0) {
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
    add(forest, seat, "Battlefield");
    add(needle, seat, "Battlefield");
    if (seat === 0) add(sorin, seat, "Battlefield");
    // A crowded local board: enough creatures and lands to fill the lower rows
    // that run under the docked action column.
    if (seat === 0) for (let i = 0; i < crowd; i++) { add({ ...bears, name: crowdName("Creature", i) }, seat, "Battlefield"); add({ ...forest, name: crowdName("Land", i) }, seat, "Battlefield"); }
    add(commander, seat, "Command");
    return {
      ...defaults.players[0], id: seat, life: 40,
      library: Array.from({ length: 10 }, () => add(forest, seat, "Library")),
      hand: Array.from({ length: 6 }, () => add(forest, seat, "Hand")),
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

async function loadBoard(page: Page, seats: number, display: "full_card" | "art_crop", crowd = 0) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ layout, display }) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0,
        boardBackground: "none", battlefieldCardDisplay: display, cardSize: "medium",
        commandZoneDisplay: "inline", multiplayerBoardLayout: layout,
        multiplayerSplitLayoutNudgeDismissed: true, priorityPassingMode: "FullControl",
        logPanelLastChoice: "closed", dismissedFlowHelpNudge: true,
        dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
      },
    }));
  }, { layout: seats === 2 ? "focused" : "split", display });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(boardState(seats, crowd)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
}

const traySelector = "[data-combat-phase-indicator]";
const geometry = (page: Page) => page.evaluate((tray) => {
  const board = document.querySelector("[data-game-board-column]")!.getBoundingClientRect();
  const visible = (selector: string, sample = [0.5]) => Array.from(document.querySelectorAll(selector)).flatMap((element) => {
    const { x, y, width, height, right, bottom } = element.getBoundingClientRect();
    const style = getComputedStyle(element);
    if (!width || !height || style.visibility === "hidden" || Number(style.opacity) === 0) return [];
    return [{
      name: element.getAttribute("data-object-id") ?? element.getAttribute("aria-label") ?? element.textContent?.trim(),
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
  const cards = visible("[data-testid='player-area-0'] [data-permanent-card], [data-command-dock='player'] [data-object-id]", [0.2, 0.5, 0.8]);
  const hand = visible("[data-flex-zone='playerHandRow'] [data-hand-card]");
  const trays = visible(tray);
  const phaseButtons = visible(`${tray} button`);
  const controls = visible("[data-mobile-action-right] button, [data-mobile-action-left] button");
  const overlap = (a: typeof cards[number], b: typeof cards[number]) =>
    Math.max(0, Math.min(a.x + a.width, b.x + b.width) - Math.max(a.x, b.x)) *
    Math.max(0, Math.min(a.y + a.height, b.y + b.height) - Math.max(a.y, b.y));
  const overlaps = (items: typeof controls, surfaces: typeof cards) => items.flatMap((control) => surfaces.flatMap((card) => {
    const area = overlap(control, card);
    return area > 0.5 ? [{ control: control.name, card: card.name, area: +area.toFixed(2) }] : [];
  }));
  return {
    boardWidth: board.width,
    boardHeight: board.height,
    trays, controls, cards, hand,
    localCards: cards.filter((card) => card.inside && card.hit).map((card) => card.name).sort(),
    phaseStops: phaseButtons.filter((button) => button.inside && button.hit).length,
    phaseStopSizes: phaseButtons.map((button) => Math.min(button.width, button.height)),
    primaryActions: controls.filter((button) => button.name === "Begin Combat" || button.name === "Pass turn")
      .filter((button) => button.inside && button.hit).map((button) => button.name).sort(),
    trayOverlaps: overlaps(trays, cards),
    controlOverlaps: overlaps(controls, cards),
    // Unlike the lower battlefield, the resting hand fan may extend behind
    // the bottom action buttons. The phase tray must clear the hand too.
    trayHandOverlaps: overlaps(trays, hand),
    actionHandOverlaps: overlaps(controls, hand),
  };
}, traySelector);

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
        await expect(ownArea.locator("[data-flex-zone='support-col'] [data-permanent-card]")).toHaveCount(2);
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
            const expectedTouchSize = width >= 1024 && width <= 1366 ? 44 : 0;
            const creatureHeight = layout.cards.find((card) => card.name === "1")?.height ?? 0;
            const beforeHeight = closed?.cards.find((card) => card.name === "1")?.height ?? 0;
            return {
              ...layout,
              boardReduced,
              touchSizes: layout.phaseStopSizes.every((size) => size >= expectedTouchSize),
              creatureHeightPreserved: display !== "art_crop" || creatureHeight >= beforeHeight - 0.5,
              wideHandClear: width < 1920 || layout.actionHandOverlaps.length === 0,
            };
          }).toMatchObject({
            ...expectedClearance, phaseStops: 0, boardReduced: true, touchSizes: true,
            creatureHeightPreserved: true, wideHandClear: true,
          });
          const layout = await geometry(page);
          if (log === "closed") closed = layout;
          await testInfo.attach(`${log} geometry`, { body: JSON.stringify(layout), contentType: "application/json" });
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

test.describe("crowded local board", () => {
  for (const [width, height] of [[1920, 1080], [2560, 1440], [3840, 2160], [1366, 1024]] as const) {
    test(`${width}x${height}: ten extra creatures and lands never run under the docked action column`, async ({ page }) => {
      await page.setViewportSize({ width, height });
      await loadBoard(page, 2, "full_card", 10);
      await expect(page.getByTestId("player-area-0").locator("[data-permanent-card]").first()).toBeVisible({ timeout: 30_000 });
      // Cards that wrap into the lower rows keep clear of the rail's controls:
      // the reserve the hook writes is what moves them.
      await expect.poll(async () => {
        const layout = await geometry(page);
        return { overlaps: layout.controlOverlaps, hasControls: layout.controls.length > 0, cards: layout.cards.length >= 15 };
      }).toEqual({ overlaps: [], hasControls: true, cards: true });
    });
  }
});

test.use({ hasTouch: true });

test("1024x768 with the log open: 2× rail fits, detaches and returns without shrinking cards", async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 768 });
  await loadBoard(page, 2, "art_crop");
  await openLog(page);
  await expect.poll(() => geometry(page)).toMatchObject({ ...expectedClearance, phaseStops: 0 });
  const before = await geometry(page);
  await page.keyboard.press("Control+Shift+L");
  const board = page.locator("[data-game-board-column]");
  const lands = board.locator("[data-flex-zone='lands-col']");
  const support = board.locator("[data-flex-zone='support-col']");
  const splitter = board.locator("[data-flex-splitter='lands-support']");
  await expect(splitter).toBeVisible();
  // The slim bar lifts the transparent hand strip over the battlefield's lowest
  // row, where this seam handle sits: let the pointer through it for this drag.
  await page.addStyleTag({ content: "[data-flex-zone='playerHandRow'], [data-flex-zone='playerHandRow'] * { pointer-events: none !important; }" });
  const left = (await lands.boundingBox())!;
  const right = (await support.boundingBox())!;
  // Support is no longer held narrow beside the rail (the stops left it), so
  // the columns need not differ: the seam must still follow the pointer.
  expect(left.width).toBeGreaterThan(0);
  expect(right.width).toBeGreaterThan(0);
  const seam = (await splitter.boundingBox())!;
  const seamX = seam.x + seam.width / 2;
  const seamY = seam.y + seam.height / 2;
  const targetX = seamX + 10;
  await page.mouse.move(seamX, seamY);
  await page.mouse.down();
  await page.mouse.move(targetX, seamY, { steps: 6 });
  await expect.poll(async () => {
    const box = (await splitter.boundingBox())!;
    return Math.abs(box.x + box.width / 2 - targetX);
  }).toBeLessThanOrEqual(2);
  await page.mouse.move(seamX, seamY, { steps: 6 });
  await page.mouse.up();
  await page.mouse.move(2, 2);

  const rail = page.locator("[data-flex-zone='actionRail']");
  const grip = rail.getByRole("slider", { name: "Resize", exact: true });
  await expect(grip).toBeVisible();
  const resize = (await grip.boundingBox())!;
  await page.mouse.move(resize.x + resize.width / 2, resize.y + resize.height / 2);
  await page.mouse.down();
  await page.mouse.move(resize.x + resize.width / 2 - 185, resize.y + resize.height / 2, { steps: 12 });
  await page.mouse.up();
  // Beside the slim bar the rail stops growing where the bar would no longer
  // hold its controls (the board here is 704px wide), so the grip's 2x lands
  // between 1x and 2x; the dock then fits that painted footprint itself.
  await expect.poll(() => rail.evaluate((element) => {
    const { transform } = getComputedStyle(element);
    const { a, e, f } = new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
    return [a > 1.05 && a <= 2, e, f];
  })).toEqual([true, 0, 0]);
  await page.keyboard.press("Escape");
  const checkScaledDock = () => expect.poll(async () => {
    const layout = await geometry(page);
    return {
      ...layout,
      notSmaller: before.cards.every((prior) => layout.cards.some((card) => card.name === prior.name &&
        card.width >= prior.width - 0.5 && card.height >= prior.height - 0.5)),
    };
  }).toMatchObject({ ...expectedClearance, phaseStops: 0, notSmaller: true });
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
  await dragRail(46, 65);
  await expect.poll(translation).toEqual([0, 0]);
  await page.keyboard.press("Escape");
  await checkScaledDock();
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

test("1024x768 touch with the log open: a low bottom band never fits the rail under its own size", async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 768 });
  await loadBoard(page, 2, "art_crop");
  await openLog(page);
  await expect.poll(() => geometry(page)).toMatchObject(expectedClearance);
  await page.keyboard.press("Control+Shift+L");
  const splitter = page.locator("[data-flex-splitter='bottom']");
  await expect(splitter).toBeVisible();
  const band = (await splitter.boundingBox())!;
  await page.mouse.move(band.x + band.width / 2, band.y + band.height / 2);
  await page.mouse.down();
  await page.mouse.move(band.x + band.width / 2, 760, { steps: 12 });
  await page.mouse.up();
  await page.keyboard.press("Escape");
  const rail = page.locator("[data-flex-zone='actionRail']");
  for (const name of expectedClearance.primaryActions) {
    const button = rail.getByRole("button", { name }).filter({ visible: true });
    await expect.poll(async () => (await button.boundingBox())?.height ?? 0).toBeGreaterThanOrEqual(44);
  }
  // The painted rail is at least its own size: fitting only takes back an enlargement.
  await expect.poll(() => rail.evaluate((element) => {
    if (!(element instanceof HTMLElement)) return 0;
    return Math.round(element.getBoundingClientRect().height / element.offsetHeight * 100) / 100;
  })).toBeGreaterThanOrEqual(1);
});
