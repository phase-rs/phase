/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { expect, test, type Page, type Locator } from "@playwright/test";
import { dblclickVisibleHandCard } from "./handCardClick.ts";
import { expectReach44 } from "./hitTargetReach";
import { openOnlineFixture } from "./onlineGameFixture";
import { watchLayoutSettle } from "./layoutSettle";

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

function boardState(seats: number, oneRow = false, crowded = 0, creatures = 1, piles = false, bearPile = false, melded = false, zonePiles = false) {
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
      graveyard: zonePiles && seat === 0 ? [add(forest, seat, "Graveyard")] : [],
      library: Array.from({ length: 10 }, () => add(forest, seat, "Library")),
      hand: Array.from({ length: 6 }, () => add(forest, seat, "Hand")),
    };
  });
  if (zonePiles) add(forest, 0, "Exile");
  return {
    ...defaults,
    format_config: { ...saved.format_config, max_players: seats },
    players, seat_order: seatOrder, next_object_id: id, turn_number: 2,
    priority_passing_modes: { 0: "FullControl" },
    objects: Object.fromEntries(objects.map((object) => [object.id, object])),
    battlefield: objects.filter((object) => object.zone === "Battlefield").map((object) => object.id),
    exile: objects.filter((object) => object.zone === "Exile").map((object) => object.id),
    command_zone: objects.filter((object) => object.zone === "Command").map((object) => object.id),
  };
}

/** Five different spells on the stack, Sorin's emblem and one row of commander damage in the
 *  viewer's command zone: a full dock beside a full stack. */
function withFullStack(state: ReturnType<typeof boardState>) {
  const objects = { ...state.objects } as Record<string, SavedCard & { id: number; zone: string; owner: number }>;
  let next = state.next_object_id;
  const bear = Object.values(objects).find((object) => object.zone === "Battlefield" && object.owner === 0)!;
  const sorinCard = Object.values(objects).find((object) => object.name === "Sorin, Lord of Innistrad")!;
  const stack = CREATURE_NAMES.map((name) => {
    const id = next++;
    objects[id] = { ...bear, id, zone: "Stack", name, base_name: name, owner: 0, controller: 0 } as never;
    return { id, source_id: id, controller: 0, kind: { type: "Spell", data: { card_id: id } } };
  });
  const emblem = next++;
  objects[emblem] = { ...sorinCard, id: emblem, zone: "Command", owner: 0, controller: 0, is_emblem: true,
    card_types: { supertypes: [], core_types: [], subtypes: [] } } as never;
  const opposing = Object.values(objects).find((object) => object.zone === "Command" && object.owner === 1)!;
  return {
    ...state, objects, next_object_id: next, stack,
    command_zone: [...state.command_zone, emblem],
    commander_damage: [{ player: 0, commander: opposing.id, damage: 3 }],
  };
}

async function loadBoard(page: Page, seats: number, display: "full_card" | "art_crop",
  { oneRow = false, railScale = 1, crowded = 0, creatures = 1, collapseSupport = "auto", supportLeft = false, piles = false, bearPile = false, melded = false, commandZone = "inline", fullStack = false, railOffset = null as { dx: number; dy: number } | null, preservePreferences = false, zonePiles = false } = {}) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ layout, display, railScale, collapseSupport, supportLeft, commandZone, railOffset, preservePreferences }) => {
    if (preservePreferences && localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0,
        boardBackground: "none", battlefieldCardDisplay: display, cardSize: "medium",
        commandZoneDisplay: commandZone, collapseSupport, multiplayerBoardLayout: layout,
        multiplayerSplitLayoutNudgeDismissed: true, priorityPassingMode: "FullControl",
        logPanelLastChoice: "closed", dismissedFlowHelpNudge: true,
        dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
        ...(railScale === 1 && !supportLeft && !railOffset ? {} : { flexLayout: {
          activePreset: "custom", widgets: railOffset ? { actionRail: railOffset } : {}, opponentHudByTableSize: {}, scales: { actionRail: railScale }, cellAlign: supportLeft ? { support: "left" } : {},
        } }),
      },
    }));
  }, { layout: seats === 2 ? "focused" : "split", display, railScale, collapseSupport, supportLeft, commandZone, railOffset, preservePreferences });
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/");
  const state = boardState(seats, oneRow, crowded, creatures, piles, bearPile, melded, zonePiles);
  await importBoardState(page, fullStack ? withFullStack(state) : state);
}

async function importBoardState(page: Page, state: ReturnType<typeof boardState>) {
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(state));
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

const geometry = async (page: Page, divider = false) => (await markPrimaryActions(page), page.evaluate(({ tray, divider }) => {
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
  // The commander in the rail's home is one of the rail's own parts, so the rail is not measured against it.
  const boardCards = visible("[data-testid='player-area-0'] [data-permanent-card], [data-command-dock='player'] [data-object-id]:not([data-commander-home] *)", [0.2, 0.5, 0.8]);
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
  let split;
  if (divider) {
    const row = document.querySelector<HTMLElement>("[data-rail-yield]:has([data-debug-label='Middle Row'])")!;
    const lands = document.querySelector("[data-testid='player-area-0'] [data-flex-zone='lands-col']")!.getBoundingClientRect().width;
    const support = document.querySelector("[data-testid='player-area-0'] [data-flex-zone='support-col']")!.getBoundingClientRect().width;
    split = { share: support / (lands + support), padding: row.style.paddingLeft || row.style.paddingRight };
  }
  return {
    split,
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
    // Everything the rail draws, not just its buttons: status line, hand badge, panel and the commander's home.
    railOverlaps: overlaps(visible("[data-flex-zone='actionRail'] [data-testid='turn-status-line'], " +
      "[data-mobile-action-right] button, .corner-action-panel, [data-flex-zone='actionRail'] [data-combat-phase-indicator], " +
      "[data-commander-home] [data-command-dock]"), boardCards),
  };
}, { tray: traySelector, divider }));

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
        await expect(page.locator("[data-command-dock='player'] [data-object-id]")).toBeVisible({ timeout: 30_000 });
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
            // The steps may sit in group tiles, or all behind one tile: each of those is a target of its own.
            const bar = page.locator("[data-player-bar-layout]");
            await expectReach44(bar.locator("button[data-phase], button[data-phase-group]").or(bar.getByRole("button", { name: /Open phase stop settings\.$/ })).filter({ visible: true }));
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
    return Array.from(document.querySelectorAll("[data-rail-yield] :is([data-zone-summary], [data-command-dock] [data-object-id]:not([data-commander-home] *))"), (tile) => tile.getBoundingClientRect())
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
      onCards: on("[data-testid='player-area-0'] [data-permanent-card], [data-command-dock='player'] [data-object-id]:not([data-commander-home] *)"),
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
  // On the narrow rail the enlargement stops short of the battlefield, so the grip's 2x grows
  // the rail only as far as the room above the panel allows.
  const railScale = () => rail.evaluate((element) => {
    const { transform } = getComputedStyle(element);
    const { a, e, f } = new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
    return { a: Math.round(a * 1000) / 1000, e, f };
  });
  await expect.poll(railScale).toMatchObject({ e: 0, f: 0 });
  // Never shrunk, and held under the 1.5x it reaches below the desktop layout, where the limit
  // does not apply (checked at the end).
  await expect.poll(async () => {
    const { a } = await railScale();
    return a >= 1 && a < 1.5 ? "held" : a;
  }).toBe("held");
  await page.keyboard.press("Escape");
  const checkScaledDock = () => expect.poll(async () => {
    const layout = await geometry(page);
    return {
      ...layout,
      notSmaller: before.cards.every((prior) => layout.cards.some((card) => card.name === prior.name &&
        card.width >= prior.width - 0.5 && card.height >= prior.height - 0.5)),
    };
    // Docked and enlarged: nothing the rail draws, the commander's home included, is over a card.
  }).toMatchObject({ ...expectedClearance, phaseStops: 0, notSmaller: true, railOverlaps: [] });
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
    // Hovering waits until the handle holds still and is what lies under the pointer.
    await splitter.hover();
    await page.mouse.down();
    const box = (await splitter.boundingBox())!;
    await page.mouse.move(x, box.y + box.height / 2, { steps: 10 });
    await page.mouse.up();
  };
  const reserve = await watchLayoutSettle(page, 450);
  // The split moves first. A new pass during the geometry read invalidates the sample.
  const settled = async (wide: boolean, padded: boolean) => {
    let last = "";
    let since = 0;
    await expect.poll(async () => {
      const layout = await reserve.sample(() => geometry(page, true));
      if (!layout) return "waiting for the rail reserve frame";
      const { split, railOverlaps } = layout;
      const sample = JSON.stringify(split);
      if (last !== sample || railOverlaps.length) since = Date.now();
      last = sample;
      return {
        split: wide ? split!.share > 0.5 : split!.share < 0.5,
        padded: split!.padding !== "",
        railOverlaps,
        steady: Date.now() - since > 450,
      };
    }, { intervals: [100] }).toEqual({ split: true, padded, railOverlaps: [], steady: true });
  };
  // With the rail in its corner the row's cards end above it, so nothing needs room. Bring the rail up level with the row,
  // over the support cards as they sit with the divider far left. The room then goes on the row's left, away from the
  // command dock at its right end. With the divider far right those support cards are at the row's far end and the lands
  // at its start, both clear of the rail: the room must be given back.
  await drag(200);
  await settled(true, false);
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
  // The room comes a moment after the rail is let go, and it moves the divider's handle: press only after it.
  await settled(true, true);
  for (const [x, padded] of [[200, true], [1360, false], [200, true]] as const) {
    await drag(x);
    await settled(x < 683, padded);
  }
  await reserve.stop();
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

test("the rail clears a pile's face and its expand badge after a drag", async ({ page }) => {
  await page.setViewportSize({ width: 1366, height: 768 });
  await loadBoard(page, 2, "art_crop", { piles: true });
  const badge = page.locator("[data-testid='player-area-0'] [data-flex-zone='lands-col'] button[aria-label^='Expand'][aria-label$='group']").first();
  await expect(badge).toBeVisible({ timeout: 30_000 });
  await expect.poll(async () => (await geometry(page)).railOverlaps).toEqual([]);
  const at = (await badge.boundingBox())!;
  const panel = page.locator("[data-mobile-action-right] .corner-action-panel");
  const from = (await panel.boundingBox())!;
  // C puts the count inside the card corner. There is no badge-only overlap
  // above the face, so aim the panel at the count's actual position.
  const bottom = at.y + at.height / 2;
  await page.keyboard.press("Control+Shift+L");
  await page.mouse.move(from.x + from.width / 2, from.y + 12);
  await page.mouse.down();
  await page.mouse.move(at.x + at.width - 8 + from.width / 2, from.y + 12 + (bottom - from.y - from.height), { steps: 12 });
  await page.mouse.up();
  await page.keyboard.press("Control+Shift+L");
  // C puts the count inside the card: the rail can only cover it by covering its card.
  await expect.poll(() => badge.evaluate((button) => {
    const boxes = [button, button.closest(".permanent-count-slot") ?? button].map((element) => element.getBoundingClientRect());
    return Array.from(document.querySelectorAll("[data-mobile-action-right] button, .corner-action-panel, [data-testid='turn-status-line']"), (part) => part.getBoundingClientRect())
      .filter((part) => part.width && boxes.some((box) => part.left < box.right && part.right > box.left && part.top < box.bottom && part.bottom > box.top)).length;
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

// Howard, 2026-12-18: the commander's home is above the action buttons, part of the button column, never in the board's row. Approved frames: audit/series/commander-home/r2/c-narrow (prototype dcf628b304).
/** Main's own board cards before Undo, by object id (width x height, e19c9d1f6e): the commander's home never shrinks one. */
const MAIN_OWN_CARDS: Record<string, Record<string, [number, number]>> = {
  "mouse 1024x768 2p log closed": {"1":[151.2,113.4],"2":[84.2,71.5],"3":[94.4,80.3],"4":[94.4,80.3]},
  "mouse 1024x768 2p log open": {"1":[151.2,113.4],"2":[84.2,71.5],"3":[94.4,80.3],"4":[94.4,80.3]},
  "mouse 1024x768 4p log closed": {"1":[125,93.7],"2":[84.2,71.5],"3":[94.4,80.3],"4":[94.4,80.3]},
  "mouse 1024x768 4p log open": {"1":[125,93.7],"2":[84.2,71.5],"3":[94.4,80.3],"4":[94.4,80.3]},
  "mouse 1121x768 2p log closed": {"1":[146.4,109.8],"2":[87.7,74.5],"3":[98.4,83.6],"4":[98.4,83.6]},
  "mouse 1121x768 2p log open": {"1":[146.4,109.8],"2":[87.7,74.5],"3":[98.4,83.6],"4":[98.4,83.6]},
  "mouse 1121x768 4p log closed": {"1":[120.2,90.1],"2":[87.7,74.5],"3":[98.4,83.6],"4":[98.4,83.6]},
  "mouse 1121x768 4p log open": {"1":[120.2,90.1],"2":[87.7,74.5],"3":[98.4,83.6],"4":[98.4,83.6]},
  "mouse 1366x768 2p log closed": {"1":[136.6,102.5],"2":[94.7,80.5],"3":[106.3,90.3],"4":[106.3,90.3]},
  "mouse 1366x768 2p log open": {"1":[136.6,102.5],"2":[94.7,80.5],"3":[106.3,90.3],"4":[106.3,90.3]},
  "mouse 1366x768 4p log closed": {"1":[110.4,82.8],"2":[94.7,80.5],"3":[106.3,90.3],"4":[106.3,90.3]},
  "mouse 1366x768 4p log open": {"1":[110.4,82.8],"2":[94.7,80.5],"3":[106.3,90.3],"4":[106.3,90.3]},
  "mouse 1920x1080 2p log closed": {"1":[200,150],"2":[131.2,111.5],"3":[147.2,125.1],"4":[147.2,125.1]},
  "mouse 1920x1080 2p log open": {"1":[200,150],"2":[131.2,111.5],"3":[147.2,125.1],"4":[147.2,125.1]},
  "mouse 1920x1080 4p log closed": {"1":[200,150],"2":[131.2,111.5],"3":[147.2,125.1],"4":[147.2,125.1]},
  "mouse 1920x1080 4p log open": {"1":[200,150],"2":[131.2,111.5],"3":[147.2,125.1],"4":[147.2,125.1]},
  "mouse 2560x1440 2p log closed": {"1":[266.7,200],"2":[174.9,148.6],"3":[196.2,166.8],"4":[196.2,166.8]},
  "mouse 2560x1440 2p log open": {"1":[266.7,200],"2":[174.9,148.6],"3":[196.2,166.8],"4":[196.2,166.8]},
  "mouse 2560x1440 4p log closed": {"1":[266.7,200],"2":[174.9,148.6],"3":[196.2,166.8],"4":[196.2,166.8]},
  "mouse 2560x1440 4p log open": {"1":[266.7,200],"2":[174.9,148.6],"3":[196.2,166.8],"4":[196.2,166.8]},
  "mouse 3840x2160 2p log closed": {"1":[400,300],"2":[262.3,222.9],"3":[294.3,250.1],"4":[294.3,250.1]},
  "mouse 3840x2160 2p log open": {"1":[400,300],"2":[262.3,222.9],"3":[294.3,250.1],"4":[294.3,250.1]},
  "mouse 3840x2160 4p log closed": {"1":[400,300],"2":[262.3,222.9],"3":[294.3,250.1],"4":[294.3,250.1]},
  "mouse 3840x2160 4p log open": {"1":[400,300],"2":[262.3,222.9],"3":[294.3,250.1],"4":[294.3,250.1]},
  "touch 1024x768 2p log closed": {"1":[151.2,113.4],"2":[84.2,71.5],"3":[94.4,80.3],"4":[94.4,80.3]},
  "touch 1024x768 2p log open": {"1":[151.2,113.4],"2":[84.2,71.5],"3":[94.4,80.3],"4":[94.4,80.3]},
  "touch 1024x768 4p log closed": {"1":[125,93.7],"2":[84.2,71.5],"3":[94.4,80.3],"4":[94.4,80.3]},
  "touch 1024x768 4p log open": {"1":[125,93.7],"2":[84.2,71.5],"3":[94.4,80.3],"4":[94.4,80.3]},
  "touch 1121x768 2p log closed": {"1":[146.4,109.8],"2":[87.7,74.5],"3":[98.4,83.6],"4":[98.4,83.6]},
  "touch 1121x768 2p log open": {"1":[146.4,109.8],"2":[87.7,74.5],"3":[98.4,83.6],"4":[98.4,83.6]},
  "touch 1121x768 4p log closed": {"1":[120.2,90.1],"2":[87.7,74.5],"3":[98.4,83.6],"4":[98.4,83.6]},
  "touch 1121x768 4p log open": {"1":[120.2,90.1],"2":[87.7,74.5],"3":[98.4,83.6],"4":[98.4,83.6]},
  "touch 1366x768 2p log closed": {"1":[136.6,102.5],"2":[94.7,80.5],"3":[106.3,90.3],"4":[106.3,90.3]},
  "touch 1366x768 2p log open": {"1":[136.6,102.5],"2":[94.7,80.5],"3":[106.3,90.3],"4":[106.3,90.3]},
  "touch 1366x768 4p log closed": {"1":[110.4,82.8],"2":[94.7,80.5],"3":[106.3,90.3],"4":[106.3,90.3]},
  "touch 1366x768 4p log open": {"1":[110.4,82.8],"2":[94.7,80.5],"3":[106.3,90.3],"4":[106.3,90.3]},
  "touch 1920x1080 2p log closed": {"1":[200,150],"2":[131.2,111.5],"3":[147.2,125.1],"4":[147.2,125.1]},
  "touch 1920x1080 2p log open": {"1":[200,150],"2":[131.2,111.5],"3":[147.2,125.1],"4":[147.2,125.1]},
  "touch 1920x1080 4p log closed": {"1":[200,150],"2":[131.2,111.5],"3":[147.2,125.1],"4":[147.2,125.1]},
  "touch 1920x1080 4p log open": {"1":[200,150],"2":[131.2,111.5],"3":[147.2,125.1],"4":[147.2,125.1]},
  "touch 2560x1440 2p log closed": {"1":[266.7,200],"2":[174.9,148.6],"3":[196.2,166.8],"4":[196.2,166.8]},
  "touch 2560x1440 2p log open": {"1":[266.7,200],"2":[174.9,148.6],"3":[196.2,166.8],"4":[196.2,166.8]},
  "touch 2560x1440 4p log closed": {"1":[266.7,200],"2":[174.9,148.6],"3":[196.2,166.8],"4":[196.2,166.8]},
  "touch 2560x1440 4p log open": {"1":[266.7,200],"2":[174.9,148.6],"3":[196.2,166.8],"4":[196.2,166.8]},
  "touch 3840x2160 2p log closed": {"1":[400,300],"2":[262.3,222.9],"3":[294.3,250.1],"4":[294.3,250.1]},
  "touch 3840x2160 2p log open": {"1":[400,300],"2":[262.3,222.9],"3":[294.3,250.1],"4":[294.3,250.1]},
  "touch 3840x2160 4p log closed": {"1":[400,300],"2":[262.3,222.9],"3":[294.3,250.1],"4":[294.3,250.1]},
  "touch 3840x2160 4p log open": {"1":[400,300],"2":[262.3,222.9],"3":[294.3,250.1],"4":[294.3,250.1]},
};

interface HomeState {
  card: { x: number; y: number; width: number; height: number; left: number; top: number; right: number; bottom: number };
  inHome: boolean;
  rail: { left: number; right: number };
  statusTop: number | null;
  tab: { left: number; top: number; right: number; bottom: number } | null;
  overlaps: string[];
  gaps: number[];
  own: Record<string, number[]>;
}

/** The commander's place in the rail's home and what of the board lies over it, in plain numbers. */
async function readHome(page: Page): Promise<HomeState> {
  return page.evaluate(() => {
    const rectOf = (el: Element) => {
      const r = el.getBoundingClientRect();
      return { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height };
    };
    const cardEl = document.querySelector("[data-command-dock='player'] [data-object-id]");
    const railEl = document.querySelector("[data-flex-zone='actionRail']");
    const cardBox = cardEl ? rectOf(cardEl) : { left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0 };
    const railBox = railEl ? rectOf(railEl) : { left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0 };
    const card = {
      x: cardBox.left, y: cardBox.top, width: cardBox.width, height: cardBox.height,
      left: cardBox.left, top: cardBox.top, right: cardBox.right, bottom: cardBox.bottom,
    };
    const inHome = cardEl?.closest("[data-commander-home]") != null;

    const statusEl = Array.from(document.querySelectorAll("[data-flex-zone='actionRail'] [data-testid='turn-status-line']"))
      .find((el) => { const r = el.getBoundingClientRect(); return r.width > 0 && r.height > 0; });
    const statusTop = statusEl ? statusEl.getBoundingClientRect().top : null;

    const tabEl = document.querySelector(".commander-rail-tab");
    const tabBox = tabEl ? rectOf(tabEl) : null;
    const tab = tabBox && tabBox.width > 0 && tabBox.height > 0
      ? { left: tabBox.left, top: tabBox.top, right: tabBox.right, bottom: tabBox.bottom }
      : null;

    const labelOf = (el: Element) => {
      const testid = el.getAttribute("data-testid");
      const aria = el.getAttribute("aria-label");
      const text = (el.textContent ?? "").replace(/\s+/g, " ").trim().slice(0, 40);
      return [
        el.tagName.toLowerCase(),
        testid ? `[data-testid=${testid}]` : "",
        aria ? `[aria-label=${aria}]` : "",
        text ? `"${text}"` : "",
      ].join("");
    };

    const overlapSelector = [
      "[data-testid='turn-status-line']",
      "[data-undo-button]",
      "[data-undo-reserve]",
      "[data-hand-card]",
      "[data-permanent-card]",
      "[data-zone-summary]",
      "[data-player-hud-anchor] *",
      "[data-stack-dock] *",
      "[data-flex-zone='actionRail'] button",
      "[data-testid='action-rail-status-row'] > *",
      "[role='region'][aria-label='Game log panel']",
    ].join(", ");
    const overlaps = Array.from(document.querySelectorAll(overlapSelector))
      .filter((el) => !el.closest("[data-command-dock='player']"))
      .filter((el) => {
        const r = el.getBoundingClientRect();
        if (!(r.width > 0)) return false;
        const ix = Math.min(r.right, card.right) - Math.max(r.left, card.left);
        const iy = Math.min(r.bottom, card.bottom) - Math.max(r.top, card.top);
        return ix > 0.5 && iy > 0.5;
      })
      .map(labelOf);

    const gaps: number[] = [];
    if (tab) {
      const { left: tabLeft, top: tabTop, bottom: tabBottom } = tab;
      for (const el of Array.from(document.querySelectorAll("[data-rail-yield] :is([data-permanent-card], [data-zone-summary])"))) {
        const r = el.getBoundingClientRect();
        if (r.width > 0 && r.height > 0 && r.top < tabBottom && r.bottom > tabTop && r.left < tabLeft) {
          gaps.push(tabLeft - r.right);
        }
      }
    }

    const own = Object.fromEntries(Array.from(document.querySelectorAll<HTMLElement>("[data-rail-yield] [data-permanent-card]"))
      .map((el) => [el.dataset.permanentCard ?? "", el.getBoundingClientRect()] as const)
      .filter(([, r]) => r.width > 0 && r.height > 0)
      .map(([id, r]) => [id, [Math.round(r.width * 10) / 10, Math.round(r.height * 10) / 10]]));

    return { card, inHome, rail: { left: railBox.left, right: railBox.right }, statusTop, tab, overlaps, gaps, own };
  });
}

function checkHome(state: HomeState, label: string, key: string) {
  const where = `${key} ${label}`;
  expect(state.inHome, `${where}: commander card is inside [data-commander-home]`).toBe(true);
  expect(state.tab, `${where}: commander outline (.commander-rail-tab) is drawn`).not.toBeNull();
  expect(state.statusTop, `${where}: rail status line is drawn`).not.toBeNull();
  const { card, rail, tab } = state;
  expect(card.bottom, `${where}: commander above the status line and buttons (card bottom <= status top + 0.5)`).toBeLessThanOrEqual((state.statusTop ?? 0) + 0.5);
  expect(card.left, `${where}: commander inside the button column (left)`).toBeGreaterThanOrEqual(rail.left - 0.5);
  expect(card.right, `${where}: commander inside the button column (right)`).toBeLessThanOrEqual(rail.right + 0.5);
  expect(tab!.left, `${where}: outline encloses the commander (left)`).toBeLessThanOrEqual(card.left + 0.5);
  expect(tab!.top, `${where}: outline encloses the commander (top)`).toBeLessThanOrEqual(card.top + 0.5);
  expect(tab!.right, `${where}: outline encloses the commander (right)`).toBeGreaterThanOrEqual(card.right - 0.5);
  expect(state.overlaps, `${where}: commander overlaps nothing`).toEqual([]);
  for (const gap of state.gaps) {
    expect(gap, `${where}: own board card left of the outline keeps 16px clearance`).toBeGreaterThanOrEqual(16);
  }
  const expected = MAIN_OWN_CARDS[key];
  if (expected) {
    // Each card against its own size on main, so one card shrinking fails even if another grows.
    expect(Object.keys(state.own).sort(), `${where}: own board cards`).toEqual(Object.keys(expected).sort());
    for (const [id, [wantWidth, wantHeight]] of Object.entries(expected)) {
      const [width, height] = state.own[id] ?? [0, 0];
      // Never smaller than main's (a card may grow into the cell the commander left).
      expect(width, `${where}: own board card ${id} width`).toBeGreaterThanOrEqual(wantWidth - 0.5);
      expect(height, `${where}: own board card ${id} height`).toBeGreaterThanOrEqual(wantHeight - 0.5);
    }
  }
}

/** Every visible part of the commander in the home (cost pips, tax, name, the Commander tag):
 *  on screen and unclipped, inside the outline, clear of every other control and card, and the
 *  tag clear of the pips. Lists what fails. */
async function commanderPartsClear(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const dock = document.querySelector("[data-commander-home] [data-command-dock]");
    const tab = document.querySelector(".commander-rail-tab")?.getBoundingClientRect();
    if (!dock || !tab) return ["no commander home"];
    const shown = (el: Element) => {
      const b = el.getBoundingClientRect(); const cs = getComputedStyle(el);
      return b.width > 0 && b.height > 0 && cs.visibility !== "hidden" && cs.opacity !== "0";
    };
    const parts = Array.from(dock.querySelectorAll("*")).filter((el) => shown(el) && (el.children.length === 0 || el.tagName === "svg") && !el.parentElement?.closest("svg"));
    const pips = parts.filter((el) => el.closest("[data-commander-cost-above]") && !el.closest("[data-commander-cast-frame]"));
    const tag = Array.from(dock.querySelectorAll("[data-commander-cast-frame] .game-scaled-chrome")).find((el) => /Commander|Signature/.test(el.textContent ?? ""));
    const others = Array.from(document.querySelectorAll("[data-permanent-card], [data-hand-card], [data-testid='turn-status-line'], [data-mobile-action-right] button, [data-undo-button], [data-flex-zone='playerHud']"))
      .filter((el) => !dock.contains(el) && !el.contains(dock) && shown(el));
    const label = (el: Element) => `${el.tagName.toLowerCase()}${el.textContent?.trim() ? ` '${el.textContent.trim().slice(0, 12)}'` : ""}`;
    const meets = (a: DOMRect, b: DOMRect) => a.left < b.right - 0.5 && a.right > b.left + 0.5 && a.top < b.bottom - 0.5 && a.bottom > b.top + 0.5;
    const problems: string[] = [];
    for (const part of parts) {
      const b = part.getBoundingClientRect();
      if (b.left < -0.5 || b.top < -0.5 || b.right > innerWidth + 0.5 || b.bottom > innerHeight + 0.5) problems.push(`${label(part)} off screen`);
      for (let a = part.parentElement; a && a !== document.body; a = a.parentElement) {
        const cs = getComputedStyle(a);
        if (!/(hidden|clip|auto|scroll)/.test(cs.overflowX + cs.overflowY) || a.closest("[data-commander-cast-frame]")) continue;
        const c = a.getBoundingClientRect();
        if (b.left < c.left - 0.5 || b.top < c.top - 0.5 || b.right > c.right + 0.5 || b.bottom > c.bottom + 0.5) problems.push(`${label(part)} clipped`);
      }
      if (b.left < tab.left - 0.5 || b.right > tab.right + 0.5 || b.top < tab.top - 0.5) problems.push(`${label(part)} outside the outline`);
      for (const other of others) if (meets(b, other.getBoundingClientRect())) problems.push(`${label(part)} over ${label(other)}`);
    }
    if (tag) for (const pip of pips) if (meets(tag.getBoundingClientRect(), pip.getBoundingClientRect())) problems.push("Commander tag over a pip");
    return [...new Set(problems)];
  });
}

for (const touch of [false, true]) test.describe(`commander home (${touch ? "touch" : "mouse"})`, () => {
  test.use({ hasTouch: touch });
  for (const [width, height] of [[1024, 768], [1121, 768], [1366, 768], [1920, 1080], [2560, 1440], [3840, 2160]] as const)
  for (const seats of [2, 4] as const) for (const logOpen of [false, true] as const)
  test(`${width}x${height} ${seats} seats log ${logOpen ? "open" : "closed"}: the commander sits above the buttons in its outline, clear of everything, and stays put when Undo appears`, async ({ page }) => {
    const key = `${touch ? "touch" : "mouse"} ${width}x${height} ${seats}p log ${logOpen ? "open" : "closed"}`;
    await page.setViewportSize({ width, height });
    await loadBoard(page, seats, "art_crop");
    if (logOpen) await openLog(page);
    const commander = page.locator("[data-command-dock='player'] [data-object-id]").first();
    await expect(commander).toBeVisible({ timeout: 30_000 });
    await expect.poll(async () => {
      const layout = await geometry(page);
      const home = await readHome(page);
      return { railOverlaps: layout.railOverlaps, inHome: home.inHome, outlined: home.tab !== null, overlaps: home.overlaps };
    }).toEqual({ railOverlaps: [], inHome: true, outlined: true, overlaps: [] });
    const before = await readHome(page);
    checkHome(before, "before Undo", key);
    await expect.poll(() => commanderPartsClear(page), `${key} before Undo: every commander part on screen, in its outline, clear`).toEqual([]);
    await page.locator('[data-flex-zone="actionRail"]').getByRole("button", { name: "Go to Combat", exact: true }).click();
    await expect(page.locator("[data-undo-button]")).toBeVisible();
    await expect.poll(async () => {
      const layout = await geometry(page);
      const home = await readHome(page);
      return { railOverlaps: layout.railOverlaps, inHome: home.inHome, outlined: home.tab !== null, overlaps: home.overlaps };
    }).toEqual({ railOverlaps: [], inHome: true, outlined: true, overlaps: [] });
    const after = await readHome(page);
    checkHome(after, "with Undo", key);
    await expect.poll(() => commanderPartsClear(page), `${key} with Undo: every commander part on screen, in its outline, clear`).toEqual([]);
    // Undo floats over the board: it covers no card, on the board, in a command cell or in the hand.
    // Points across Undo are read through every layer, so a turned hand card counts by its own shape. A resting hand
    // card runs on down behind the bar's glass, blurred and out of play; Undo is a control of the bar, so a point
    // on the bar's strip covers no card (the cards above the strip's top edge are the ones a player can use).
    await expect.poll(() => page.evaluate(() => {
      const undo = document.querySelector("[data-undo-button]")!.getBoundingClientRect();
      const stripTop = document.querySelector("[data-player-bar-layout]")!.getBoundingClientRect().top;
      const covered = new Set<string>();
      for (let i = 0; i <= 12; i++) for (let j = 0; j <= 6; j++) {
        const x = undo.left + 1 + (undo.width - 2) * i / 12;
        const y = undo.top + 1 + (undo.height - 2) * j / 6;
        for (const hit of document.elementsFromPoint(x, y)) {
          const card = hit.closest("[data-permanent-card], [data-command-dock] [data-object-id], [data-hand-card]");
          if (card?.hasAttribute("data-hand-card") && y >= stripTop) continue;
          if (card) covered.add(`${card.hasAttribute("data-hand-card") ? "hand" : "board"} card ${card.getAttribute("data-object-id")}`);
        }
      }
      return [...covered];
    }), `${key}: Undo covers no card`).toEqual([]);
    for (const field of ["x", "y", "width", "height"] as const) {
      expect(Math.abs(after.card[field] - before.card[field]), `${key} with Undo: commander ${field} moved`).toBeLessThanOrEqual(2);
    }
  });
});

test("while the layout is edited, nothing in the commander's home takes the pointer", async ({ page }) => {
  await page.setViewportSize({ width: 1366, height: 768 });
  await loadBoard(page, 2, "art_crop");
  const commander = page.locator("[data-commander-home] [data-object-id]").first();
  await expect(commander).toBeVisible({ timeout: 30_000 });
  const taking = () => page.locator("[data-commander-home] *").evaluateAll((parts) =>
    parts.filter((part) => getComputedStyle(part).pointerEvents !== "none").length);
  expect(await taking()).toBeGreaterThan(0);
  await page.keyboard.press("Control+Shift+L");
  await expect(page.locator('[data-flex-splitter="top"]')).toBeVisible();
  // Not even its buttons, which the rail otherwise turns back on.
  await expect.poll(taking).toBe(0);
});

// The stack keeps main's room beside the commander's home: it clears the status line, the buttons
// and Undo, and floats over the commander as it does on main.
for (const [width, height] of [[1366, 768], [1024, 768]] as const)
test(`at ${width}x${height} a full stack beside a full dock shows all five spells, the next one and the stack's controls in reach`, async ({ page }) => {
  await page.setViewportSize({ width, height });
  await loadBoard(page, 2, "art_crop", { fullStack: true });
  await expect(page.locator("[data-stack-entry]")).toHaveCount(5, { timeout: 30_000 });
  // The dock is full before the stack is looked at: the commander, the emblem and the damage row
  // each have a box on screen (the stack floats over some of them, so this is their size and place,
  // not what is on top). A row that stopped showing would make the checks below easier.
  await expect.poll(() => page.evaluate(() => {
    const home = document.querySelector("[data-commander-home]");
    const onScreen = (selector: string) => Array.from(home?.querySelectorAll(selector) ?? []).some((part) => {
      const b = part.getBoundingClientRect();
      return b.width > 0 && b.height > 0 && b.top >= 0 && b.bottom <= innerHeight && b.left >= 0 && b.right <= innerWidth;
    });
    return {
      commander: onScreen("[data-command-dock='player'] button[data-object-id]:not([data-testid='emblem-card'])"),
      emblem: onScreen("[data-testid='emblem-card']"),
      damage: onScreen("[data-testid='commander-damage-0']"),
    };
  })).toEqual({ commander: true, emblem: true, damage: true });
  const read = () => page.evaluate((names) => {
    const shown = (el: Element) => {
      const b = el.getBoundingClientRect();
      const x = b.left + Math.min(24, b.width / 2), y = b.top + Math.min(12, b.height / 2);
      return b.width > 0 && y > 0 && y < innerHeight && el.contains(document.elementFromPoint(x, y));
    };
    const entries = Array.from(document.querySelectorAll("[data-stack-entry]"));
    const named = names.filter((name) => entries.some((entry) => entry.textContent?.includes(name.slice(0, 8)) && shown(entry)));
    const panel = document.querySelector("[data-testid='stack-panel']");
    const controls = panel ? Array.from(panel.querySelectorAll("button")).filter((button) => button.getBoundingClientRect().width > 0) : [];
    const reachable = (button: Element) => {
      const b = button.getBoundingClientRect();
      return button.contains(document.elementFromPoint(b.left + b.width / 2, b.top + b.height / 2));
    };
    return { named: named.length, next: entries.length > 0 && shown(entries[entries.length - 1]), controls: controls.length > 0 && controls.every(reachable) };
  }, CREATURE_NAMES);
  await expect.poll(read).toEqual({ named: 5, next: true, controls: true });
});

test("keyboard focus stays on the same commander when the window crosses 1024px", async ({ page }) => {
  await page.setViewportSize({ width: 1025, height: 768 });
  await loadBoard(page, 2, "art_crop");
  // The commander card is itself the button.
  const focusable = "[data-command-dock='player'] button[data-object-id]";
  await expect(page.locator(focusable).first()).toBeVisible({ timeout: 30_000 });
  const focused = () => page.evaluate(() => {
    const active = document.activeElement;
    return {
      object: active?.closest("[data-command-dock='player'] [data-object-id]")?.getAttribute("data-object-id") ?? null,
      inRail: !!active?.closest("[data-commander-home]"),
    };
  });
  await page.locator(focusable).first().focus();
  const start = await focused();
  expect(start).toMatchObject({ inRail: true });
  expect(start.object).not.toBeNull();
  await page.setViewportSize({ width: 1023, height: 768 });
  await expect.poll(focused).toEqual({ object: start.object, inRail: false });
  await page.setViewportSize({ width: 1025, height: 768 });
  await expect.poll(focused).toEqual({ object: start.object, inRail: true });
});

test("with the compact command display, focus on the commander in its open panel follows it across 1024px", async ({ page }) => {
  await page.setViewportSize({ width: 1025, height: 768 });
  await loadBoard(page, 2, "art_crop", { commandZone: "compact" });
  const dock = page.locator("[data-commander-home] [data-command-dock='player']");
  await expect(dock).toBeVisible({ timeout: 30_000 });
  await dock.getByRole("button").first().click();
  const panelCard = page.locator("[data-command-panel='player'] button[data-object-id]").first();
  await expect(panelCard).toBeVisible();
  await panelCard.focus();
  // Where focus is: the player's compact dock or its panel (the dock's button stands for the commander), and in which place.
  const focused = () => page.evaluate(() => {
    const active = document.activeElement;
    return {
      onDock: !!active?.closest("[data-command-dock='player'], [data-command-panel='player']"),
      inRail: !!active?.closest("[data-commander-home]"),
    };
  });
  expect(await focused()).toEqual({ onDock: true, inRail: false });
  await page.setViewportSize({ width: 1023, height: 768 });
  await expect.poll(focused).toEqual({ onDock: true, inRail: false });
  // Going back up starts from a focused card in an open panel here too, not from wherever the first trip left it.
  const board = page.locator("[data-command-dock='player']");
  if (!(await panelCard.isVisible())) await board.getByRole("button").first().click();
  await expect(panelCard).toBeVisible();
  await panelCard.focus();
  expect(await focused()).toEqual({ onDock: true, inRail: false });
  await page.setViewportSize({ width: 1025, height: 768 });
  await expect.poll(focused).toEqual({ onDock: true, inRail: true });
});

test("with the compact command display, an open panel closes when the layout is edited", async ({ page }) => {
  await page.setViewportSize({ width: 1366, height: 768 });
  await loadBoard(page, 2, "art_crop", { commandZone: "compact" });
  const dock = page.locator("[data-commander-home] [data-command-dock='player']");
  await expect(dock).toBeVisible({ timeout: 30_000 });
  // The panel is drawn outside the page's root, so the home's own rule does not reach it.
  const panelCards = () => page.evaluate(() => {
    const home = document.querySelector("[data-commander-home]");
    return Array.from(document.body.children)
      .filter((child) => !child.contains(home))
      .flatMap((child) => Array.from(child.querySelectorAll("[data-object-id]")))
      .filter((card) => getComputedStyle(card).pointerEvents !== "none" && card.getBoundingClientRect().width > 0).length;
  });
  await dock.getByRole("button").first().click();
  await expect.poll(panelCards).toBeGreaterThan(0);
  // The pointer rests in the panel, on its card, as the editor opens.
  const inPanel = await page.evaluate(() => {
    const home = document.querySelector("[data-commander-home]");
    const card = Array.from(document.body.children).filter((child) => !child.contains(home))
      .flatMap((child) => Array.from(child.querySelectorAll("[data-object-id]")))[0]!.getBoundingClientRect();
    return { x: card.left + card.width / 2, y: card.top + card.height / 2 };
  });
  await page.mouse.move(inPanel.x, inPanel.y, { steps: 4 });
  await page.waitForTimeout(300);
  expect(await panelCards()).toBeGreaterThan(0);
  await page.keyboard.press("Control+Shift+L");
  await expect(page.locator('[data-flex-splitter="top"]')).toBeVisible();
  await expect.poll(panelCards).toBe(0);
  // Hovering or clicking it again opens nothing while editing.
  await dock.hover({ force: true });
  await page.waitForTimeout(300);
  expect(await panelCards()).toBe(0);
});

// A saved rail position is fitted to the board, whatever the log leaves of it: with the log open
// the commander in the rail's home stays on screen and takes the pointer at both horizontal limits,
// for a position saved in an earlier session as well as for a fresh drag.
for (const [side, dx] of [["right", 4000], ["left", -4000]] as const)
  test(`with the log open, a rail saved far to the ${side} still shows a commander that takes the pointer`, async ({ page }) => {
    await page.setViewportSize({ width: 1366, height: 768 });
    await loadBoard(page, 2, "art_crop", { railOffset: { dx, dy: 0 } });
    await expect(page.locator("[data-command-dock='player'] button[data-object-id]").first()).toBeVisible({ timeout: 30_000 });
    await openLog(page);
    const reachable = () => page.evaluate(() => {
      const card = document.querySelector("[data-commander-home] [data-command-dock='player'] button[data-object-id]");
      const log = document.querySelector("[aria-label='Game log panel']")?.getBoundingClientRect();
      if (!card) return { found: false };
      const b = card.getBoundingClientRect();
      const top = document.elementFromPoint(b.left + b.width / 2, b.top + b.height / 2);
      return {
        found: true,
        onScreen: b.left >= 0 && b.right <= innerWidth && b.top >= 0 && b.bottom <= innerHeight,
        clearOfLog: !log || b.right <= log.left + 0.5 || b.left >= log.right - 0.5,
        takesPointer: card.contains(top),
      };
    });
    await expect.poll(reachable).toEqual({ found: true, onScreen: true, clearOfLog: true, takesPointer: true });
  });

async function dragRail(page: Page, rail: Locator, dx: number, dy = 0) {
  const box = (await rail.boundingBox())!;
  const at = { x: box.x + box.width / 2, y: box.y + box.height - 6 };
  await page.mouse.move(at.x, at.y);
  await page.mouse.down();
  await page.mouse.move(at.x + dx, at.y + dy, { steps: 12 });
  await page.mouse.up();
}

test("with the log open, dragging the rail to either edge keeps the commander on screen and takes the pointer", async ({ page }) => {
  await page.setViewportSize({ width: 1366, height: 768 });
  await loadBoard(page, 2, "art_crop");
  await expect(page.locator("[data-command-dock='player'] button[data-object-id]").first()).toBeVisible({ timeout: 30_000 });
  await openLog(page);
  const rail = page.locator("[data-flex-zone='actionRail']");
  const commander = page.locator("[data-commander-home] [data-command-dock='player'] button[data-object-id]").first();
  for (const dx of [1500, -3000]) {
    // Dragged in the layout editor, then looked at in play: while editing, the home takes no pointer.
    await page.keyboard.press("Control+Shift+L");
    await expect(page.locator('[data-flex-splitter="top"]')).toBeVisible();
    await dragRail(page, rail, dx);
    await page.keyboard.press("Escape");
    await expect(page.locator('[data-flex-splitter="top"]')).toHaveCount(0);
    // A drop past the edge is saved at the edge: the saved offset is the one shown, not the raw drop.
    const offsets = await page.evaluate(() => {
      const saved = JSON.parse(localStorage.getItem("phase-preferences") ?? "null") as
        { state?: { flexLayout?: { widgets?: { actionRail?: { dx: number; dy: number } } } } } | null;
      const rail = document.querySelector<HTMLElement>("[data-flex-zone='actionRail']")!;
      return { saved: saved?.state?.flexLayout?.widgets?.actionRail?.dx ?? null, shown: new DOMMatrix(getComputedStyle(rail).transform).e };
    });
    expect(offsets.saved, `saved after a drag of ${dx}`).not.toBeNull();
    expect(Math.abs(offsets.saved! - offsets.shown), `saved ${offsets.saved}, shown ${offsets.shown}`).toBeLessThanOrEqual(1);
    expect(Math.abs(offsets.saved!), "the drop went past the edge, so the saved offset is not the raw drag").toBeLessThan(Math.abs(dx) - 100);
    await expect.poll(() => commander.evaluate((card) => {
      const log = document.querySelector("[aria-label='Game log panel']")?.getBoundingClientRect();
      const b = card.getBoundingClientRect();
      const top = document.elementFromPoint(b.left + b.width / 2, b.top + b.height / 2);
      return b.left >= 0 && b.right <= innerWidth && (!log || b.right <= log.left + 0.5 || b.left >= log.right - 0.5) && card.contains(top);
    }), `dragged by ${dx}`).toBe(true);
  }
});

function bandProblems(board: Locator, railSide: "left" | "right" | "middle" | null = null,
  { handCount = 6, checkRightmostControl = false } = {}) {
  return board.evaluate((element, { railSide, handCount, checkRightmostControl }) => {
    const bounds = element.getBoundingClientRect();
    const rail = document.querySelector("[data-flex-zone='actionRail']")?.getBoundingClientRect();
    const cards = Array.from(element.querySelectorAll("[data-flex-zone='playerHandRow'] [data-hand-card]"));
    const strip = element.querySelector("[data-player-bar-slot] [data-two-mains]");
    const buttons = Array.from(element.querySelectorAll("[data-player-bar-slot] button:enabled")).filter((button) => {
      const style = getComputedStyle(button);
      return button.getClientRects().length > 0 && style.visibility === "visible" && style.pointerEvents !== "none";
    });
    const problems: string[] = [];
    const inside = (node: Element, peeks = false) => {
      const box = node.getBoundingClientRect();
      const bottom = Math.min(bounds.bottom, innerHeight);
      // The resting hand peeks below the column on purpose, so only its top edge must be on screen.
      const fitsVertically = peeks
        ? box.top >= Math.max(bounds.top, 0) - 0.5 && box.top < bottom
        : box.top >= Math.max(bounds.top, 0) - 0.5 && box.bottom <= bottom + 0.5;
      return box.width > 0 && box.height > 0 &&
        box.left >= Math.max(bounds.left, 0) - 0.5 && box.right <= Math.min(bounds.right, innerWidth) + 0.5 &&
        fitsVertically;
    };
    const bandBoxes = [...cards, ...(strip ? [strip] : [])].map((node) => node.getBoundingClientRect());
    const bandWidth = Math.max(...bandBoxes.map((box) => box.right)) - Math.min(...bandBoxes.map((box) => box.left));
    const takesPointer = (node: Element | undefined, peeks = false) => {
      if (!node) return false;
      const box = node.getBoundingClientRect();
      const x = box.left + box.width / 2;
      const y = peeks ? box.top + 6 : box.top + box.height / 2;
      // A saved rail can cover the probe when neither pocket fits. Containment still applies.
      if (railSide === "middle" && rail && rail.left - bounds.left < bandWidth && bounds.right - rail.right < bandWidth &&
          x >= rail.left && x <= rail.right && y >= rail.top && y <= rail.bottom) return true;
      return node.contains(document.elementFromPoint(x, y));
    };
    if (railSide) {
      if (rail) {
        const distance = railSide === "left" ? rail.left - bounds.left : railSide === "right" ? bounds.right - rail.right :
          (rail.left + rail.right - bounds.left - bounds.right) / 2;
        if (Math.abs(distance) > 2) problems.push(`Rail ${distance}px from ${railSide}`);
      } else {
        problems.push("Rail missing");
      }
    }
    if (cards.length !== handCount) problems.push(`Expected ${handCount} hand cards, found ${cards.length}`);
    cards.forEach((card, index) => {
      if (!inside(card, true)) problems.push(`Hand card ${index + 1} outside board or viewport`);
    });
    if (!strip || !inside(strip)) problems.push("Bar strip missing or outside board or viewport");
    if (!takesPointer(cards[Math.floor(cards.length / 2)], true)) problems.push("Middle hand card misses the pointer");
    if (!takesPointer(buttons[0])) problems.push("Bar button misses the pointer");
    if (checkRightmostControl) {
      const rightmost = buttons.reduce<Element | undefined>((right, button) =>
        !right || button.getBoundingClientRect().right > right.getBoundingClientRect().right ? button : right, undefined);
      // The Manual chip's box reaches a few px below the screen at rest (as on the earlier builds), so the
      // limit that matters here is the sideways one, and the control's centre must be on screen.
      const rightmostBox = rightmost?.getBoundingClientRect();
      if (!rightmostBox || rightmostBox.left < Math.max(bounds.left, 0) - 0.5 ||
          rightmostBox.right > Math.min(bounds.right, innerWidth) + 0.5 ||
          rightmostBox.top + rightmostBox.height / 2 > Math.min(bounds.bottom, innerHeight)) {
        problems.push("Rightmost bar control missing or outside board or viewport");
      }
      if (!takesPointer(rightmost)) problems.push("Rightmost bar control misses the pointer");
    }
    return problems;
  }, { railSide, handCount, checkRightmostControl });
}

for (const [width, hasTouch] of [[1366, false], [1024, true]] as const) {
  test.describe(`saved rail position at ${width}x768`, () => {
    test.use({ viewport: { width, height: 768 }, hasTouch });

    for (const side of ["left", "right", "middle"] as const) {
      test(`with the log open, the hand and bar stay inside the board after reloading a rail dragged ${side}`, async ({ page }) => {
        await loadBoard(page, 2, "art_crop", { preservePreferences: true });
        await expect(page.locator("[data-command-dock='player'] button[data-object-id]").first()).toBeVisible({ timeout: 30_000 });
        await openLog(page);
        const rail = page.locator("[data-flex-zone='actionRail']");
        const board = page.locator("[data-game-board-column]");
        const splitter = page.locator('[data-flex-splitter="top"]');
        const log = page.getByRole("region", { name: "Game log panel", exact: true });
        await page.keyboard.press("Control+Shift+L");
        await expect(splitter).toBeVisible();
        const column = (await board.boundingBox())!;
        const dock = (await rail.boundingBox())!;
        const toMiddle = Math.round(column.x + column.width / 2 - (dock.x + dock.width / 2));
        await dragRail(page, rail, side === "left" ? -3000 : side === "right" ? 1500 : toMiddle);
        await page.keyboard.press("Escape");
        await expect(splitter).toHaveCount(0);

        const savedOffset = () => page.evaluate(() => {
          const saved = JSON.parse(localStorage.getItem("phase-preferences") ?? "null") as
            { state?: { flexLayout?: { widgets?: { actionRail?: { dx: number; dy: number } } } } } | null;
          return saved?.state?.flexLayout?.widgets?.actionRail ?? null;
        });
        await expect.poll(savedOffset).not.toBeNull();
        const offset = await savedOffset();

        await page.reload();
        await page.goto("/");
        await importBoardState(page, boardState(2));
        await expect(page.locator("[data-command-dock='player'] button[data-object-id]").first()).toBeVisible({ timeout: 30_000 });
        if (!(await log.isVisible())) await openLog(page);
        await expect(log).toBeVisible();
        expect(await savedOffset()).toEqual(offset);

        await expect.poll(() => bandProblems(board, side)).toEqual([]);
      });
    }

    if (width === 1366) {
      test("with the log open, the band waits for the rail to drop before centring", async ({ page }) => {
        await loadBoard(page, 2, "art_crop");
        await openLog(page);
        const rail = page.locator("[data-flex-zone='actionRail']");
        const board = page.locator("[data-game-board-column]");
        const strip = page.locator("[data-player-bar-slot] [data-two-mains]");
        const fan = page.locator("[data-slim-player-hand]");
        const painted = () => page.evaluate(() => ({
          strip: document.querySelector("[data-player-bar-slot] [data-two-mains]")!.getBoundingClientRect().left,
          fan: document.querySelector("[data-slim-player-hand]")!.getBoundingClientRect().left,
        }));
        await page.keyboard.press("Control+Shift+L");
        await expect.poll(() => page.locator('[data-flex-splitter="top"]').isVisible()).toBe(true);
        await expect(fan.locator("[data-hand-card]")).toHaveCount(6);
        const shift = () => page.evaluate(() => document.documentElement.style.getPropertyValue("--band-centre-shift"));
        await expect.poll(shift).not.toBe("");
        const column = (await board.boundingBox())!;
        const dock = (await rail.boundingBox())!;
        const dockedStrip = (await strip.boundingBox())!;
        const at = { x: dock.x + dock.width / 2, y: dock.y + dock.height - 6 };
        const dropX = at.x + column.x - dock.x;
        const dropPocketCentre = column.x + (dock.width + column.width) / 2;
        expect(dropPocketCentre - (dockedStrip.x + dockedStrip.width / 2), "right pocket at the drop").toBeGreaterThan(40);
        const paintedLeft = () => rail.evaluate((element) => element.getBoundingClientRect().left);
        const before = await painted();

        await page.mouse.move(at.x, at.y);
        await page.mouse.down();
        // Cross the drag threshold vertically while the rail still overlaps the band's height.
        await page.mouse.move(at.x, at.y - 8);
        await expect.poll(() => rail.getAttribute("data-widget-dragging"), "the rail is marked dragging").not.toBeNull();
        const heldShift = await shift();
        let railLeft = await paintedLeft();
        for (let step = 1; step <= 20; step++) {
          await page.mouse.move(at.x + (dropX - at.x) * step / 20, at.y);
          await expect.poll(paintedLeft, `rail moves on step ${step}`).toBeLessThan(railLeft);
          railLeft = await paintedLeft();
          expect(await shift(), `band shift on step ${step}`).toBe(heldShift);
          const during = await painted();
          expect(Math.abs(during.strip - before.strip), `painted strip on step ${step}`).toBeLessThanOrEqual(0.5);
          expect(Math.abs(during.fan - before.fan), `painted fan on step ${step}`).toBeLessThanOrEqual(0.5);
        }
        await page.mouse.up();

        await expect.poll(() => rail.getAttribute("data-widget-dragging")).toBeNull();
        await expect.poll(async () => Math.abs(await paintedLeft() - column.x)).toBeLessThanOrEqual(2);
        // If the drag guard skips measuring after release, both painted positions stay at the docked centre.
        await expect.poll(async () => {
          const after = await painted();
          return Math.min(after.strip - before.strip, after.fan - before.fan);
        }).toBeGreaterThan(40);
        const dropped = await painted();
        await expect.poll(() => board.evaluate((element) => {
          const bounds = element.getBoundingClientRect();
          const cards = Array.from(element.querySelectorAll("[data-flex-zone='playerHandRow'] [data-hand-card]"));
          const strip = element.querySelector("[data-player-bar-slot] [data-two-mains]")?.getBoundingClientRect();
          const insideHorizontally = (box: DOMRect) =>
            box.width > 0 && box.left >= bounds.left - 0.5 && box.right <= bounds.right + 0.5;
          return {
            hand: cards.length === 6 && cards.every((card) => insideHorizontally(card.getBoundingClientRect())),
            strip: !!strip && insideHorizontally(strip) && strip.height > 0 &&
              strip.top >= bounds.top - 0.5 && strip.bottom <= bounds.bottom + 0.5,
          };
        })).toEqual({ hand: true, strip: true });
        await page.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
        const settled = await painted();
        expect(Math.abs(settled.strip - dropped.strip)).toBeLessThanOrEqual(0.5);
        expect(Math.abs(settled.fan - dropped.fan)).toBeLessThanOrEqual(0.5);
      });
    }
  });
}

test.describe("live band fit at 1366x768", () => {
  test.use({ viewport: { width: 1366, height: 768 }, hasTouch: false });

  const boardColumn = (page: Page) => page.locator("[data-game-board-column]");
  const railWidget = (page: Page) => page.locator("[data-flex-zone='actionRail']");
  const pilesWidget = (page: Page) => page.locator("[data-flex-zone='playerPiles']");
  const barSlot = (page: Page) => page.locator("[data-player-bar-slot]");
  const handFan = (page: Page) => page.locator("[data-slim-player-hand]");
  const splitter = (page: Page) => page.locator("[data-flex-splitter='top']");
  const logPanel = (page: Page) => page.getByRole("region", { name: "Game log panel", exact: true });

  async function editLayout(page: Page) {
    // The shortcut is only heard once the board has mounted its hand.
    await expect(page.locator("[data-slim-player-hand] [data-hand-card]")).toHaveCount(6);
    await page.keyboard.press("Control+Shift+L");
    await expect(splitter(page)).toBeVisible();
  }

  async function leaveEditor(page: Page) {
    await page.keyboard.press("Escape");
    await expect(splitter(page)).toHaveCount(0);
  }

  const savedWidgetOffset = (page: Page, key: "playerHud" | "actionRail" = "playerHud") => page.evaluate((key) => {
    const saved = JSON.parse(localStorage.getItem("phase-preferences") ?? "null") as
      { state?: { flexLayout?: { widgets?: Record<string, { dx: number; dy: number }> } } } | null;
    return saved?.state?.flexLayout?.widgets?.[key] ?? null;
  }, key);

  async function parkBarRight(page: Page) {
    const hud = page.locator("[data-player-bar-slot] [data-flex-zone='playerHud']");
    await expect(hud.locator("[data-two-mains]")).toBeVisible();
    await page.evaluate(async () => { await document.fonts.ready; });
    const box = (await hud.boundingBox())!;
    const at = { x: box.x + box.width / 2, y: box.y + box.height / 2 };
    await page.mouse.move(at.x, at.y);
    await page.mouse.down();
    await page.mouse.move(at.x + 1500, at.y, { steps: 12 });
    await page.mouse.up();
    await expect.poll(() => savedWidgetOffset(page)).not.toBeNull();
    await expect.poll(async () => {
      const column = (await boardColumn(page).boundingBox())!;
      const bar = (await hud.boundingBox())!;
      return Math.abs(column.x + column.width - bar.x - bar.width);
    }, "bar parked flush with the right edge").toBeLessThanOrEqual(1);
    const saved = (await savedWidgetOffset(page))!;
    expect(saved.dx, "a positive rightward offset was saved").toBeGreaterThan(0);
    return saved;
  }

  async function raiseRail(page: Page) {
    const slot = (await barSlot(page).boundingBox())!;
    const fan = (await handFan(page).boundingBox())!;
    const rail = railWidget(page);
    const box = (await rail.boundingBox())!;
    const bandTop = Math.min(slot.y, fan.y);
    await dragRail(page, rail, 0, bandTop - (box.y + box.height) - 48);
  }

  async function expectRailAboveBand(page: Page) {
    await expect.poll(async () => {
      const slot = (await barSlot(page).boundingBox())!;
      const fan = (await handFan(page).boundingBox())!;
      const rail = (await railWidget(page).boundingBox())!;
      return Math.min(slot.y, fan.y) - rail.y - rail.height;
    }, "rail clears the top of the band").toBeGreaterThan(0);
  }

  async function expectParkedBand(page: Page, saved: { dx: number; dy: number }, handCount = 6) {
    await expect.poll(() => bandProblems(boardColumn(page), null, { handCount, checkRightmostControl: true })).toEqual([]);
    expect(await savedWidgetOffset(page)).toEqual(saved);
  }

  async function parkBarWithRailAbove(page: Page, options: { preservePreferences?: boolean; zonePiles?: boolean } = {}) {
    await loadBoard(page, 2, "art_crop", options);
    await openLog(page);
    await editLayout(page);
    const saved = await parkBarRight(page);
    await raiseRail(page);
    await leaveEditor(page);
    await expectRailAboveBand(page);
    await expectParkedBand(page, saved);
    return saved;
  }

  async function dragFrom(page: Page, handle: Locator, dx: number) {
    await expect(handle).toBeVisible();
    const box = (await handle.boundingBox())!;
    const at = { x: box.x + box.width / 2, y: box.y + box.height / 2 };
    expect(await handle.evaluate((element, point) =>
      element.contains(document.elementFromPoint(point.x, point.y)), at), "the drag starts on its handle").toBe(true);
    await page.mouse.move(at.x, at.y);
    await page.mouse.down();
    await page.mouse.move(at.x + dx, at.y, { steps: 12 });
    await page.mouse.up();
  }

  test("skips bar measurements for board shake and corner cap writes but measures a piles scale change", async ({ page }) => {
    await loadBoard(page, 2, "art_crop");
    await openLog(page);
    const hudSelector = "[data-player-bar-slot] [data-flex-zone='playerHud']";
    await expect(page.locator(hudSelector).locator("[data-two-mains]")).toBeVisible();
    await page.evaluate(async () => { await document.fonts.ready; });

    const reads = await boardColumn(page).evaluate(async (element, hudSelector) => {
      const column = element as HTMLElement;
      const nextFrame = () => new Promise<number>(requestAnimationFrame);
      const waitFrames = async (count: number) => {
        for (let frame = 0; frame < count; frame += 1) await nextFrame();
      };
      const originalRect = Element.prototype.getBoundingClientRect;
      let count = 0;
      Element.prototype.getBoundingClientRect = function (this: Element) {
        if (this.matches(hudSelector)) count += 1;
        return originalRect.call(this);
      };
      const style = column.style;
      const capProperty = "--corner-grow-cap";
      const pilesProperty = "--player-piles-widget-scale";
      const originalStyles = ["transform", capProperty, pilesProperty].map((property) => ({
        property, value: style.getPropertyValue(property), priority: style.getPropertyPriority(property),
      }));

      try {
        await new Promise<void>((resolve) => window.setTimeout(resolve, 300));
        const cap = getComputedStyle(column).getPropertyValue(capProperty).trim();
        // Resolve the column's --corner-scale calc() through zoom, using an out-of-flow probe.
        const probe = document.createElement("div");
        probe.style.position = "absolute";
        probe.style.zoom = "var(--corner-scale, 1)";
        column.append(probe);
        const cornerScale = Number(getComputedStyle(probe).zoom);
        probe.remove();
        if (!(cornerScale > 0 && Number(cap || "99") >= cornerScale)) {
          throw new Error("The fixture must start with the rail at its uncapped corner scale");
        }
        const sweepStart = Math.max(1, cornerScale, Number(cap));

        // Clear both declarations before counting, so adding them starts from their absence.
        style.removeProperty("transform");
        style.removeProperty(capProperty);
        await waitFrames(3);
        const before = count;

        // Add both on the first frame, then change their values frame by frame.
        await nextFrame();
        style.transform = "translate(0px, 0px)";
        style.setProperty(capProperty, String(sweepStart));
        await waitFrames(3);
        const afterAdd = count;
        for (let frame = 1; frame <= 30; frame += 1) {
          await nextFrame();
          style.transform = `translate(${frame % 7 - 3}px, ${(2 * frame) % 5 - 2}px)`;
          style.setProperty(capProperty, String(sweepStart + frame / 100));
        }
        await waitFrames(3);
        const afterSweep = count;

        // Clear both again, as the board does when the shake and the cap end.
        style.removeProperty("transform");
        style.removeProperty(capProperty);
        await waitFrames(3);
        const afterClear = count;

        style.setProperty(pilesProperty, "1.2");
        await waitFrames(3);
        return { before, afterAdd, afterSweep, afterClear, afterPilesScale: count };
      } finally {
        Element.prototype.getBoundingClientRect = originalRect;
        for (const { property, value, priority } of originalStyles) style.setProperty(property, value, priority);
      }
    }, hudSelector);

    expect(reads.afterAdd, "adding board shake and corner cap declarations").toBe(reads.before);
    expect(reads.afterSweep, "board shake and corner cap writes").toBe(reads.before);
    expect(reads.afterClear, "clearing board shake and corner cap declarations").toBe(reads.before);
    expect(reads.afterPilesScale, "piles scale change").toBeGreaterThan(reads.afterClear);
  });

  test("refits a bar parked on the right when the rail moves above the band and Escape closes the editor", async ({ page }) => {
    await loadBoard(page, 2, "art_crop");
    await openLog(page);
    await editLayout(page);
    const saved = await parkBarRight(page);
    // Exercise the fit at the end of the translate transition as well as the initial shift write.
    await page.emulateMedia({ reducedMotion: "no-preference" });
    const slot = barSlot(page);
    const before = (await slot.boundingBox())!;
    await raiseRail(page);
    await leaveEditor(page);

    await expectRailAboveBand(page);
    await expect.poll(() => slot.evaluate((element, left) =>
      element.getBoundingClientRect().left > left + 1 && element.getAnimations().length === 0, before.x),
      "the bar's home moves right and settles").toBe(true);
    await expect.poll(() => bandProblems(boardColumn(page))).toEqual([]);
    const shownDx = await slot.locator("[data-flex-zone='playerHud']").evaluate((element) => {
      const { transform } = getComputedStyle(element);
      return new DOMMatrixReadOnly(transform === "none" ? undefined : transform).e;
    });
    expect(shownDx).toBeLessThan(saved.dx);
    expect(await savedWidgetOffset(page)).toEqual(saved);
  });

  for (const ending of ["Escape", "closing and reopening the log", "resizing down and back"] as const) {
    test(`fits the hand and bar after dragging the rail left and ${ending === "Escape" ? "pressing Escape" : ending}`, async ({ page }) => {
      await loadBoard(page, 2, "art_crop");
      await openLog(page);
      await editLayout(page);
      await dragRail(page, railWidget(page), -3000);
      await leaveEditor(page);
      const board = boardColumn(page);
      await expect.poll(() => bandProblems(board, "left")).toEqual([]);

      if (ending === "closing and reopening the log") {
        await logPanel(page).getByRole("button", { name: "Close game log", exact: true }).click();
        await expect(logPanel(page)).toBeHidden();
        await expect.poll(() => bandProblems(board)).toEqual([]);
        await openLog(page);
        await expect.poll(() => bandProblems(board, "left")).toEqual([]);
      }
      if (ending === "resizing down and back") {
        await page.setViewportSize({ width: 1280, height: 720 });
        await expect.poll(() => bandProblems(board)).toEqual([]);
        await page.setViewportSize({ width: 1366, height: 768 });
        await expect.poll(() => bandProblems(board, "left")).toEqual([]);
      }
    });
  }

  test("refits the parked bar when the piles scale up", async ({ page }) => {
    const saved = await parkBarWithRailAbove(page, { zonePiles: true });
    const piles = pilesWidget(page);
    for (const zone of ["exile", "graveyard", "library"]) {
      await expect(piles.locator(`[data-${zone}-pile]`)).toBeVisible();
    }
    const barHome = () => barSlot(page).locator("[data-flex-zone='playerHud']").evaluate((bar) => {
      const transform = getComputedStyle(bar).transform;
      const dx = new DOMMatrixReadOnly(transform === "none" ? undefined : transform).e;
      return { left: bar.getBoundingClientRect().left - dx, dx };
    });
    await editLayout(page);
    const before = await barHome();
    const width = (await piles.boundingBox())!.width;
    await dragFrom(page, piles.getByRole("slider", { name: "Resize", exact: true }), 45);
    await leaveEditor(page);
    await expect.poll(async () => (await piles.boundingBox())!.width).toBeGreaterThan(width * 1.2);
    await expect.poll(async () => (await barHome()).left, "the bar's home moved right").toBeGreaterThan(before.left + 1);
    await expectParkedBand(page, saved);
    await expect.poll(async () => (await barHome()).dx, "the painted offset was fitted to the new home").toBeLessThan(before.dx - 1);
  });

  test("refits the parked bar as the log closes and reopens", async ({ page }) => {
    const saved = await parkBarWithRailAbove(page);
    await logPanel(page).getByRole("button", { name: "Close game log", exact: true }).click();
    await expect(logPanel(page)).toBeHidden();
    await expectParkedBand(page, saved);
    await openLog(page);
    await expectParkedBand(page, saved);
  });

  test("refits the parked bar as the viewport shrinks and grows", async ({ page }) => {
    const saved = await parkBarWithRailAbove(page);
    await page.setViewportSize({ width: 1280, height: 720 });
    await expectParkedBand(page, saved);
    await page.setViewportSize({ width: 1366, height: 768 });
    await expectParkedBand(page, saved);
  });

  test("refits the parked bar after the piles are dropped on the right", async ({ page }) => {
    const saved = await parkBarWithRailAbove(page, { zonePiles: true });
    const piles = pilesWidget(page);
    await editLayout(page);
    const board = (await boardColumn(page).boundingBox())!;
    const start = (await piles.boundingBox())!;
    const centre = board.x + board.width / 2;
    await dragFrom(page, piles.locator("[data-library-pile]"), centre + 120 - (start.x + start.width / 2));
    await leaveEditor(page);
    await expect.poll(async () => {
      const box = (await piles.boundingBox())!;
      return box.x + box.width / 2;
    }, "the pile cluster crossed the board centre").toBeGreaterThan(centre);
    await expectParkedBand(page, saved);
  });

  test("fits the parked bar and raised rail on reload with both offsets saved", async ({ page }) => {
    const saved = await parkBarWithRailAbove(page, { preservePreferences: true });
    const railOffset = await savedWidgetOffset(page, "actionRail");
    expect(railOffset?.dy).toBeLessThan(0);

    await page.reload();
    await page.goto("/");
    await importBoardState(page, boardState(2));
    await expect(page.locator("[data-command-dock='player'] button[data-object-id]").first()).toBeVisible({ timeout: 30_000 });
    await expect(logPanel(page)).toBeVisible();
    await expectRailAboveBand(page);
    await expectParkedBand(page, saved);
    expect(await savedWidgetOffset(page, "actionRail")).toEqual(railOffset);
  });

  test("fits the parked bar when a Forest leaves the hand", async ({ page }) => {
    const saved = await parkBarWithRailAbove(page);
    const hand = handFan(page).locator("[data-hand-card]");
    await dblclickVisibleHandCard(page, hand.nth(3));
    await page.mouse.move(2, 2);
    await expect(hand).toHaveCount(5);
    await expectParkedBand(page, saved, 5);
  });

  test("fits the parked bar when the raised rail scales up", async ({ page }) => {
    const saved = await parkBarWithRailAbove(page);
    const rail = railWidget(page);
    await editLayout(page);
    const width = (await rail.boundingBox())!.width;
    await dragFrom(page, rail.getByRole("slider", { name: "Resize", exact: true }), -60);
    await leaveEditor(page);
    await expect.poll(async () => (await rail.boundingBox())!.width).toBeGreaterThan(width);
    await expectRailAboveBand(page);
    await expectParkedBand(page, saved);
  });

  test("fits a bar parked on the right when the log opens", async ({ page }) => {
    await loadBoard(page, 2, "art_crop");
    await editLayout(page);
    const saved = await parkBarRight(page);
    await leaveEditor(page);
    await openLog(page);

    await expect.poll(() => bandProblems(boardColumn(page))).toEqual([]);
    expect(await savedWidgetOffset(page)).toEqual(saved);
  });
});

// The saved-rail 'middle' cases at 1366x768 have no room beside the rail, so bandProblems exempts
// probes the rail covers. With a wide board the rail fits inside the column with the whole band
// in the pocket between the piles and the rail: the band must take that pocket rather than stay at
// its padded centre under the rail, and every hand card and bar button must take the pointer with
// no exemption.
test.describe("a rail inside the board with room beside it", () => {
  for (const [width, height] of [[1920, 1080], [1600, 900]] as const) {
    test.describe(`${width}x${height}`, () => {
      test.use({ viewport: { width, height }, hasTouch: false });

      test("keeps the band in the pocket beside the rail with nothing of it under the rail", async ({ page }) => {
        await loadBoard(page, 2, "art_crop");
        const board = page.locator("[data-game-board-column]");
        const rail = page.locator("[data-flex-zone='actionRail']");
        const splitter = page.locator("[data-flex-splitter='top']");
        // The shortcut is only heard once the board has mounted its hand.
        await expect(page.locator("[data-slim-player-hand] [data-hand-card]")).toHaveCount(6);
        await page.keyboard.press("Control+Shift+L");
        await expect(splitter).toBeVisible();

        // Put the rail's left edge 120px right of where the band's right end would be if the band
        // started at the pile cluster's right edge: pilesRight + bandWidth + 120.
        const dx = await page.evaluate(() => {
          const column = document.querySelector("[data-game-board-column]")!.getBoundingClientRect();
          const railBox = document.querySelector("[data-flex-zone='actionRail']")!.getBoundingClientRect();
          const boxes = [
            ...Array.from(document.querySelectorAll("[data-flex-zone='playerHandRow'] [data-hand-card]")),
            ...Array.from(document.querySelectorAll("[data-player-bar-slot] [data-two-mains]")),
          ].map((node) => node.getBoundingClientRect());
          if (boxes.length === 0) throw new Error("The band has no painted boxes to measure");
          const bandWidth = Math.max(...boxes.map((box) => box.right)) - Math.min(...boxes.map((box) => box.left));
          const piles = document.querySelector("[data-flex-zone='playerPiles']")?.getBoundingClientRect();
          const pilesRight = piles && piles.width > 0 ? piles.right : column.left;
          // The centring needs the band's padded width (the hand's side padding and the strip's end padding
          // come on top of the painted boxes) plus its minimum gap on each side, so leave 120px of slack.
          const targetLeft = pilesRight + bandWidth + 120;
          if (targetLeft + railBox.width > column.right) {
            throw new Error(
              `The ${innerWidth}x${innerHeight} board has no room for a rail inside the column beside the ` +
              `band: the rail would end at ${targetLeft + railBox.width}px, past the column's right edge ${column.right}px`,
            );
          }
          return targetLeft - railBox.left;
        });
        await dragRail(page, rail, dx);
        await page.keyboard.press("Escape");
        await expect(splitter).toHaveCount(0);

        // No exemption: the rail is beside the band now, so every hand card and the bar strip must be
        // inside the board column taking the pointer, and the middle card and first bar button must
        // take the pointer at their probes.
        await expect.poll(() => bandProblems(board), "the band fits beside the rail without an exemption").toEqual([]);
        // The band sits in the pocket between the piles and the rail, overlapping the rail vertically,
        // and none of its painted boxes intersects the rail's painted box horizontally.
        await expect.poll(() => page.evaluate(() => {
          const column = document.querySelector("[data-game-board-column]")!.getBoundingClientRect();
          const railBox = document.querySelector("[data-flex-zone='actionRail']")!.getBoundingClientRect();
          const boxes = [
            ...Array.from(document.querySelectorAll("[data-flex-zone='playerHandRow'] [data-hand-card]")),
            ...Array.from(document.querySelectorAll("[data-player-bar-slot] [data-two-mains]")),
          ].map((node) => node.getBoundingClientRect());
          const piles = document.querySelector("[data-flex-zone='playerPiles']")?.getBoundingClientRect();
          const pilesRight = piles && piles.width > 0 ? piles.right : column.left;
          const bandWidth = Math.max(...boxes.map((box) => box.right)) - Math.min(...boxes.map((box) => box.left));
          const bandTop = Math.min(...boxes.map((box) => box.top));
          const bandBottom = Math.max(...boxes.map((box) => box.bottom));
          return {
            sideFits: railBox.left - pilesRight >= bandWidth,
            railOverlapsBand: railBox.top < bandBottom && railBox.bottom > bandTop,
            bandClearOfRail: boxes.every((box) => box.right <= railBox.left || box.left >= railBox.right),
            // No hand card (probed 6px below its top edge, as in use) and no enabled bar control has the rail
            // under its probe point. (Fan cards overlap each other, so only the rail counts as covering.)
            covered: [
              ...Array.from(document.querySelectorAll("[data-flex-zone='playerHandRow'] [data-hand-card]")).filter((card) => {
                const box = card.getBoundingClientRect();
                return !!document.elementFromPoint(box.left + box.width / 2, box.top + 6)?.closest("[data-flex-zone='actionRail']");
              }).map(() => "hand card"),
              ...Array.from(document.querySelectorAll("[data-player-bar-slot] button:enabled")).filter((button) => {
                const box = button.getBoundingClientRect();
                return button.getClientRects().length > 0 && getComputedStyle(button).visibility === "visible" &&
                  !!document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2)?.closest("[data-flex-zone='actionRail']");
              }).map(() => "bar control"),
            ],
          };
        }), "the band sits in the pocket beside the piles, clear of the overlapping rail").toEqual({
          sideFits: true, railOverlapsBand: true, bandClearOfRail: true, covered: [],
        });
      });
    });
  }
});

// The commander's home grows with the rail, so it is part of what limits an enlargement beside the
// player's own cards. A permanent is put where only the home (the tallest part of the rail) would
// reach it at that scale, and the status line and the panel, which are lower, would not until later:
// an enlarged rail stops there. Without the home in the limit it would grow on to its other limit.
test("on the narrow rail, the commander's home is what stops an enlargement beside a permanent", async ({ page }) => {
  await page.setViewportSize({ width: 1100, height: 768 });
  await loadBoard(page, 2, "art_crop", { railScale: 2 });
  await expect(page.locator("[data-commander-home] [data-command-dock='player']")).toBeVisible({ timeout: 30_000 });
  const paintedScale = () => page.evaluate(() => {
    const rail = document.querySelector<HTMLElement>("[data-flex-zone='actionRail']")!;
    return Math.round((rail.getBoundingClientRect().width / rail.offsetWidth) * 100) / 100;
  });
  // The enlargement is limited at all: 2x was asked for. The permanent then holds it to half way between 1x and that limit.
  await expect.poll(paintedScale).toBeLessThan(2);
  const limit = await paintedScale();
  expect(limit).toBeGreaterThan(1.1);
  const target = Math.round(((1 + limit) / 2) * 100) / 100;
  await page.evaluate((target) => {
    const rail = document.querySelector<HTMLElement>("[data-flex-zone='actionRail']")!;
    const box = rail.getBoundingClientRect();
    const scale = box.width / rail.offsetWidth;
    const home = document.querySelector("[data-commander-home] > *")!.getBoundingClientRect();
    const reach = (box.bottom - home.top) / scale;
    const card = document.createElement("div");
    card.setAttribute("data-permanent-card", "probe");
    card.setAttribute("data-probe-surface", "");
    Object.assign(card.style, { position: "fixed", width: "40px", height: "40px", pointerEvents: "none", opacity: "0" });
    document.querySelector("[data-testid='player-area-0']")!.append(card);
    // Its bottom edge is level with where the home meets it at `target`; its right edge is near the rail's.
    const wantBottom = box.bottom - target * reach;
    const wantRight = box.right - 8;
    card.style.left = `${wantRight - 40}px`;
    card.style.top = `${wantBottom - 40}px`;
    const got = card.getBoundingClientRect();
    card.style.left = `${wantRight - 40 - (got.right - wantRight)}px`;
    card.style.top = `${wantBottom - 40 - (got.bottom - wantBottom)}px`;
  }, target);
  await expect.poll(paintedScale).toBeLessThanOrEqual(target + 0.02);
  expect(await paintedScale()).toBeGreaterThanOrEqual(target - 0.03);
});

// A reconnect makes the board out of date: the commander in the rail's home takes no input while the
// banner is up (hover, tap, keyboard), a drag already under way sends nothing on release, and all of
// it works again once the game is back. Modelled on the real reconnect in attackTargetPicker.spec.ts.
test("the commander in the rail's home takes no input during a reconnect and casts again after it", async ({ page }) => {
  await page.setViewportSize({ width: 1366, height: 768 });
  const state = boardState(2);
  const commanderId = Number(Object.values(state.objects as Record<string, SavedCard & { id: number }>)
    .find((object) => object.zone === "Command" && (object as unknown as { owner: number }).owner === 0)!.id);
  const cast = { type: "CastSpell", data: { object_id: commanderId, card_id: commanderId, targets: [] } } as never;
  let release!: () => void;
  const back = new Promise<void>((resolve) => { release = resolve; });
  const { sockets, actions } = await openOnlineFixture(page, state as never, {
    database, playerCount: 2, yourPlayer: 0, resume: back,
    legalActions: [cast], legalActionsByObject: { [commanderId]: [cast] },
    preferences: { commandZoneDisplay: "inline", multiplayerBoardLayout: "focused" },
  });
  const card = page.locator("[data-commander-home] [data-command-dock='player'] button[data-object-id]").first();
  await expect(card).toBeVisible({ timeout: 30_000 });
  const preview = page.locator("[data-card-preview]");
  const centre = async () => { const b = (await card.boundingBox())!; return { x: b.x + b.width / 2, y: b.y + b.height / 2 }; };
  const casts = () => actions.filter(({ action }) => action.type === "CastSpell").length;
  // Each gesture, with what it should do: a hover or a tap shows the card, and the card takes keyboard focus.
  const gestures = async (works: boolean) => {
    const seen: Record<string, boolean> = {};
    // The pointer moves off the card, and a press lands away from it: a tap's preview stays until a press elsewhere.
    const settle = async () => {
      await page.mouse.move(6, 6);
      await page.mouse.move(2, 2);
      await page.evaluate(() => document.body.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, clientX: 2, clientY: 2 })));
      await page.keyboard.press("Escape");
      await expect(preview).toHaveCount(0);
    };
    // A preview comes and goes within moments: look for it while it lasts.
    const quiet = async () => {
      for (let sample = 0; sample < 12; sample++) {
        if ((await preview.count()) > 0) return true;
        await page.waitForTimeout(25);
      }
      return false;
    };
    let at = await centre();
    await page.mouse.move(at.x, at.y);
    seen.hover = await quiet();
    await settle();
    // A real touchscreen tap: a touch enter opens no hover preview, so only the card's click can show it.
    at = await centre();
    await page.touchscreen.tap(Math.round(at.x), Math.round(at.y));
    seen.tap = await quiet();
    await settle();
    // The keyboard reaches the card only while the home is live: an inert home takes no focus.
    // Real Tab presses walk the page's whole focus order once, until the card takes focus or the walk comes round again.
    await page.evaluate(() => {
      (document.activeElement as HTMLElement | null)?.blur();
      (window as unknown as { tabWalk: WeakSet<Element> }).tabWalk = new WeakSet();
    });
    let step = "new";
    for (let press = 0; press < 400 && step === "new"; press++) {
      await page.keyboard.press("Tab");
      step = await card.evaluate((el) => {
        const at = document.activeElement;
        if (at === el) return "card";
        const walk = (window as unknown as { tabWalk: WeakSet<Element> }).tabWalk;
        if (!at || at === document.body) return walk.has(document.body) ? "round" : (walk.add(document.body), "new");
        return walk.has(at) ? "round" : (walk.add(at), "new");
      });
    }
    seen.keyboard = step === "card";
    await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
    await settle();
    expect(seen, works ? "after the reconnect" : "during the reconnect").toEqual({ hover: works, tap: works, keyboard: works });
  };
  await gestures(true);

  // A drag begun before the banner: lifted, then the connection drops, then released.
  let at = await centre();
  await page.mouse.move(at.x, at.y);
  await page.mouse.down();
  await page.mouse.move(at.x, at.y - 140, { steps: 10 });
  // Premise: the card is in the hand of the pointer.
  await expect(page.locator("[data-command-card-carried]")).toHaveCount(1);
  await sockets[0].close();
  const reconnecting = page.getByText(/^Reconnecting… \(attempt/);
  await expect(reconnecting).toBeVisible();
  // The banner cancels the drag under way: the card goes home while the button is still held.
  await expect(page.locator("[data-command-card-carried]")).toHaveCount(0);
  await page.mouse.up();
  await page.waitForTimeout(300);
  expect(casts(), "a drag started before the banner sends nothing on release").toBe(0);

  // A fresh drag during the banner does not start either.
  at = await centre();
  await page.mouse.move(at.x, at.y);
  await page.mouse.down();
  await page.mouse.move(at.x, at.y - 140, { steps: 10 });
  // Nothing is lifted while the button is held: a card that lifted and then refused to drop would show here.
  for (let sample = 0; sample < 12; sample++) {
    expect(await page.locator("[data-command-card-carried]").count(), "no card lifts during the reconnect").toBe(0);
    await page.waitForTimeout(25);
  }
  await page.mouse.up();
  await page.waitForTimeout(300);
  expect(casts()).toBe(0);
  await gestures(false);

  release();
  await expect(reconnecting).toBeHidden();
  await gestures(true);
  at = await centre();
  await page.mouse.move(at.x, at.y);
  await page.mouse.down();
  await page.mouse.move(at.x, at.y - 140, { steps: 10 });
  await page.mouse.up();
  await expect.poll(casts).toBe(1);
});
