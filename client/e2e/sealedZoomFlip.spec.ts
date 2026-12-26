import { readFileSync } from "node:fs";

import { expect, test, type Locator, type Page } from "@playwright/test";

import { printingsFixtureBody, printingsFixtureWidth } from "../src/services/__tests__/printingsFixture.ts";

/**
 * Turning a double-faced Sealed pull over while its zoom is open, on the built
 * client and the real draft engine. In a narrow window the zoom lies over the
 * pulls and any press elsewhere closes it, so it can cover the pull's own flip
 * button. Every press here is a real one, so it lands on whatever is on top.
 */

const SET_CODE = "MID";
const SET_NAME = "Midnight Hunt";
interface Card {
  name: string;
  type: "Creature" | "Battle";
  back?: { name: string; type: "Creature" };
}
/** One booster. A battle's front is printed sideways and its back upright. */
const CARDS: Card[] = [
  { name: "Delver of Secrets", type: "Creature", back: { name: "Insectile Aberration", type: "Creature" } },
  { name: "Invasion of Zendikar", type: "Battle", back: { name: "Awakened Skyclave", type: "Creature" } },
  ...["Walking Corpse", "Grizzly Bears", "Wind Drake", "Silvercoat Lion", "Hill Giant", "Craw Wurm"]
    .map((name): Card => ({ name, type: "Creature" })),
];
const BASICS = ["Plains", "Island", "Swamp", "Mountain", "Forest"];

const shardWidth = printingsFixtureWidth(JSON.parse(readFileSync(new URL("../../data-files.json", import.meta.url), "utf8")));
const cardId = (index: number) => `00000000-0000-4000-8000-${String(index).padStart(12, "0")}`;
/** Each card's printed sides. */
const facesOf = ({ type, back }: Card, index: number) => [
  { side: "front", orientation: type === "Battle" ? "landscape" : "portrait" },
  ...(back ? [{ side: "back", orientation: "portrait" }] : []),
].map(({ side, orientation }) => ({ normal: `https://cards.scryfall.io/normal/${side}/0/0/${cardId(index)}.jpg`, orientation }));
/** The set's printing of each card, which is the art an opened copy shows. */
const PRINTINGS = Object.fromEntries(CARDS.map((card, index) => [cardId(index), [{
  id: cardId(index), set: SET_CODE.toLowerCase(), set_name: SET_NAME, collector_number: String(index + 1),
  released_at: "2021-09-24", border_color: "black", frame_effects: [], full_art: false, faces: facesOf(card, index),
}]]));

async function openSealed(page: Page): Promise<void> {
  const sheets = Object.fromEntries(CARDS.map((card, index) => [`s${index}`, {
    cards: [{
      name: card.name, set_code: SET_CODE, collector_number: String(index + 1),
      rarity: "common", weight: 1, colors: ["G"], cmc: 2, type_line: card.type,
    }],
    total_weight: 1, foil: false, balance_colors: false,
  }]));
  await page.route("**/draft-pools.json", (route) => route.fulfill({ json: {
    [SET_CODE.toLowerCase()]: {
      code: SET_CODE, name: SET_NAME, release_date: null, prints: [], basic_lands: [], sheets,
      pack_variants: [{
        weight: 1,
        contents: Object.keys(sheets).map((sheet) => ({ slot: sheet, count: 1, choices: [{ sheet, weight: 1 }] })),
      }],
      pack_variants_total_weight: 1,
    },
  } }));
  await page.route("**/card-data.json", (route) => route.fulfill({ json: Object.fromEntries(
    [...CARDS, ...BASICS.map((name) => ({ name, type: "Land" }))].map(({ name, type }) => [name.toLowerCase(), {
      name,
      mana_cost: type === "Land" ? { type: "NoCost" } : { type: "Cost", shards: ["Green"], generic: 1 },
      card_type: { supertypes: type === "Land" ? ["Basic"] : [], core_types: [type], subtypes: [] },
      power: type === "Creature" ? { type: "Fixed", value: 2 } : null,
      toughness: type === "Creature" ? { type: "Fixed", value: 2 } : null,
      loyalty: null, defense: null, oracle_text: null,
      abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
      bracket_signals: { game_changer: false, mass_land_denial: false, extra_turn: false, efficient_tutor: false },
    }]),
  ) }));
  // Each card is listed by its Oracle id and by its name, as the generated catalog lists it.
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: Object.fromEntries(
    CARDS.flatMap((card, index) => {
      const names = [card.name, ...(card.back ? [card.back.name] : [])];
      const entry = {
        oracle_id: cardId(index), name: names.join(" // "), face_names: names.map((name) => name.toLowerCase()),
        layout: card.back ? "transform" : "normal", faces: facesOf(card, index),
        mana_cost: "", cmc: 2, type_line: card.type, colors: [], color_identity: [], keywords: [],
      };
      return [[cardId(index), entry], [card.name.toLowerCase(), entry]];
    }),
  ) }));
  await page.route(/\/scryfall-printings(?:-shard-[0-9a-f]+)?\.json$/, (route) => {
    const fileName = new URL(route.request().url()).pathname.split("/").pop()!;
    return route.fulfill({ json: printingsFixtureBody(PRINTINGS, fileName, shardWidth) ?? {} });
  });
  for (const file of ["scryfall-sets", "scryfall-printings-singletons"]) {
    await page.route(`**/${file}.json`, (route) => route.fulfill({ json: {} }));
  }
  await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
  await page.route("https://cards.scryfall.io/**", (route) => route.fulfill({
    contentType: "image/svg+xml",
    body: `<svg xmlns="http://www.w3.org/2000/svg" width="488" height="680"><rect width="488" height="680" fill="${route.request().url().includes("/back/") ? "#a53" : "#345"}"/></svg>`,
  }));
  await page.addInitScript(() => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 43, state: { language: "en", draftCardPreviewMode: "follow" },
    }));
  });
  await page.goto("/draft");
  await page.getByRole("button", { name: /^Sealed/ }).click();
  await page.getByRole("button", { name: `Add a pack of ${SET_NAME}` }).click();
  await page.getByRole("button", { name: `Fill the remaining 5 packs with ${SET_NAME}` }).click();
  await page.getByRole("button", { name: "Start Sealed", exact: true }).click();
}

/** Each place that shows pulls, and how a player gets there. */
const VIEWS: Record<string, (page: Page) => Promise<void>> = {
  "an opened pack": (page) => page.getByRole("button", { name: "Open pack", exact: true }).click(),
  "all packs at once": (page) => page.getByRole("button", { name: "Open all packs", exact: true }).click(),
  "the pool review": async (page) => {
    for (let pack = 1; pack <= 6; pack += 1) {
      await expect(page.getByText(`Pack ${pack} of 6`, { exact: true })).toHaveCount(1);
      await page.getByRole("button", { name: "Open pack", exact: true }).click();
      await page.getByRole("button", { name: pack < 6 ? "Next pack" : "View your pool", exact: true }).click();
    }
    await expect(page.getByRole("heading", { name: "Your sealed pool" })).toBeVisible();
  },
};

const zoomOf = (page: Page) => page.locator("[data-card-preview]");
const zoomFlip = (page: Page) => zoomOf(page).getByRole("button", { name: "Flip" });
const tileFlip = (page: Page, name: string) => page.getByRole("button", { name: `Show other face of ${name}`, exact: true }).first();
const tileOf = (page: Page, name: string) => page.locator("[data-deck-card-hover]").filter({ has: tileFlip(page, name) }).first();

/** The element's center, once it has stopped moving. */
async function centerOf(locator: Locator): Promise<{ x: number; y: number }> {
  let last = "";
  await expect.poll(async () => {
    const previous = last;
    last = JSON.stringify(await locator.boundingBox());
    return last !== "null" && last === previous;
  }).toBe(true);
  const box = JSON.parse(last) as { x: number; y: number; width: number; height: number };
  return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
}

const underZoom = (page: Page, point: { x: number; y: number }) => page.evaluate(
  ({ x, y }) => document.elementFromPoint(x, y)?.closest("[data-card-preview]") != null, point,
);

/** Scrolls the pull's flip button to where the zoom opens. */
async function placeUnderZoom(page: Page, name: string): Promise<{ x: number; y: number }> {
  await tileFlip(page, name).evaluate((button) => button.scrollIntoView({ block: "center", behavior: "instant" }));
  return centerOf(tileFlip(page, name));
}

async function longPress(page: Page, name: string, at?: { x: number; y: number }): Promise<void> {
  // The clicks that led here left a mouse over the pulls, which can hold a zoom open.
  await page.mouse.move(0, 0);
  await expect(zoomOf(page)).toHaveCount(0);
  // Level with the pull's own flip button, which was scrolled clear of the shell's bars.
  const point = at ?? { x: (await centerOf(tileOf(page, name))).x, y: (await centerOf(tileFlip(page, name))).y };
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [point] });
  await expect(zoomOf(page)).toBeVisible();
  await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
}

/** Both the zoom and the pull it shows are on this side. */
async function expectSide(page: Page, name: string, side: string): Promise<void> {
  await expect(zoomOf(page).getByAltText(side, { exact: true })).toBeVisible();
  await expect(tileOf(page, name).getByAltText(side, { exact: true })).toHaveCount(1);
}

const [DELVER, INVASION] = CARDS;

/** Taps the open zoom's button, then beside the zoom. */
async function turnAndClose(page: Page, card: Card): Promise<void> {
  await expectSide(page, card.name, card.name);
  // Aimed once: the next tap in the same place turns the card back, even when
  // one side is printed sideways.
  const { x, y } = await centerOf(zoomFlip(page));
  for (const side of [card.back!.name, card.name, card.back!.name]) {
    await page.touchscreen.tap(x, y);
    await expectSide(page, card.name, side);
  }

  const outside = { x: 6, y: page.viewportSize()!.height / 2 };
  expect(await underZoom(page, outside)).toBe(false);
  await page.touchscreen.tap(outside.x, outside.y);
  await expect(zoomOf(page)).toHaveCount(0);
}

test.describe("by touch", () => {
  test.use({ hasTouch: true });

  for (const [view, open] of Object.entries(VIEWS)) {
    test(`a zoom that covers its pull's flip button turns the card both ways: ${view}`, async ({ page }) => {
      await page.setViewportSize({ width: 390, height: 844 });
      await openSealed(page);
      await open(page);
      const covered = await placeUnderZoom(page, DELVER.name);
      await longPress(page, DELVER.name);
      await expect.poll(() => underZoom(page, covered), "the zoom lies over the pull's own flip button").toBe(true);
      await turnAndClose(page, DELVER);
    });
  }

  // Below 820px wide the shell's tab bar takes the bottom of the screen, which on
  // a phone held sideways is where the zoom's button is.
  for (const viewport of [
    { width: 390, height: 844 }, { width: 844, height: 390 }, { width: 812, height: 375 }, { width: 667, height: 375 },
  ]) {
    test(`a battle's sideways front leaves the zoom's flip button in reach at ${viewport.width}x${viewport.height}`, async ({ page }) => {
      await page.setViewportSize(viewport);
      await openSealed(page);
      await VIEWS["an opened pack"](page);
      await placeUnderZoom(page, INVASION.name);
      await longPress(page, INVASION.name);
      const front = (await zoomOf(page).getByAltText(INVASION.name, { exact: true }).boundingBox())!;
      expect(front.width, "the front is shown sideways").toBeGreaterThan(front.height);
      await turnAndClose(page, INVASION);
    });
  }
});

test.describe("by touch, with the finger where the zoom's button opens", () => {
  test.use({ hasTouch: true });

  test("lifting the finger leaves the zoom on the side it opened on", async ({ page }) => {
    await page.setViewportSize({ width: 667, height: 375 });
    await openSealed(page);
    await VIEWS["an opened pack"](page);
    await placeUnderZoom(page, INVASION.name);
    const tile = (await tileOf(page, INVASION.name).boundingBox())!;
    const finger = { x: tile.x + tile.width / 2, y: 285 };
    await longPress(page, INVASION.name, finger);
    const button = (await zoomFlip(page).boundingBox())!;
    expect(finger.x > button.x && finger.x < button.x + button.width && finger.y > button.y && finger.y < button.y + button.height,
      "the zoom's button must open under the finger").toBe(true);
    // The lift's click comes right after it. Give a wrong turn time to show.
    await page.waitForTimeout(300);
    await turnAndClose(page, INVASION);
  });
});

test("a mouse reaches the zoom's flip button across the zoom, and leaving it closes the zoom", async ({ page }) => {
  await page.setViewportSize({ width: 800, height: 900 });
  await openSealed(page);
  await VIEWS["an opened pack"](page);
  await placeUnderZoom(page, INVASION.name);
  const from = await centerOf(tileOf(page, INVASION.name));
  await page.mouse.move(from.x, from.y);
  await expectSide(page, INVASION.name, INVASION.name);

  const to = await centerOf(zoomFlip(page));
  await page.mouse.move(to.x, to.y, { steps: 40 });
  for (const side of [INVASION.back!.name, INVASION.name]) {
    await page.mouse.click(to.x, to.y);
    await expectSide(page, INVASION.name, side);
  }

  await page.mouse.move(6, 450, { steps: 40 });
  await expect(zoomOf(page)).toHaveCount(0);
});
