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

function boardState(seats: number, oneRow = false, crowded = 0, creatures = 1, piles = false, bearPile = false, melded = false) {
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
  { oneRow = false, railScale = 1, crowded = 0, creatures = 1, collapseSupport = "auto", supportLeft = false, piles = false, bearPile = false, melded = false } = {}) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ layout, display, railScale, collapseSupport, supportLeft }) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0,
        boardBackground: "none", battlefieldCardDisplay: display, cardSize: "medium",
        commandZoneDisplay: "inline", collapseSupport, multiplayerBoardLayout: layout,
        multiplayerSplitLayoutNudgeDismissed: true, priorityPassingMode: "FullControl",
        logPanelLastChoice: "closed", dismissedFlowHelpNudge: true,
        dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
        ...(railScale === 1 && !supportLeft ? {} : { flexLayout: {
          activePreset: "custom", widgets: {}, opponentHudByTableSize: {}, scales: { actionRail: railScale }, cellAlign: supportLeft ? { support: "left" } : {},
        } }),
      },
    }));
  }, { layout: seats === 2 ? "focused" : "split", display, railScale, collapseSupport, supportLeft });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(boardState(seats, oneRow, crowded, creatures, piles, bearPile, melded)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
}

const traySelector = "[data-combat-phase-indicator]";
// The two actions are picked by accessible name: the primary's text also carries its aria-hidden hint.
async function markPrimaryActions(page: Page) {
  for (const name of ["Go to Combat", "End turn"]) {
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
    primaryActions: controls.filter((button) => button.name === "Go to Combat" || button.name === "End turn")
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
  primaryActions: ["End turn", "Go to Combat"],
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
  ["a crowded support row", 1024, 768, { crowded: 20, collapseSupport: "off" }],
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
    await page.addStyleTag({ content: "[data-player-hand] { transform: translate(-120px, -30px); }" });
    // A resize places it again, against the hand where it now is.
    await page.setViewportSize({ width: width - 1, height });
    await page.setViewportSize({ width, height });
    await expect.poll(() => page.evaluate(() => parseFloat(document.querySelector<HTMLElement>("[data-rail-yield] [data-player-hud-anchor]")!.style.getPropertyValue("--rail-drop")))).toBeLessThan(0);
    await expect.poll(() => page.evaluate(() => Number(document.querySelector<HTMLElement>("[data-rail-yield]")!.parentElement!.style.zoom || 1))).toBeLessThan(1);
    await expect.poll(() => plateClearance(page)).toEqual({ offScreen: 0, onCards: 0, onHand: 0 });
  });
}

test("1024x768 with the log open: 2× rail fits, detaches and returns without shrinking cards", async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 768 });
  await loadBoard(page, 2, "art_crop");
  await openLog(page);
  await expect.poll(() => geometry(page)).toMatchObject({ ...expectedClearance, phaseStops: 0 });
  const before = await geometry(page);
  await page.keyboard.press("Control+Shift+L");
  // The lands/support seam is not dragged here: at this size it does not follow the pointer on main either (probe: 2 of 2 runs),
  // so that claim is not this PR's to make.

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
  // On the narrow rail the enlargement stops short of the battlefield, and at this size the
  // two-row panel leaves little room above it, so the grip's 2x barely grows the rail.
  await expect.poll(() => rail.evaluate((element) => {
    const { transform } = getComputedStyle(element);
    const { a, e, f } = new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
    // Never shrunk, and held well under the 2x the grip asked for.
    return [a >= 1 && a < 1.2, e, f];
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
  // The board makes room where the player put the rail.
  await expect.poll(async () => (await geometry(page)).railOverlaps).toEqual([]);
  await dragRail(46, 65);
  await expect.poll(translation).toEqual([0, 0]);
  await page.keyboard.press("Escape");
  await checkScaledDock();

  // Below the desktop layout the narrow rail's limit no longer applies: the saved enlargement comes back.
  await page.setViewportSize({ width: 900, height: 768 });
  await expect.poll(() => rail.evaluate((element) => {
    const { transform } = getComputedStyle(element);
    return new DOMMatrixReadOnly(transform === "none" ? undefined : transform).a;
  })).toBeGreaterThan(1.5);
});

test("1366x1024 with the log open: the enlarged rail follows a row the layout editor moves", async ({ page }) => {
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
  // The support cell comes last in the row. Only its alignment class changes: nothing resizes or mounts.
  // A bare click event: the enlarged rail can sit over the cell's control, and no pointer
  // movement should give the rail any other reason to look again.
  const alignSupport = (side: "left" | "right") =>
    ownArea.getByRole("button", { name: new RegExp(`align ${side}`, "i") }).last().dispatchEvent("click");
  for (const [side, low, high] of [["left", 1.5, 2], ["right", 1, 1.35], ["left", 1.5, 2]] as const) {
    // Let the page's own delayed second look (500ms) pass, so only the alignment can cause one.
    await page.waitForTimeout(1500);
    await alignSupport(side);
    await expect.poll(async () => {
      const { scale, moved } = await painted();
      return { follows: scale >= low && scale <= high, moved };
    }, `support ${side}`).toEqual({ follows: true, moved: [0, 0] });
    await expect.poll(async () => (await geometry(page)).controlOverlaps, `support ${side}`).toEqual([]);
  }

  // Decoration that restyles itself every frame holds no card, so it costs no measurement. Each
  // measurement writes the column width to the board, which is what is counted here.
  await page.keyboard.press("Escape");
  await page.evaluate(() => {
    const decoration = document.createElement("div");
    decoration.id = "probe-decoration";
    document.querySelector("[data-game-board-column]")!.append(decoration);
  });
  await page.waitForTimeout(1500);
  expect(await page.evaluate(async () => {
    const { style } = document.querySelector<HTMLElement>("[data-game-board-column]")!;
    const write = style.setProperty.bind(style);
    let measured = 0;
    style.setProperty = (name, value, priority) => {
      if (name === "--corner-column-width") measured += 1;
      write(name, value, priority);
    };
    const decoration = document.getElementById("probe-decoration")!;
    for (let step = 0; step < 30; step += 1) {
      decoration.style.left = `${step}px`;
      await new Promise(requestAnimationFrame);
    }
    style.setProperty = write;
    return measured;
  })).toBe(0);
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

test("moving the lands and support divider adds the row's room for the rail and gives it back", async ({ page }) => {
  await page.setViewportSize({ width: 1366, height: 768 });
  await loadBoard(page, 2, "art_crop", { supportLeft: true });
  await expect(page.locator("[data-rail-yield]").first()).toBeAttached({ timeout: 30_000 });
  await page.keyboard.press("Control+Shift+L");
  const splitter = page.locator("[data-flex-splitter='lands-support']");
  const drag = async (x: number) => {
    const box = (await splitter.boundingBox())!;
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await page.mouse.down();
    await page.mouse.move(x, box.y + box.height / 2, { steps: 10 });
    await page.mouse.up();
  };
  // The row's room for the rail, on whichever side it was made.
  const room = () => page.evaluate(() => {
    const row = document.querySelector<HTMLElement>("[data-rail-yield]:has([data-debug-label='Middle Row'])")!;
    return row.style.paddingLeft || row.style.paddingRight;
  });
  // The support column's share of the row, read apart from the room.
  const supportShare = () => page.evaluate(() => {
    const lands = document.querySelector("[data-testid='player-area-0'] [data-flex-zone='lands-col']")!.getBoundingClientRect().width;
    const support = document.querySelector("[data-testid='player-area-0'] [data-flex-zone='support-col']")!.getBoundingClientRect().width;
    return support / (lands + support);
  });
  // With the rail in its corner the row's cards end above it, so nothing needs room. Bring the rail up level with the row,
  // over the support cards as they sit with the divider far left. The room then goes on the row's left, away from the
  // command dock at its right end. With the divider far right those support cards are at the row's far end and the lands
  // at its start, both clear of the rail: the room must be given back.
  await drag(200);
  await expect.poll(supportShare, "divider at 200: split").toBeGreaterThan(0.5);
  const firstSupport = (await page.locator("[data-testid='player-area-0'] [data-flex-zone='support-col'] [data-permanent-card]").first().boundingBox())!;
  const row = (await page.locator("[data-rail-yield]:has([data-debug-label='Middle Row'])").boundingBox())!;
  const rail = (await page.locator("[data-mobile-action-right]").boundingBox())!;
  const panel = page.locator("[data-mobile-action-right] .corner-action-panel");
  const from = (await panel.boundingBox())!;
  // Where the panel must go for the rail's left edge to sit just inside the first support card.
  const panelX = firstSupport.x + 20 + (from.x - rail.x) + from.width / 2;
  await page.mouse.move(from.x + from.width / 2, from.y + 12);
  await page.mouse.down();
  await page.mouse.move(panelX, row.y + row.height / 2 - from.height / 2 + 12, { steps: 12 });
  await page.mouse.up();
  for (const [x, padded] of [[200, true], [1360, false], [200, true]] as const) {
    await drag(x);
    // The split moves first: dragging right narrows the support column, dragging left widens it.
    await expect.poll(supportShare, `divider at ${x}: split`)[x > 683 ? "toBeLessThan" : "toBeGreaterThan"](0.5);
    await expect.poll(async () => (await room()) !== "", `divider at ${x}: room for the rail`).toBe(padded);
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
    const from = (await panel.boundingBox())!;
    await page.keyboard.press("Control+Shift+L");
    await page.mouse.move(from.x + from.width / 2, from.y + 12);
    await page.mouse.down();
    await page.mouse.move(x, y - from.height / 2 + 12, { steps: 12 });
    await page.mouse.up();
    await page.keyboard.press("Control+Shift+L");
  };
  // First out of everyone's way, up the board: where the support card sits with nothing to clear.
  await drag(400, 200);
  await expect.poll(async () => (await geometry(page)).railOverlaps).toEqual([]);
  await page.waitForTimeout(1500);
  const supportAt = (await support.boundingBox())!;
  // Then onto the Forest.
  await drag(card.x + card.width / 2, card.y + card.height / 2);
  // Premise: it moved to the left half.
  const to = (await panel.boundingBox())!;
  expect(to.x + to.width).toBeLessThan(1366 / 2);
  await expect.poll(async () => (await geometry(page)).railOverlaps).toEqual([]);
  const after = (await support.boundingBox())!;
  expect([Math.round(after.x), Math.round(after.y), Math.round(after.width)]).toEqual([Math.round(supportAt.x), Math.round(supportAt.y), Math.round(supportAt.width)]);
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

// The slim-bar hand strip overlaps the bottom of the viewer's lowest row. That row draws main's badge above the card,
// clear of the hand strip, so the strip never covers the control that expands the pile.
for (const hasTouch of [false, true] as const) {
  test.describe(`viewer's lowest land pile, ${hasTouch ? "touch" : "mouse"}`, () => {
    test.use({ hasTouch });
    for (const [width, height] of [[1024, 768], [1366, 768], [1920, 1080]] as const) {
      test(`${width}x${height}: the land pile's count takes the tap and expands its group`, async ({ page }) => {
        await page.setViewportSize({ width, height });
        await loadBoard(page, 2, "art_crop", { piles: true });
        const lands = page.locator("[data-testid='player-area-0'] [data-flex-zone='lands-col']");
        const badge = lands.getByRole("button", { name: /^Expand .* group$/ }).first();
        await expect(badge).toBeVisible({ timeout: 30_000 });
        await expect.poll(() => badge.evaluate((button) => {
          const box = button.getBoundingClientRect();
          return button.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2));
        }), "the hand strip does not intercept the badge's centre").toBe(true);
        const box = (await badge.boundingBox())!;
        const centre = { x: box.x + box.width / 2, y: box.y + box.height / 2 };
        if (hasTouch) await page.touchscreen.tap(centre.x, centre.y);
        else await page.mouse.click(centre.x, centre.y);
        await expect(lands.getByRole("button", { name: /^Collapse .* group$/ })).toBeVisible();
      });
    }
  });
}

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
  const context = await browser.newContext({ hasTouch: true, viewport: { width: 568, height: 320 } });
  const page = await context.newPage();
  await loadBoard(page, 2, "art_crop", { creatures: 5, melded: true });
  const cards = page.locator("[data-rail-padded] [data-battlefield-row='creatures'] [data-permanent-card]");
  await expect(cards).toHaveCount(6, { timeout: 30_000 });
  // At this size the row takes the floor: its lines scroll inside their own band.
  const row = page.locator("[data-rail-padded] [data-battlefield-row='creatures']");
  expect(await row.evaluate((r) => [getComputedStyle(r).overflowY, r.getBoundingClientRect().height <= r.parentElement!.getBoundingClientRect().height + 0.5])).toEqual(["auto", true]);
  await expectOwnTaps(page, cards, [[-16, -18], [16, -18], [-16, 18], [16, 18]]);
  await context.close();
});
