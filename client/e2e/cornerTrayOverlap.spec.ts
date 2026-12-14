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

function boardState(seats: number, oneRow = false) {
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
    if (!oneRow) {
      if (seat === 0) add(sorin, seat, "Battlefield");
      add(commander, seat, "Command");
    }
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

async function loadBoard(page: Page, seats: number, display: "full_card" | "art_crop",
  { oneRow = false, railScale = 1 } = {}) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ layout, display, railScale }) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0,
        boardBackground: "none", battlefieldCardDisplay: display, cardSize: "medium",
        commandZoneDisplay: "inline", multiplayerBoardLayout: layout,
        multiplayerSplitLayoutNudgeDismissed: true, priorityPassingMode: "FullControl",
        logPanelLastChoice: "closed", dismissedFlowHelpNudge: true,
        dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
        ...(railScale === 1 ? {} : { flexLayout: {
          activePreset: "custom", widgets: {}, opponentHudByTableSize: {}, scales: { actionRail: railScale },
        } }),
      },
    }));
  }, { layout: seats === 2 ? "focused" : "split", display, railScale });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(boardState(seats, oneRow)));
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
  const visible = (selector: string, sample = [0.5]) => Array.from(document.querySelectorAll(selector)).flatMap((element) => {
    const { x, y, width, height, right, bottom } = element.getBoundingClientRect();
    const style = getComputedStyle(element);
    if (!width || !height || style.visibility === "hidden" || Number(style.opacity) === 0) return [];
    return [{
      name: element.getAttribute("data-object-id") ?? element.getAttribute("data-probe-action") ?? element.getAttribute("aria-label") ?? element.textContent?.trim(),
      group: element.getAttribute("data-grouped-ids"),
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
    localCards: cards.flatMap((card) => {
      if (creatureLauncher && overviewIds.includes(card.name ?? null)) return [];
      if (!card.inside || !card.hit) return [];
      if (card === creatureLauncher) return overviewIds;
      return card.group?.split(" ") ?? [card.name];
    }).sort(),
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
}, traySelector));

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
        // Only the 4K split fixture starts with less than one line of support
        // height (292px for a 299px face). Its drawer must own both IDs.
        if (width === 3840 && seats === 4) {
          await expect(support.getByRole("button", { name: "Open support drawer (2 permanents)" }))
            .toHaveAttribute("data-grouped-ids", "3 4");
          await expect(support.locator("[data-permanent-card]")).toHaveCount(0);
        } else {
          await expect(support.locator("[data-permanent-card]")).toHaveCount(2);
        }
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

test.use({ hasTouch: true });

test("1024x768 with the log open: the enlarged rail fits, detaches and returns to its reserved track", async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 768 });
  await loadBoard(page, 2, "art_crop");
  await openLog(page);
  await expect.poll(() => geometry(page)).toMatchObject({ ...expectedClearance, phaseStops: 0 });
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
  const checkScaledDock = async () => {
    await expect.poll(() => rail.evaluate((element) => {
      const { a, e, f } = new DOMMatrixReadOnly(getComputedStyle(element).transform);
      const field = document.querySelector('[data-flex-zone="battlefield"]')!.getBoundingClientRect();
      const bar = document.querySelector("[data-player-bar-slot]")!;
      const css = getComputedStyle(bar);
      return {
        enlarged: a > 1 && a < 2,
        moved: [e, f],
        clear: element.getBoundingClientRect().left >= field.right,
        barFits: bar.clientWidth - parseFloat(css.paddingLeft) - parseFloat(css.paddingRight) >= 265,
      };
    })).toEqual({ enlarged: true, moved: [0, 0], clear: true, barFits: true });
    await expect.poll(() => geometry(page)).toMatchObject({ ...expectedClearance, phaseStops: 0 });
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
  await dragRail(46, 65);
  await expect.poll(translation).toEqual([0, 0]);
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
  await page.keyboard.press("Control+Shift+L");
  const ownArea = page.getByTestId("player-area-0");
  const painted = () => rail.evaluate((element) => {
    const { transform } = getComputedStyle(element);
    const { a, e, f } = new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
    return { scale: a, moved: [e, f] };
  });
  // The editor moves the support card *inside* the field. No card position
  // should change the reserved track or the scale that fits beside it.
  const support = ownArea.locator("[data-flex-zone='support-col'] [data-permanent-card]");
  for (const side of ["left", "right", "left"]) {
    await ownArea.getByRole("button", { name: new RegExp(`align ${side}`, "i") }).last().click();
    await expect.poll(() => support.evaluate((card, side) => {
      const cell = card.closest("[data-flex-zone='support-col']")!.getBoundingClientRect();
      const bounds = card.getBoundingClientRect();
      const center = bounds.left + bounds.width / 2;
      return side === "left" ? center < cell.left + cell.width / 2 : center > cell.left + cell.width / 2;
    }, side)).toBe(true);
    await expect.poll(painted, `support ${side}`).toEqual({ scale: 2, moved: [0, 0] });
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
