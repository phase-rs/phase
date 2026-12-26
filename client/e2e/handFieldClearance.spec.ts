// The hand at rest must not cover or cut off any battlefield card, its playable
// outline or its tap target. The page callbacks below run in the browser.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";
import { dblclickVisibleHandCard } from "./handCardClick.ts";

const envelope: unknown = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"));
const objectContract: unknown = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/game_object.json", import.meta.url), "utf8"));
function asRecord(value: unknown, what: string): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error(`${what} is not an object`);
  return Object.fromEntries(Object.entries(value));
}
const nativeDefaults = asRecord(asRecord(asRecord(envelope, "envelope").data, "data").state, "state");
const nativeObject = asRecord(objectContract, "game object");
const playersContract = nativeDefaults.players;
if (!Array.isArray(playersContract)) throw new Error("no players in contract");
const nativePlayer = asRecord(playersContract[0], "player");

// Identical permanents stack into one group by design, so the lands use five basic names and
// the creatures differ in power: every card below is its own group (or one of few), and an
// overlap between two of them is a real collision rather than a stagger.
let handCount = 7;
/** The viewer has lost and watches the others play on. */
let viewerOut = false;
const BASICS = ["forest", "island", "swamp", "mountain", "plains"] as const;
const DISTINCT_LANDS = [...BASICS, "snow-covered forest", "snow-covered island"] as const;
const landEntry = (name: string, type: string, supertypes: string[] = ["Basic"], oracle = `({T}: Add {${type[0]}}.)`) => ({
  name, mana_cost: { type: "NoCost" },
  card_type: { supertypes, core_types: ["Land"], subtypes: [type] },
  power: null, toughness: null, loyalty: null, defense: null, oracle_text: oracle,
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
});
const SUPPORT = [
  ["sol ring", "Sol Ring", 1, "Artifact", [], "{T}: Add {C}{C}."],
  ["arcane signet", "Arcane Signet", 2, "Artifact", [], "{T}: Add one mana of any color in your commander's color identity."],
  ["rhystic study", "Rhystic Study", 2, "Enchantment", [], "Whenever an opponent casts a spell, you may draw a card unless that player pays {1}."],
  ["lightning greaves", "Lightning Greaves", 2, "Artifact", ["Equipment"], "Equipped creature has haste and shroud.\nEquip {0}"],
] as const;
const supportEntry = ([, name, generic, type, subtypes, text]: (typeof SUPPORT)[number]) => ({
  name, mana_cost: { type: "Cost", generic, shards: name === "Rhystic Study" ? ["Blue"] : [] },
  card_type: { supertypes: [], core_types: [type], subtypes: [...subtypes] },
  power: null, toughness: null, loyalty: null, defense: null, oracle_text: text,
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
});
const database = {
  ...Object.fromEntries(SUPPORT.map((entry) => [entry[0], supportEntry(entry)])),
  forest: landEntry("Forest", "Forest"),
  island: landEntry("Island", "Island"),
  swamp: landEntry("Swamp", "Swamp"),
  mountain: landEntry("Mountain", "Mountain"),
  plains: landEntry("Plains", "Plains"),
  "snow-covered forest": landEntry("Snow-Covered Forest", "Forest", ["Basic", "Snow"], "({T}: Add {G}.)"),
  "snow-covered island": landEntry("Snow-Covered Island", "Island", ["Basic", "Snow"], "({T}: Add {U}.)"),
  isamaru: {
    name: "Isamaru, Hound of Konda", mana_cost: { type: "Cost", generic: 0, shards: ["White"] },
    card_type: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Hound"] },
    power: "2", toughness: "2", loyalty: null, defense: null, oracle_text: null,
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
  "grizzly bears": {
    name: "Grizzly Bears", mana_cost: { type: "Cost", generic: 1, shards: ["Green"] },
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
    power: "2", toughness: "2", loyalty: null, defense: null, oracle_text: null,
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
};

type CardKey = (typeof DISTINCT_LANDS)[number] | "grizzly bears" | "isamaru";
function object(key: CardKey, id: number, owner: number, zone: "Battlefield" | "Hand" | "Library" | "Command" | "Stack", tapped = false, variant = 0) {
  const card = database[key];
  const power = card.power === null ? null : Number(card.power) + variant;
  const toughness = card.toughness === null ? null : Number(card.toughness);
  const color = key === "grizzly bears" ? ["Green"] : key === "isamaru" ? ["White"] : [];
  return {
    ...nativeObject,
    id, card_id: key === "grizzly bears" ? 2 : key === "isamaru" ? 3 : 10 + DISTINCT_LANDS.indexOf(key as (typeof DISTINCT_LANDS)[number]), owner, controller: owner, zone, tapped,
    name: card.name, base_name: card.name,
    card_types: card.card_type, base_card_types: card.card_type,
    mana_cost: card.mana_cost, base_mana_cost: card.mana_cost,
    power, base_power: power, toughness, base_toughness: toughness,
    is_commander: false,
    loyalty: null, base_loyalty: null, color, base_color: color,
    keywords: [], base_keywords: [], abilities: [], base_abilities: [],
    trigger_definitions: [], base_trigger_definitions: [], static_definitions: [], base_static_definitions: [],
    replacement_definitions: [], base_replacement_definitions: [], counters: {}, timestamp: 1,
    entered_battlefield_turn: 0,
  };
}

function boardState(seats: number, creatures: number, lands: number, crowdedViewer = false) {
  let next = 1000;
  const objects: ReturnType<typeof object>[] = [];
  const library: number[][] = [];
  const stack: unknown[] = [];
  let commanderId: number | null = null;
  for (let seat = 0; seat < seats; seat++) {
    // The first creature stands as the commander: its badge and frame take their own room.
    // A crowded viewer instead puts the viewer's commander in the command zone.
    for (let i = 0; i < creatures; i++) objects.push({ ...object("grizzly bears", next++, seat, "Battlefield", i % 3 === 1, i), is_commander: i === 0 && !(crowdedViewer && seat === 0) });
    for (let i = 0; i < lands; i++) objects.push(object(DISTINCT_LANDS[i % DISTINCT_LANDS.length], next++, seat, "Battlefield", i % 4 === 2));
    for (const entry of SUPPORT) {
      const card = supportEntry(entry);
      objects.push({
        ...object("forest", next++, seat, "Battlefield", entry[0] === "sol ring"),
        name: card.name, base_name: card.name, card_types: card.card_type, base_card_types: card.card_type,
        mana_cost: card.mana_cost, base_mana_cost: card.mana_cost,
      });
    }
    library.push([]);
    for (let i = 0; i < 6; i++) { const card = object("forest", next++, seat, "Library"); library[seat].push(card.id); objects.push(card); }
  }
  if (crowdedViewer) {
    commanderId = next++;
    objects.push({
      ...object("isamaru", commanderId, 0, "Command"),
      is_commander: true,
    });
    const spellId = next++;
    const spellTypes = { supertypes: [], core_types: ["Sorcery"], subtypes: [] };
    const spellCost = { type: "Cost", generic: 2, shards: ["Green", "Green"] };
    objects.push({
      ...object("forest", spellId, 0, "Stack"),
      name: "Harmonize", base_name: "Harmonize",
      card_types: spellTypes, base_card_types: spellTypes,
      mana_cost: spellCost, base_mana_cost: spellCost,
      color: ["Green"], base_color: ["Green"], card_id: 20,
    });
    stack.push({ id: spellId, source_id: spellId, controller: 0, kind: { type: "Spell", data: { card_id: 20, actual_mana_spent: 4 } } });
  }
  const hand = Array.from({ length: handCount }, () => object("forest", next++, 0, "Hand"));
  objects.push(...hand);
  return {
    ...nativeDefaults,
    rng_seed: 1,
    players: library.map((lib, id) => ({ ...nativePlayer, id, library: lib, hand: id === 0 ? hand.map((card) => card.id) : [], is_eliminated: viewerOut && id === 0 })),
    eliminated_players: viewerOut ? [0] : [],
    seat_order: Array.from({ length: seats }, (_, id) => id),
    objects: Object.fromEntries(objects.map((o) => [o.id, o])),
    battlefield: objects.filter((o) => o.zone === "Battlefield").map((o) => o.id),
    next_object_id: next,
    stack,
    command_zone: commanderId === null ? [] : [commanderId],
    waiting_for: { type: "Priority", data: { player: 0 } },
    turn_number: 2, priority_passing_modes: { 0: "FullControl" },
  };
}

const SPELLS = [
  ["harmonize", "Harmonize", 2, ["Green", "Green"], "Sorcery", null],
  ["blossoming bogbeast", "Blossoming Bogbeast", 4, ["Green"], "Creature", "3/3"],
  ["path to exile", "Path to Exile", 0, ["White"], "Instant", null],
  ["crested sunmare", "Crested Sunmare", 3, ["White", "White"], "Creature", "5/5"],
] as const;

function handState(seats: number, crowdedViewer = false) {
  const state = crowdedViewer ? boardState(seats, 4, 7, true) : boardState(seats, 3, 3);
  const objects = state.objects as unknown as Record<number, Record<string, unknown>>;
  state.players[0].hand.forEach((id: number, i: number) => {
    const spell = i === handCount - 1 ? undefined : SPELLS[i % SPELLS.length];
    if (!spell) return;
    const [, name, generic, shards, type, pt] = spell;
    const types = { supertypes: [], core_types: [type], subtypes: [] };
    const cost = { type: "Cost", generic, shards };
    const [power, toughness] = pt ? pt.split("/").map(Number) : [null, null];
    Object.assign(objects[id], { name, base_name: name, card_types: types, base_card_types: types, mana_cost: cost, base_mana_cost: cost, power, base_power: power, toughness, base_toughness: toughness, card_id: 20 + i });
  });
  return state;
}


/** How far past a card's box its playable outline is drawn. */
const OUTLINE_PX = 3;
const SIZES = [[768, 1024, true], [1024, 768, true], [1366, 1024, true], [1024, 1366, true], [820, 1180, true], [1280, 720, false], [1366, 768, false], [1180, 820, true], [1920, 1080, false], [2560, 1440, false], [3840, 2160, false]] as const;

async function open(page: Page, seats: number, cards: number, log: boolean,
  motion: { reduced: boolean; speed: number } = { reduced: true, speed: 0 },
  crowdedViewer = false, nudges = false, bands: { top: { pct: number; pxCap: number }; bottom: { pct: number; pxCap: number } } | null = null,
  cardDisplay: "art_crop" | "full_card" = "art_crop") {
  handCount = cards;
  await page.emulateMedia({ reducedMotion: motion.reduced ? "reduce" : "no-preference" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ choice, speed, nudges, bands, cardDisplay }) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 43,
      state: {
        language: "en", cardSize: "medium", multiplayerBoardLayout: "focused", multiplayerSplitLayoutNudgeDismissed: true,
        // A new player sees the rail's first-run hints; the default legs run as a player who dismissed them.
        dismissedFlowHelpNudge: !nudges, dismissedSandboxToolsNudge: !nudges, dismissedReportCardNudge: !nudges,
        animationSpeedMultiplier: speed, battlefieldCardDisplay: cardDisplay, cardPreviewMode: "side", boardBackground: "none",
        nativeEngineEnabled: false, priorityPassingMode: "FullControl", logPanelLastChoice: choice,
        masterVolume: 0, sfxVolume: 0, musicVolume: 0,
        ...(bands ? { flexLayout: { gridBands: bands } } : {}),
      },
    }));
  }, { choice: log ? "open" : "closed", speed: motion.speed, nudges, bands, cardDisplay });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(handState(seats, crowdedViewer)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.locator("[data-hand-card]")).toHaveCount(cards);
  await expect(page.getByTestId("player-area-0").locator("[data-permanent-card]").first()).toBeVisible();
  // Below 1024px the saved choice does not open the log (GameLogPanel ignores it on mobile),
  // so open it the way a player does; otherwise a "log open" leg would run with the log closed.
  if (log) {
    const panel = page.getByRole("region", { name: "Game log panel", exact: true });
    if (!(await panel.isVisible())) {
      await page.getByRole("button", { name: "Game menu", exact: true }).click();
      await page.getByRole("button", { name: "Open Game Log", exact: true }).click();
    }
    await expect(panel).toBeVisible();
  }
}

/** Every battlefield card the resting hand covers, or that a clipping box cuts. */
const measure = (page: Page) => page.evaluate((outline) => {
  const hand = Array.from(document.querySelectorAll<HTMLElement>("[data-hand-card]"));
  const handTop = Math.min(...hand.map((card) => card.getBoundingClientRect().top));
  const covered: string[] = [];
  const clipped: string[] = [];
  const cards = Array.from(document.querySelectorAll<HTMLElement>("[data-permanent-card]"));
  for (const card of cards) {
    const box = card.getBoundingClientRect();
    if (!box.width || !box.height) continue;
    const seat = card.closest("[data-play-surface]")?.getAttribute("data-play-surface") ?? "?";
    const name = `seat${seat}@${Math.round(box.left)},${Math.round(box.top)} ${Math.round(box.width)}x${Math.round(box.height)}`;
    let under = 0;
    for (let x = box.left - outline; x <= box.right + outline; x += 4) {
      for (let y = box.bottom + outline; y >= Math.max(box.top, handTop - 8); y -= 3) {
        if (y >= 0 && y < innerHeight && document.elementFromPoint(x, y)?.closest("[data-hand-card]")) under = Math.max(under, box.bottom + outline - y);
      }
    }
    if (under > 0) covered.push(`${name} by ${Math.round(under)}px`);
    // Only the viewer's cards carry a playable outline; an opponent's card is cut when its own box is.
    const ring = seat === "0" ? outline : 0;
    let cut = 0;
    for (let parent = card.parentElement; parent; parent = parent.parentElement) {
      const style = getComputedStyle(parent);
      if (style.overflowX === "visible" && style.overflowY === "visible" && style.clipPath === "none") continue;
      const port = parent.getBoundingClientRect();
      cut = Math.max(cut, box.bottom + ring - port.bottom);
    }
    cut = Math.max(cut, box.bottom + ring - innerHeight);
    if (cut > 0.5) clipped.push(`${name} by ${Math.round(cut)}px`);
  }
  const widths = cards.map((card) => [card.closest("[data-play-surface]")?.getAttribute("data-play-surface"), card.offsetWidth]);
  const own = widths.find(([seat]) => seat === "0")?.[1];
  const other = widths.find(([seat]) => seat !== "0")?.[1];
  const first = hand[0];
  // The room under the lowest outline on the viewer's side.
  const lowest = Math.max(...Array.from(document.querySelectorAll('[data-testid="player-area-0"] [data-permanent-card]'), (card) => card.getBoundingClientRect().bottom));
  const clear = handTop - lowest - outline;
  return { clear, count: cards.length, handTop: Math.round(handTop), handCard: `${first.offsetWidth}x${first.offsetHeight}`, own, other, covered, clipped };
}, OUTLINE_PX);

for (const [width, height, touch] of SIZES) {
  test.describe(`${width}x${height}`, () => {
    test.use({ viewport: { width, height }, hasTouch: touch });
    for (const seats of [2, 4, 6]) {
      for (const cards of [7, 12]) {
        for (const log of [true, false]) {
          test(`${seats} seats, ${cards} in hand, log ${log ? "open" : "closed"}: the resting hand leaves the battlefield clear`, async ({ page }) => {
            await open(page, seats, cards, log);
            // The layout settles once the fan has published its own measurements.
            await expect(async () => {
              const read = await measure(page);
              expect(read.count).toBeGreaterThan(0);
              expect({ covered: read.covered, clipped: read.clipped }).toEqual({ covered: [], clipped: [] });
              expect(read.clear).toBeGreaterThanOrEqual(7.5);
            }).toPass({ timeout: 10_000 });
          });
        }
      }
    }
  });
}

// The hand's minimum height (--hand-band-floor) is worked out from where the plate is docked and from the height a resting card shows, with or without a card in hand.
/** The least height the viewer's Grizzly Bears keep on the short window (44px measured with full cards at Medium). */
const MIN_CREATURE_HEIGHT = 40;
const bandFloor = (page: Page) => page.evaluate(() => Number.parseFloat(document.documentElement.style.getPropertyValue("--hand-band-floor")) || 0);
const battlefieldBottom = (page: Page) => page.evaluate(() => { const box = document.querySelector('[data-flex-zone="battlefield"]')!.getBoundingClientRect(); return box.bottom; });

test.describe("the hand's minimum height", () => {
  test.use({ viewport: { width: 1920, height: 1080 } });

  test("a life plate saved near the top of the screen changes neither the minimum nor the battlefield", async ({ page }) => {
    await open(page, 2, 7, false);
    await expect.poll(() => bandFloor(page)).toBeGreaterThan(0);
    const docked = await bandFloor(page);
    const bottomBefore = await battlefieldBottom(page);
    await page.keyboard.press("Control+Shift+L");
    const plate = page.locator("[data-flex-zone='playerHud']");
    const start = (await plate.boundingBox())!;
    await page.mouse.move(start.x + start.width / 2, start.y + start.height / 2);
    await page.mouse.down();
    await page.mouse.move(start.x + start.width / 2, start.y - 800, { steps: 12 });
    await page.mouse.up();
    await page.keyboard.press("Control+Shift+L");
    expect((await plate.boundingBox())!.y, "the plate was dragged near the top").toBeLessThan(start.y - 400);
    // The measure runs on resize; leave and come back to the size the docked reading was taken at.
    await page.setViewportSize({ width: 1700, height: 900 });
    await page.setViewportSize({ width: 1920, height: 1080 });
    await expect.poll(() => bandFloor(page)).toBeCloseTo(docked, 0);
    expect(await battlefieldBottom(page)).toBeCloseTo(bottomBefore, 0);
    const read = await measure(page);
    expect({ covered: read.covered, clipped: read.clipped }).toEqual({ covered: [], clipped: [] });
  });

  test("the resting fan stays below the battlefield's bottom edge", async ({ page }) => {
    await open(page, 2, 7, false);
    await expect.poll(() => bandFloor(page)).toBeGreaterThan(0);
    const handTop = await page.evaluate(() => Math.min(...Array.from(document.querySelectorAll("[data-hand-card]"), (card) => card.getBoundingClientRect().top)));
    expect(handTop).toBeGreaterThanOrEqual((await battlefieldBottom(page)) - 0.5);
  });

  test("a player who is out of the game and watches on keeps no room for a hand", async ({ page }) => {
    viewerOut = true;
    try {
      await open(page, 4, 0, false);
      await expect(page.locator("[data-slim-player-hand]")).toBeAttached();
      await expect.poll(() => bandFloor(page)).toBe(0);
    } finally {
      viewerOut = false;
    }
  });

  for (const [width, height, touch, seats] of [[1920, 1080, false, 2], [2000, 900, false, 4], [1366, 1024, true, 6], [1024, 768, true, 2]] as const) {
    test(`the table keeps its place with an empty hand at ${width}x${height}, ${seats} seats`, async ({ browser }) => {
      const context = await browser.newContext({ viewport: { width, height }, hasTouch: touch });
      const page = await context.newPage();
      // Every permanent's place, once two readings in a row agree.
      const places = async () => {
        let last = "";
        let read: Record<string, number[]> = {};
        await expect(async () => {
          read = await page.evaluate(() => Object.fromEntries(Array.from(document.querySelectorAll("[data-permanent-card]"), (card) => {
            const box = card.getBoundingClientRect();
            return [card.getAttribute("data-permanent-card"), [box.left, box.top, box.width, box.height].map((value) => Math.round(value * 10) / 10)];
          })));
          const now = JSON.stringify(read);
          const settled = now === last;
          last = now;
          expect(settled).toBe(true);
        }).toPass({ timeout: 10_000, intervals: [250] });
        return read;
      };
      let full: Record<string, number[]> = {};
      await test.step("seven cards in hand", async () => {
        await open(page, seats, 7, false);
        await expect.poll(() => bandFloor(page)).toBeGreaterThan(0);
        full = await places();
        expect(Object.keys(full).length).toBeGreaterThan(seats);
      });
      await test.step("loaded with an empty hand", async () => {
        await open(page, seats, 0, false);
        await expect.poll(() => bandFloor(page)).toBeGreaterThan(0);
        expect(await places()).toEqual(full);
      });
      await test.step("the last card played", async () => {
        await open(page, seats, 1, false);
        await expect.poll(() => bandFloor(page)).toBeGreaterThan(0);
        expect(await places()).toEqual(full);
        await dblclickVisibleHandCard(page, page.locator("[data-hand-card]").first());
        await expect(page.locator("[data-hand-card]")).toHaveCount(0);
        await expect(page.getByRole("button", { name: /^View full hand/ })).toHaveCount(0);
        const after = await places();
        // The land that arrived lies on a pile of its own row, and may move that row's cards.
        const lands = await page.locator('[data-testid="player-area-0"] [data-battlefield-row="lands"] [data-permanent-card]').evaluateAll((cards) => cards.map((card) => card.getAttribute("data-permanent-card")!));
        for (const [id, box] of Object.entries(full)) if (!lands.includes(id)) expect(after[id], `card ${id}`).toEqual(box);
      });
      await context.close();
    });
  }

  // 4K takes the minimum from the page's inline style; an upright tablet takes it from the stylesheet (the whole hand row).
  // The docked log shortens the board's grid, so a row's percentage is taken of a shorter height: the drag must follow.
  for (const [width, height, touch, log, banner] of [[3840, 2160, false, false, false], [768, 1024, true, false, false], [768, 1024, true, true, false], [768, 1024, true, true, true]] as const) test(`the bottom splitter follows the pointer from the edge on screen, and stops at the minimum at ${width}x${height}, log ${log ? "open" : "closed"}${banner ? ", with simulated connection-banner padding" : ""}`, async ({ browser }) => {
    const context = await browser.newContext({ viewport: { width, height }, hasTouch: touch });
    const page = await context.newPage();
    await open(page, 2, 7, log);
    if (banner) {
      // While the game reconnects the board grid is padded 56px at the top (its rows' percentages do not count it).
      await page.evaluate(() => {
        (document.querySelector("[data-board-grid]") as HTMLElement).style.paddingTop = "56px";
        window.dispatchEvent(new Event("resize"));
      });
    }
    // The grid draws the larger of the scaled saved band and the hand's minimum.
    await expect.poll(() => page.evaluate(() => {
      const row = Number.parseFloat(getComputedStyle(document.querySelector<HTMLElement>('[style*="grid-template-rows"]')!).gridTemplateRows.split(" ")[2]);
      return row;
    })).toBeGreaterThan(150);
    await page.getByRole("button", { name: "Game menu", exact: true }).click();
    await page.getByRole("button", { name: "Settings", exact: true }).click();
    const settings = page.getByRole("dialog", { name: "Settings", exact: true });
    await settings.getByRole("button", { name: "Visual", exact: true }).click();
    await settings.getByRole("button", { name: "Customize layout…", exact: true }).click();
    const handle = page.locator('[data-flex-splitter="bottom"]');
    await expect(handle).toBeVisible();
    const drag = async (dy: number) => {
      const box = (await handle.boundingBox())!;
      const x = box.x + box.width / 2, y = box.y + box.height / 2;
      await page.mouse.move(x, y);
      await page.mouse.down();
      await page.mouse.move(x, y + dy, { steps: 8 });
      await page.mouse.up();
    };
    const seam = await battlefieldBottom(page);
    await drag(-20);
    await expect.poll(() => battlefieldBottom(page)).toBeCloseTo(seam - 20, 0);
    await drag(-15);
    await expect.poll(() => battlefieldBottom(page)).toBeCloseTo(seam - 35, 0);
    await drag(600);
    await expect.poll(() => battlefieldBottom(page)).toBeCloseTo(seam, 0);
    await context.close();
  });
});

test.describe("the viewer's creatures on a short window", () => {
  test.use({ viewport: { width: 1280, height: 600 } });
  test("the viewer's own full-card Grizzly Bears stays visible and tappable with a small saved hand row", async ({ page }) => {
    // A saved bottom row of 40px and top row of 85px, as main lets a player drag them at this size; Medium full cards.
    await open(page, 4, 7, false, undefined, false, false, { top: { pct: 14.17, pxCap: 85 }, bottom: { pct: 6.67, pxCap: 40 } }, "full_card");
    await expect.poll(() => bandFloor(page)).toBeGreaterThan(40);
    // Below 700px of window height nothing moves from the viewer to the opponent.
    expect(await page.evaluate(() => document.documentElement.style.getPropertyValue("--hand-band-excess"))).toBe("0px");
    const creature = page.getByTestId("player-area-0").locator("[data-permanent-card]").filter({ hasText: /Grizzly Bears/i }).first();
    await expect(creature).toBeVisible();
    const id = await creature.getAttribute("data-permanent-card");
    const box = (await creature.boundingBox())!;
    expect(box.height, `creature box ${Math.round(box.width)}x${Math.round(box.height)}`).toBeGreaterThanOrEqual(MIN_CREATURE_HEIGHT);
    // The card takes the hit itself near its top and near its bottom edge: nothing covers it and no row cuts it off.
    const hits = await page.evaluate(([x, top, bottom]) => [top + 3, (top + bottom) / 2, bottom - 3].map((y) => document.elementFromPoint(x, y)?.closest("[data-permanent-card]")?.getAttribute("data-permanent-card") ?? ""), [box.x + box.width / 2, box.y, box.y + box.height]);
    expect(hits).toEqual([id, id, id]);
  });
});

test.describe("what the opponent takes from the viewer's area is limited", () => {
  test.use({ viewport: { width: 1920, height: 1080 } });
  test("a low saved bottom row gives the opponent no more than 8% of the battlefield", async ({ page }) => {
    // 70% of the floor's growth over a 30px row is about 108px, more than 8% of the battlefield (about 66px).
    await open(page, 4, 7, false, undefined, false, false, { top: { pct: 12, pxCap: 100 }, bottom: { pct: 2.8, pxCap: 30 } });
    await expect.poll(() => bandFloor(page)).toBeGreaterThan(100);
    const { given, battlefield } = await page.evaluate(() => ({
      given: Number.parseFloat(document.documentElement.style.getPropertyValue("--hand-band-excess")),
      battlefield: document.querySelector('[data-flex-zone="battlefield"]')!.getBoundingClientRect().height,
    }));
    expect(given).toBeGreaterThan(0);
    expect(given).toBeLessThanOrEqual(0.08 * battlefield + 1);
  });
});
