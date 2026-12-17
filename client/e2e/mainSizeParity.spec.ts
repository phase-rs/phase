/// <reference lib="dom" />
import { readFileSync } from "node:fs";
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
  tapped?: boolean;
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

function boardState(seats: number, handSize = 10, multicolor = false) {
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
    if (multicolor) {
      add(commander, seat, "Battlefield");
      add({ ...commander, tapped: true }, seat, "Battlefield");
    }
    add(commander, seat, "Command");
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

async function loadBoard(page: Page, seats: number, display: "full_card" | "art_crop", handSize = 10, multicolor = false) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ layout, display }) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language: "en", nativeEngineEnabled: false, animationSpeedMultiplier: 0,
        boardBackground: "none", battlefieldCardDisplay: display, cardSize: "large", flexLayout: { scales: { actionRail: 2 } },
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
  await page.getByRole("textbox").fill(JSON.stringify(boardState(seats, handSize, multicolor)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
}


// What main paints for this board (same fixture on upstream main 0a9f324d56):
// the first hand card's width with a ten-card hand, Large cards, a saved 2x rail.
const MAIN_HAND_WIDTH: Record<string, number> = {
  "1920 closed": 219.2, "1920 log": 145.4,
  "2560 closed": 343.4, "2560 log": 276.9,
  "3840 closed": 515.1, "3840 log": 515.1,
};

// Cards a rail control covers on upstream main with this same board: the 2560 log-open hand already runs under main's rail. The head covers no more.
const MAIN_COVERED: Record<string, number[]> = { "2560 log": [9] };

async function openLog(page: Page) {
  await page.getByRole("button", { name: "Game menu", exact: true }).click();
  await page.getByRole("button", { name: "Open Game Log", exact: true }).click();
  await expect(page.getByRole("region", { name: "Game log panel", exact: true })).toBeVisible();
}

const measure = (page: Page) => page.evaluate(() => {
  const hand = Array.from(document.querySelectorAll("[data-flex-zone='playerHandRow'] [data-hand-card]")).map((card) => card.getBoundingClientRect());
  const controls = Array.from(document.querySelectorAll("[data-mobile-action-right] button")).map((button) => button.getBoundingClientRect())
    .filter((box) => box.width > 0 && box.height > 0);
  const overlap = (a: DOMRect, b: DOMRect) =>
    Math.max(0, Math.min(a.right, b.right) - Math.max(a.left, b.left)) * Math.max(0, Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top));
  const land = document.querySelector("[data-testid='player-area-0'] [data-flex-zone='lands-col'] [data-permanent-card]");
  const header = land?.querySelector("div.shrink-0.z-10");
  return {
    handCount: hand.length,
    handWidth: hand.length ? hand[0].width : 0,
    covered: hand.flatMap((card, index) => controls.some((control) => overlap(card, control) > 0.5) ? [index] : []),
    railWidth: document.querySelector("[data-flex-zone='actionRail']")?.getBoundingClientRect().width ?? 0,
    header: header && land ? {
      height: header.getBoundingClientRect().height,
      share: header.getBoundingClientRect().height / land.getBoundingClientRect().height,
      padding: Number.parseFloat(getComputedStyle(header).paddingLeft),
      fontSize: Number.parseFloat(getComputedStyle(header.querySelector("span")!).fontSize),
    } : null,
  };
});

for (const [width, height] of [[1920, 1080], [2560, 1440], [3840, 2160]] as const) {
  for (const log of [false, true]) {
    test(`${width}x${height} log ${log ? "open" : "closed"}: a ten-card hand keeps main's card size and no rail control covers a card`, async ({ page }) => {
      await page.setViewportSize({ width, height });
      await loadBoard(page, 2, "full_card");
      await expect(page.getByTestId("player-area-0").locator("[data-permanent-card]").first()).toBeVisible({ timeout: 30_000 });
      if (log) await openLog(page);
      const expected = MAIN_HAND_WIDTH[`${width} ${log ? "log" : "closed"}`];
      await page.waitForTimeout(1500);
      await expect.poll(async () => {
        const m = await measure(page);
        const baseline = MAIN_COVERED[`${width} ${log ? "log" : "closed"}`] ?? [];
        // Covering fewer cards than main is fine; covering one main leaves clear is not.
        return { handCount: m.handCount, atLeastMain: m.handWidth >= expected - 0.6, newlyCovered: m.covered.filter((index) => !baseline.includes(index)) };
      }).toEqual({ handCount: 10, atLeastMain: true, newlyCovered: [] });
    });
  }
}

test("3840x2160: the corner column still grows when the fan leaves it room", async ({ page }) => {
  await page.setViewportSize({ width: 3840, height: 2160 });
  await loadBoard(page, 2, "full_card", 3);
  await expect(page.getByTestId("player-area-0").locator("[data-permanent-card]").first()).toBeVisible({ timeout: 30_000 });
  await page.waitForTimeout(1500);
  // Main's rail is 688px (a 2x saved scale of its 344px column); at 4K it grows by 1.6x into the spare room.
  await expect.poll(async () => (await measure(page)).railWidth).toBeGreaterThan(1000);
  expect((await measure(page)).covered).toEqual([]);
});

// The name bar's 1080p sizes (20px tall, 11.5px text, 6px padding) are its
// ceilings there, and they grow with the screen: 26.7px at 1440p, 40px at 4K.
for (const [width, height, scale] of [[1920, 1080, 1], [2560, 1440, 4 / 3], [3840, 2160, 2]] as const) {
  test(`${width}x${height}: the art-crop name bar is the 1080p one times ${scale.toFixed(2)}`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadBoard(page, 2, "art_crop");
    await expect(page.getByTestId("player-area-0").locator("[data-permanent-card]").first()).toBeVisible({ timeout: 30_000 });
    await expect.poll(async () => (await measure(page)).header?.height).toBeCloseTo(20 * scale, 0);
    const header = (await measure(page)).header!;
    expect(header.fontSize).toBeCloseTo(11.5 * scale, 1);
    expect(header.padding).toBeCloseTo(6 * scale, 1);
    // Allow rounding when checking the measured land header against 18% of the card height.
    expect(header.share).toBeLessThanOrEqual(0.181);
  });
}

// How far a capital's accent and a letter's tail reach past each name's clip
// edges, from the font's own metrics in layout pixels, so a tapped card's turn
// does not change the reading. The sample covers accented Latin capitals and the descenders in g, y and p.
const nameClips = (page: Page) => page.evaluate(() => {
  const context = document.createElement("canvas").getContext("2d")!;
  return Array.from(document.querySelectorAll<HTMLElement>("[data-permanent-card] div.shrink-0.z-10 > span")).map((name) => {
    const style = getComputedStyle(name);
    context.font = `${style.fontWeight} ${style.fontSize} ${style.fontFamily}`;
    const text = context.measureText("\u00c9\u00c4\u00d1gyp");
    const lineHeight = Number.parseFloat(style.lineHeight);
    const baseline = (lineHeight - text.fontBoundingBoxAscent - text.fontBoundingBoxDescent) / 2 + text.fontBoundingBoxAscent;
    return {
      name: name.textContent,
      accentCut: text.actualBoundingBoxAscent - baseline - Number.parseFloat(style.paddingTop),
      tailCut: baseline + text.actualBoundingBoxDescent - lineHeight - Number.parseFloat(style.paddingBottom),
    };
  });
});

// The rows at 568x320 hold the smallest names the board draws (6.5px).
for (const [width, height, seats] of [[568, 320, 2], [1920, 1080, 2], [1920, 1080, 6], [3840, 2160, 2]] as const) {
  test(`${width}x${height} ${seats} seats: art-crop names keep their accents and the tails of g, y and p`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadBoard(page, seats, "art_crop", 3, true);
    await expect(page.getByTestId("player-area-0").locator("[data-permanent-card]").first()).toBeVisible({ timeout: 30_000 });
    // One colour, colourless and multicolour bars.
    await expect.poll(async () => (await nameClips(page)).map(({ name }) => name))
      .toEqual(expect.arrayContaining(["Grizzly Bears", "Pithing Needle", "Progenitus"]));
    const names = await nameClips(page);
    expect(names.filter(({ tailCut }) => !(tailCut <= 0))).toEqual([]);
    expect(names.filter(({ accentCut }) => !(accentCut <= 0))).toEqual([]);
  });
}
