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

function boardState(seats: number, handSize = 10) {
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

async function loadBoard(page: Page, seats: number, display: "full_card" | "art_crop", handSize = 10) {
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
  await page.getByRole("textbox").fill(JSON.stringify(boardState(seats, handSize)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
}


// The slim hand keeps one card width whatever the hand holds; the fan absorbs
// the width budget through overlap instead. Comparing against a one-card hand
// at the same viewport and preferences is the point: a hand-count divisor that
// crept back into `--hand-card-w` would shrink both sides of a self-comparison
// and pass, but not this one. The face is read untransformed (a card's fan tilt
// would otherwise feed the hand count into the measurement).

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
  const face = document.querySelector<HTMLElement>("[data-flex-zone='playerHandRow'] [data-hand-card] [data-hand-card-face]");
  return {
    handCount: hand.length,
    // The face's used width: layout only, with no fan rotation or lift applied.
    faceWidth: face ? Number.parseFloat(getComputedStyle(face).width) : 0,
    covered: hand.flatMap((card, index) => controls.some((control) => overlap(card, control) > 0.5) ? [index] : []),
    railWidth: document.querySelector("[data-flex-zone='actionRail']")?.getBoundingClientRect().width ?? 0,
    headerHeight: header?.getBoundingClientRect().height ?? null,
  };
});

for (const [width, height] of [[1920, 1080], [2560, 1440], [3840, 2160]] as const) {
  for (const log of [false, true]) {
    test(`${width}x${height} log ${log ? "open" : "closed"}: one, ten and thirty cards share one face width, and no rail control covers the hand`, async ({ page }) => {
      await page.setViewportSize({ width, height });
      // Same viewport, preferences and log state for the baseline and both
      // hand sizes, so the only variable left is the number of cards.
      const faceWidthAt = async (handSize: number) => {
        await loadBoard(page, 2, "full_card", handSize);
        await expect(page.getByTestId("player-area-0").locator("[data-permanent-card]").first()).toBeVisible({ timeout: 30_000 });
        if (log) await openLog(page);
        await page.waitForTimeout(1500);
        await expect.poll(async () => (await measure(page)).handCount).toBe(handSize);
        await expect.poll(async () => (await measure(page)).faceWidth).toBeGreaterThan(0);
        return (await measure(page)).faceWidth;
      };
      const one = await faceWidthAt(1);
      const ten = await faceWidthAt(10);
      expect(Math.abs(ten - one), "ten cards keep the one-card face width").toBeLessThanOrEqual(1);
      await expect.poll(async () => (await measure(page)).covered, { message: "no rail control covers a card" }).toEqual([]);
      const thirty = await faceWidthAt(30);
      expect(Math.abs(thirty - one), "thirty cards keep the one-card face width").toBeLessThanOrEqual(1);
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

for (const [width, height] of [[1920, 1080], [2560, 1440], [3840, 2160]] as const) {
  test(`${width}x${height}: the art-crop header keeps main's 20px`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await loadBoard(page, 2, "art_crop");
    await expect(page.getByTestId("player-area-0").locator("[data-permanent-card]").first()).toBeVisible({ timeout: 30_000 });
    await expect.poll(async () => (await measure(page)).headerHeight).toBeCloseTo(20, 0);
  });
}
