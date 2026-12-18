// The hand at rest must not cover or cut off any battlefield card, its playable
// outline or its tap target. The page callbacks below run in the browser.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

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
    players: library.map((lib, id) => ({ ...nativePlayer, id, library: lib, hand: id === 0 ? hand.map((card) => card.id) : [] })),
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
  crowdedViewer = false, nudges = false) {
  handCount = cards;
  await page.emulateMedia({ reducedMotion: motion.reduced ? "reduce" : "no-preference" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ choice, speed, nudges }) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 43,
      state: {
        language: "en", cardSize: "medium", multiplayerBoardLayout: "focused", multiplayerSplitLayoutNudgeDismissed: true,
        // A new player sees the rail's first-run hints; the default legs run as a player who dismissed them.
        dismissedFlowHelpNudge: !nudges, dismissedSandboxToolsNudge: !nudges, dismissedReportCardNudge: !nudges,
        animationSpeedMultiplier: speed, battlefieldCardDisplay: "art_crop", cardPreviewMode: "side", boardBackground: "none",
        nativeEngineEnabled: false, priorityPassingMode: "FullControl", logPanelLastChoice: choice,
        masterVolume: 0, sfxVolume: 0, musicVolume: 0,
      },
    }));
  }, { choice: log ? "open" : "closed", speed: motion.speed, nudges });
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


for (const [width, height] of [[1024, 768], [820, 1180]] as const) test.describe(`${width}x${height} crowded viewer board`, () => {
  test.use({ viewport: { width, height }, hasTouch: true });
  test(`a crowded viewer board shows nothing cut off at ${width}x${height}`, async ({ page }) => {
    for (const log of [false, true]) {
      await open(page, 2, 7, log, undefined, true);
      const row = page.getByTestId("player-area-0").locator("[data-middle-row-fit]");
      const fit = () => row.evaluate((el) => Number(el.getAttribute("data-middle-row-fit")));
      await expect(async () => {
        const read = await measure(page);
        expect(read.count).toBeGreaterThan(0);
        expect({ covered: read.covered, clipped: read.clipped }).toEqual({ covered: [], clipped: [] });
        const value = await fit();
        // Only the 1024x768 board is too tall to fit unshrunk; at 820x1180 it fits at full size.
        if (width === 1024) expect(value).toBeLessThan(1);
        // Above the floor: a board pinned at MIN_HEIGHT_FIT would also be clipped-free only by luck; the fit must find a real scale (about 0.84 here).
        // 1024x768 settles near 0.84; the 820x1180 board with the log open needs the 0.55 floor itself.
        expect(value).toBeGreaterThan(width === 1024 ? 0.6 : 0.549);
      }).toPass({ timeout: 10_000 });
    }
  });
});
// The lands and support row shrinks only where it would otherwise be cut off.
for (const [width, height, fitted] of [[1024, 768, true], [1366, 768, false], [1920, 1080, false]] as const) {
  test.describe(`${width}x${height} fit`, () => {
    test.use({ viewport: { width, height }, hasTouch: width < 1280 });
    test("the middle row shrinks only when it cannot fit, and glides", async ({ page }) => {
      await open(page, 2, 7, true);
      const row = page.getByTestId("player-area-0").locator("[data-middle-row-fit]");
      const fit = () => row.evaluate((el) => Number(el.getAttribute("data-middle-row-fit")));
      if (fitted) {
        await expect.poll(fit).toBeLessThan(1);
        expect(await fit()).toBeGreaterThanOrEqual(0.75);
        // The 1024x768 fit is the one-line case: the width fit alone leaves the
        // lands wrapped, so every viewer land must share one row (centres align;
        // a tapped card still turns about its centre).
        const landRowSpread = () => page.getByTestId("player-area-0")
          .locator('[data-flex-zone="lands-col"] [data-permanent-card]')
          .evaluateAll((cards) => {
            const centers = cards.map((card) => {
              const box = card.getBoundingClientRect();
              return box.top + box.height / 2;
            });
            return centers.length > 0 ? Math.max(...centers) - Math.min(...centers) : Infinity;
          });
        await expect.poll(landRowSpread).toBeLessThan(4);
      } else {
        await expect.poll(fit).toBe(1);
      }
      const motion = () => row.evaluate((el) => getComputedStyle(el).transitionDuration);
      // The fixture asks for both reduced motion and in-app animations off.
      await expect.poll(motion).toBe("0s");
      // In-app animations off alone snaps the fit, even with reduced motion off.
      await page.emulateMedia({ reducedMotion: "no-preference" });
      await expect.poll(motion).toBe("0s");
      // Both switches clear: the fit glides again.
      await open(page, 2, 7, true, { reduced: false, speed: 1 });
      await expect.poll(motion).toBe("0.22s");
      // Reduced motion alone still turns the glide off.
      await page.emulateMedia({ reducedMotion: "reduce" });
      await expect.poll(motion).toBe("0s");
    });
  });
}

test.describe("1024x768 glide loop", () => {
  test.use({ viewport: { width: 1024, height: 768 }, hasTouch: true });
  test("a settled fit does not keep restarting the glide", async ({ page }) => {
    await open(page, 2, 7, true, { reduced: false, speed: 1 });
    const row = page.getByTestId("player-area-0").locator("[data-middle-row-fit]");
    const fit = () => row.evaluate((el) => Number(el.getAttribute("data-middle-row-fit")));
    await expect.poll(fit).toBeLessThan(1);
    await page.waitForTimeout(1500);
    await row.evaluate((el) => {
      const counters = { run: 0, cancel: 0 };
      const onTransition = (event: Event) => {
        const property = (event as TransitionEvent).propertyName;
        if (property !== "--middle-row-fit") return;
        if (event.type === "transitionrun") counters.run++;
        if (event.type === "transitioncancel") counters.cancel++;
      };
      el.addEventListener("transitionrun", onTransition);
      el.addEventListener("transitioncancel", onTransition);
      (el as HTMLElement & { __fitGlideCounters?: { run: number; cancel: number } }).__fitGlideCounters = counters;
    });
    await page.waitForTimeout(2000);
    const counters = await row.evaluate((el) => {
      const { __fitGlideCounters } = el as HTMLElement & { __fitGlideCounters?: { run: number; cancel: number } };
      return __fitGlideCounters ?? { run: -1, cancel: -1 };
    });
    expect(counters.run).toBe(0);
    expect(counters.cancel).toBe(0);
  });
});

// A new player sees the rail's first-run hint. With the log docked on a portrait tablet the
// hint must not squeeze the board: nothing may be cut or covered while it shows.
for (const [width, height] of [[820, 1180], [768, 1024]] as const) {
  test.describe(`${width}x${height} with a first-run hint showing`, () => {
    test.use({ viewport: { width, height }, hasTouch: true });
    for (const log of [false, true]) {
      test(`the hint leaves the battlefield clear, log ${log ? "open" : "closed"}`, async ({ page }) => {
        await open(page, 2, 7, log, undefined, false, true);
        // Docked log on an upright screen: the hint waits until the log closes instead of taking board height.
        await expect(page.getByText("Learn Flow", { exact: true })).toBeVisible({ visible: !log });
        await expect(async () => {
          const read = await measure(page);
          expect(read.count).toBeGreaterThan(0);
          expect({ covered: read.covered, clipped: read.clipped }).toEqual({ covered: [], clipped: [] });
        }).toPass({ timeout: 10_000 });
      });
    }
  });
}

// The docked log takes at most 30% of an upright tablet's (640-1023px wide) height so the board keeps room
// for two seats; every other layout keeps the log height it had.
for (const [width, height, touch, expected] of [
  [820, 1180, true, 0.30 * 1180],
  [768, 1024, true, 0.30 * 1024],
  [1000, 500, true, 0.5 * 500],
  [375, 812, true, Math.min(0.5 * 812, 448)],
  [1366, 768, false, null],
] as const) {
  test.describe(`${width}x${height} game log size`, () => {
    test.use({ viewport: { width, height }, hasTouch: touch });
    test("the log keeps its intended height", async ({ page }) => {
      await open(page, 2, 7, true);
      const box = await page.getByRole("region", { name: "Game log panel", exact: true }).boundingBox();
      if (expected === null) {
        // Desktop docks the log beside the board at full height, as before.
        expect(Math.abs(box!.height - height)).toBeLessThanOrEqual(1);
      } else {
        expect(Math.abs(box!.height - expected)).toBeLessThanOrEqual(1);
      }
    });
  });
}
