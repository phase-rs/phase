// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

// A crowded board beside the action rail must settle on one layout. With no input, the rows must not take turns:
// the room kept for the rail used to follow where the cards were drawn, which that room changes.
function readContract(name: string): Record<string, unknown> {
  const value: unknown = JSON.parse(readFileSync(new URL(`../../fixtures/adapter-contract/${name}`, import.meta.url), "utf8"));
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error(`${name} is not an object`);
  return Object.fromEntries(Object.entries(value));
}
const nativeDefaults = (() => {
  const data = readContract("state_update.json").data;
  if (!data || typeof data !== "object" || !("state" in data) || !data.state || typeof data.state !== "object") {
    throw new Error("StateUpdate contract fixture has no state");
  }
  return Object.fromEntries(Object.entries(data.state));
})();
const nativeObjectDefaults = readContract("game_object.json");
const nativePlayerDefaults = (() => {
  const players = nativeDefaults.players;
  const first: unknown = Array.isArray(players) ? players[0] : undefined;
  if (!first || typeof first !== "object") throw new Error("StateUpdate contract fixture has no players");
  return Object.fromEntries(Object.entries(first));
})();

const noAbilities = { abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [] };
const database = {
  island: {
    name: "Island", mana_cost: { type: "NoCost" }, card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Island"] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {U}.)", ...noAbilities,
  },
  "sol ring": {
    name: "Sol Ring", mana_cost: { type: "Cost", generic: 1, shards: [] }, card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "{T}: Add {C}{C}.", ...noAbilities,
  },
  "arcane signet": {
    name: "Arcane Signet", mana_cost: { type: "Cost", generic: 2, shards: [] }, card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: "{T}: Add one mana of any color in your commander's color identity.", ...noAbilities,
  },
  "mind stone": {
    name: "Mind Stone", mana_cost: { type: "Cost", generic: 2, shards: [] }, card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: "{T}: Add {C}.\n{1}, {T}, Sacrifice Mind Stone: Draw a card.", ...noAbilities,
  },
  "fellwar stone": {
    name: "Fellwar Stone", mana_cost: { type: "Cost", generic: 2, shards: [] }, card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: "{T}: Add one mana of any color that a land an opponent controls could produce.", ...noAbilities,
  },
  "thought vessel": {
    name: "Thought Vessel", mana_cost: { type: "Cost", generic: 2, shards: [] }, card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: "You have no maximum hand size.\n{T}: Add {C}.", ...noAbilities,
  },
  "prismatic lens": {
    name: "Prismatic Lens", mana_cost: { type: "Cost", generic: 2, shards: [] }, card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: "{T}: Add {C}.\n{1}, {T}: Add one mana of any color.", ...noAbilities,
  },
  "commander's sphere": {
    name: "Commander's Sphere", mana_cost: { type: "Cost", generic: 3, shards: [] }, card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: "{T}: Add one mana of any color in your commander's color identity.\nSacrifice Commander's Sphere: Draw a card.", ...noAbilities,
  },
  "grizzly bears": {
    name: "Grizzly Bears", mana_cost: { type: "Cost", generic: 1, shards: ["Green"] }, card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
    power: { type: "Fixed", value: 2 }, toughness: { type: "Fixed", value: 2 }, loyalty: null, defense: null, oracle_text: null, ...noAbilities,
  },
  "isamaru, hound of konda": {
    name: "Isamaru, Hound of Konda", mana_cost: { type: "Cost", generic: 0, shards: ["White"] },
    card_type: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Dog"] },
    power: { type: "Fixed", value: 2 }, toughness: { type: "Fixed", value: 2 }, loyalty: null, defense: null, oracle_text: null, ...noAbilities,
  },
};

/** The extra artifacts are distinct single-copy cards: seven copies of one artifact are not a legal deck. */
const ARTIFACTS = ["sol ring", "arcane signet", "mind stone", "fellwar stone", "thought vessel", "prismatic lens", "commander's sphere"] as const;

function boardObject(id: number, owner: number, kind: "land" | "artifact" | "creature" | "commander",
  overrides: Record<string, unknown> = {}, artifact = 0) {
  const card = kind === "land" ? database.island
    : kind === "artifact" ? database[ARTIFACTS[artifact]]
    : kind === "commander" ? database["isamaru, hound of konda"]
    : database["grizzly bears"];
  const stat = kind === "land" || kind === "artifact" ? null : 2;
  const color = kind === "creature" ? ["Green"] : kind === "commander" ? ["White"] : [];
  return {
    ...nativeObjectDefaults, id, card_id: id, owner, controller: owner, zone: "Battlefield",
    name: card.name, base_name: card.name, card_types: card.card_type, base_card_types: card.card_type,
    mana_cost: card.mana_cost, base_mana_cost: card.mana_cost, power: stat, base_power: stat, toughness: stat, base_toughness: stat,
    loyalty: null, base_loyalty: null, color, base_color: color, keywords: [], base_keywords: [], abilities: [], base_abilities: [],
    trigger_definitions: [], base_trigger_definitions: [], static_definitions: [], base_static_definitions: [],
    replacement_definitions: [], base_replacement_definitions: [], counters: {}, timestamp: 1, entered_battlefield_turn: 0, ...overrides,
  };
}

type Seat = { lands: number; creatures: number; tokens: number; artifacts?: number; commander?: boolean };
/** The viewer's turn 5 before combat. */
function boardState(seats: Seat[]) {
  const objects: ReturnType<typeof boardObject>[] = [];
  const commanders: ReturnType<typeof boardObject>[] = [];
  seats.forEach(({ lands, creatures, tokens, artifacts = 0, commander = false }, seat) => {
    for (let i = 0; i < lands; i++) objects.push(boardObject(1000 + seat * 100 + i, seat, "land", { counters: { charge: i + 1 } }));
    for (let i = 0; i < creatures; i++) {
      // The engine shows each +1/+1 counter on the permanent's power and toughness; the printed base stays 2/2.
      const power = 2 + i + 1;
      objects.push(boardObject(1050 + seat * 100 + i, seat, "creature", { counters: { P1P1: i + 1 }, power, toughness: power }));
    }
    for (let i = 0; i < artifacts; i++) {
      objects.push(boardObject(1080 + seat * 100 + i, seat, "artifact", { counters: { charge: i + 1 } }, i));
    }
    if (commander) commanders.push(boardObject(1090 + seat * 100, seat, "commander", { zone: "Command", is_commander: true }));
    for (let i = 0; i < tokens; i++) objects.push(boardObject(3000 + seat * 100 + i, seat, "creature", { is_token: true }));
  });
  const hand = Array.from({ length: 5 }, (_, i) => ({ ...boardObject(5000 + i, 0, i % 2 ? "creature" : "land"), zone: "Hand" }));
  return {
    ...nativeDefaults, rng_seed: 1, turn_number: 5, active_player: 0, phase: "PreCombatMain",
    // Standard seats two: a table with more seats uses a format that admits them.
    format_config: seats.length > 2
      ? { ...(nativeDefaults.format_config as object), format: "FreeForAll", min_players: 2, max_players: seats.length, team_based: false }
      : nativeDefaults.format_config,
    lands_played_this_turn: 0,
    players: seats.map((_, id) => {
      const library: number[] = [];
      return { ...nativePlayerDefaults, id, lands_played_this_turn: 0, library, hand: id === 0 ? hand.map((card) => card.id) : [], graveyard: [] };
    }),
    seat_order: seats.map((_, id) => id),
    objects: Object.fromEntries([...objects, ...hand, ...commanders].map((object) => [object.id, object])),
    battlefield: objects.map((object) => object.id), stack: [], exile: [], command_zone: commanders.map((object) => object.id), next_object_id: 9000,
    priority_player: 0, priority_passes: [], waiting_for: { type: "Priority", data: { player: 0 } }, priority_passing_modes: { 0: "FullControl" },
  };
}

const BOARD = (creatures: number): Seat[] => [{ lands: 11, creatures, tokens: 4, artifacts: 7, commander: true }, { lands: 3, creatures: 2, tokens: 0 }];

async function loadBoard(page: Page, state: BoardState, viewport: { width: number; height: number }, preferences: Record<string, unknown> = {}) {
  await page.setViewportSize(viewport);
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
  await page.addInitScript((overrides) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", masterVolume: 0, sfxVolume: 0, musicVolume: 0, nativeEngineEnabled: false,
        priorityPassingMode: "FullControl", battlefieldCardDisplay: "art_crop", ...overrides,
      },
    }));
  }, preferences);
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(state));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
  await page.getByRole("button", { name: "Dismiss", exact: true }).click({ timeout: 1500 }).catch(() => undefined);
}

const landscape = { width: 1920, height: 1080 };
const portrait = { width: 1024, height: 1366 };
const viewer = '[data-testid="player-area-0"]';
const creatureRow = `${viewer} [data-debug-label="Creatures"][data-rail-yield]`;
const railSelector = "[data-flex-zone='actionRail']";
const creature = (id: number) => `${creatureRow} [data-permanent-card="${id}"]`;

test.describe.configure({ timeout: 40_000, retries: 0 });
test.use({ actionTimeout: 7000, navigationTimeout: 10_000 });

type BoardState = ReturnType<typeof boardState>;

async function prepareRestore(page: Page, state: BoardState) {
  await page.keyboard.press("Backquote");
  await page.getByPlaceholder("Paste GameState JSON...").fill(JSON.stringify(state));
}

function restore(page: Page) {
  return page.getByRole("button", { name: "Restore", exact: true }).dispatchEvent("click");
}

async function waitForRoom(page: Page, row = creatureRow) {
  await expect(page.locator(row)).toHaveAttribute("data-rail-padded", "", { timeout: 5000 });
  // Start after the row's deferred measurements and any entrance motion.
  await page.waitForTimeout(1000);
}

type RailChange = {
  started: boolean;
  sawTransition: boolean;
  departedEarly: boolean;
};

/** Move the rail on the same DOM update as the card change. The recorded room is the room after each paint. */
async function watchRoomRelease(page: Page, row: string, signal: string, when: "added" | "removed" | "flight") {
  return page.evaluate(({ row, railSelector, signal, when }) => {
    const rail = document.querySelector<HTMLElement>(railSelector);
    const lane = document.querySelector<HTMLElement>(row);
    if (!rail || !lane || !lane.hasAttribute("data-rail-padded")) throw new Error("The starting row needs rail room");
    const result: RailChange = { started: false, sawTransition: false, departedEarly: false };
    const channel = new MessageChannel();
    let startedAt = 0;
    let frame = 0;
    const changed = () => document.querySelector(signal) !== null;
    const update = () => {
      if (result.started || changed() !== (when !== "removed")) return;
      result.started = true;
      startedAt = performance.now();
      // Translate the rail clear of the seat without changing its docked layout.
      rail.style.translate = "200vw 0";
      frame = requestAnimationFrame(tick);
    };
    const tick = () => {
      channel.port2.postMessage(null);
      frame = requestAnimationFrame(tick);
    };
    channel.port1.onmessage = () => {
      const transitioning = when === "flight" ? changed() : performance.now() - startedAt < 400;
      result.sawTransition ||= transitioning;
      result.departedEarly ||= transitioning && !lane.hasAttribute("data-rail-padded");
    };
    const observer = new MutationObserver(update);
    observer.observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ["data-grouped-ids"] });
    (window as Window & { finishRailWatch?: () => Promise<RailChange> }).finishRailWatch = async () => {
      await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      observer.disconnect();
      cancelAnimationFrame(frame);
      channel.port1.close();
      channel.port2.close();
      return result;
    };
  }, { row, railSelector, signal, when });
}

async function expectRoomReleased(page: Page, row: string) {
  await expect(page.locator(row)).not.toHaveAttribute("data-rail-padded", "", { timeout: 5000 });
  await expect(page.locator(row)).toBeVisible({ timeout: 5000 });
  const seen = await page.evaluate(() => (window as Window & { finishRailWatch: () => Promise<RailChange> }).finishRailWatch());
  expect(seen.started, "the card change triggered the rail move").toBe(true);
  expect(seen.sawTransition, "at least one paint was sampled during the card change").toBe(true);
  expect(seen.departedEarly, "the row kept its room while the card change was settling").toBe(false);
}

test("the creature row does not flip back between line layouts when the rail moves", async ({ page }) => {
  await loadBoard(page, boardState(BOARD(24)), landscape);
  await waitForRoom(page);

  const seen = await page.evaluate(async ({ creatureRow, railSelector }) => {
    const lane = document.querySelector<HTMLElement>(creatureRow)!;
    const rail = document.querySelector<HTMLElement>(railSelector)!;
    const cardSelector = '[data-permanent-card="1050"]';
    const signature = () => {
      const cards = Array.from(lane.querySelectorAll<HTMLElement>("[data-permanent-card]"));
      const lines = new Map<number, string[]>();
      for (const card of cards) {
        // Layout offsets exclude gliding transforms.
        let top = 0;
        for (let node: HTMLElement | null = card; node && lane.contains(node); node = node.offsetParent as HTMLElement | null) {
          top += node.offsetTop;
        }
        const bottom = top + card.offsetHeight;
        const line = [...lines.keys()].find((key) => Math.abs(key - bottom) < 12) ?? bottom;
        const ids = lines.get(line) ?? [];
        ids.push(card.dataset.permanentCard!);
        lines.set(line, ids);
      }
      return [...lines.values()].map((line) => line.join(",")).join("|");
    };
    const layouts = [signature()];
    const unpaddedReads: number[] = [];
    const rect = Element.prototype.getBoundingClientRect;
    Element.prototype.getBoundingClientRect = function () {
      if (this.matches(cardSelector) && lane.contains(this) && !lane.hasAttribute("data-rail-padded")) {
        unpaddedReads.push((this as HTMLElement).offsetWidth);
      }
      return rect.call(this);
    };
    const channel = new MessageChannel();
    try {
      rail.style.translate = "200vw 0";
      const until = performance.now() + 1200;
      do {
        await new Promise<void>((resolve) => {
          channel.port1.onmessage = () => resolve();
          requestAnimationFrame(() => channel.port2.postMessage(null));
        });
        const next = signature();
        if (next !== layouts[layouts.length - 1]) layouts.push(next);
      } while (performance.now() < until);
      return { layouts, firstMeasuredWidth: unpaddedReads[0], settledWidth: lane.querySelector<HTMLElement>(cardSelector)?.offsetWidth };
    } finally {
      Element.prototype.getBoundingClientRect = rect;
      channel.port1.close();
      channel.port2.close();
    }
  }, { creatureRow, railSelector });

  expect(seen.layouts[0]).toContain("|");
  expect(seen.layouts[seen.layouts.length - 1], "the wider row chose different line breaks").not.toBe(seen.layouts[0]);
  expect(new Set(seen.layouts).size, `the row revisited a line layout: ${seen.layouts.join(" -> ")}`).toBe(seen.layouts.length);
  expect(seen.settledWidth).toBeGreaterThan(0);
  expect(seen.firstMeasuredWidth, "the rail measured the unpadded fit before painting it").toBe(seen.settledWidth);
});

test("an arriving creature keeps the row beside the rail until the board settles", async ({ page }) => {
  await loadBoard(page, boardState(BOARD(24)), landscape);
  await prepareRestore(page, boardState(BOARD(25)));
  await waitForRoom(page);
  await expect(page.locator(creature(1074))).toHaveCount(0);
  await watchRoomRelease(page, creatureRow, creature(1074), "added");
  await restore(page);
  await expect(page.locator(creature(1074))).toBeVisible({ timeout: 5000 });
  await expectRoomReleased(page, creatureRow);
});

test("a leaving creature keeps the row beside the rail until the board settles", async ({ page }) => {
  await loadBoard(page, boardState(BOARD(25)), landscape);
  await prepareRestore(page, boardState(BOARD(24)));
  await waitForRoom(page);
  await expect(page.locator(creature(1074))).toBeVisible({ timeout: 5000 });
  await watchRoomRelease(page, creatureRow, creature(1074), "removed");
  await restore(page);
  await expect(page.locator(creature(1074))).toHaveCount(0, { timeout: 5000 });
  await expectRoomReleased(page, creatureRow);
});

function landState(played: boolean) {
  const state = boardState([{ lands: 7, creatures: 12, tokens: 0, artifacts: 7, commander: true }, { lands: 3, creatures: 2, tokens: 0 }]);
  for (const id of [1000, 1001, 1002, 1003]) state.objects[id].counters = {};
  if (played) {
    const id = state.players[0].hand.shift()!;
    Object.assign(state.objects[id], { zone: "Battlefield", counters: {} });
    state.battlefield.push(id);
    state.lands_played_this_turn = 1;
    state.players[0].lands_played_this_turn = 1;
  }
  return state;
}

test("a played land joining a pile keeps the row beside the rail until the board settles", async ({ page }) => {
  const lands = `${viewer} [data-debug-label="Lands"]`;
  const pile = `${lands} [data-grouped-ids~="1000"]`;
  const played = `${pile}[data-grouped-ids~="5000"]`;
  await loadBoard(page, landState(false), portrait);
  const row = `${viewer} [data-rail-yield]:has([data-debug-label="Lands"])`;
  await expect(page.locator(pile)).toBeVisible({ timeout: 5000 });
  await expect(page.locator(`${railSelector} .corner-action-panel`)).toBeVisible({ timeout: 5000 });
  if (await page.locator(row).getAttribute("data-rail-padded") === null) {
    // If the portrait dock is below the lands, place the rail over the pile first.
    await page.locator(railSelector).evaluate((rail: HTMLElement, pileSelector) => {
      const face = document.querySelector(pileSelector)!.getBoundingClientRect();
      const panel = rail.querySelector(".corner-action-panel")!.getBoundingClientRect();
      const x = (face.left + face.right - panel.left - panel.right) / 2;
      const y = (face.top + face.bottom - panel.top - panel.bottom) / 2;
      const transform = getComputedStyle(rail).transform;
      rail.style.transform = `translate(${x}px, ${y}px) ${transform === "none" ? "" : transform}`;
    }, pile);
  }
  await prepareRestore(page, landState(true));
  await waitForRoom(page, row);
  const face = await page.locator(pile).getAttribute("data-permanent-card");
  await watchRoomRelease(page, row, played, "added");
  await restore(page);
  await expect(page.locator(played)).toBeVisible({ timeout: 5000 });
  await expect(page.locator(played)).toHaveAttribute("data-permanent-card", face!, { timeout: 5000 });
  await expectRoomReleased(page, row);
});

test("a card filling the hand keeps the row beside the rail until the draw lands", async ({ page }) => {
  const state = boardState(BOARD(24));
  state.phase = "Upkeep";
  state.objects[5010] = boardObject(5010, 0, "creature", { zone: "Library" });
  state.players[0].library = [5010];
  await loadBoard(page, state, landscape, { cardAnimationStyle: "classic" });
  await waitForRoom(page);
  const flight = "[data-hand-draw-flight]";
  const drawn = '[data-draw-hand="0"] [data-draw-hand-card="5010"]';
  await expect(page.locator(drawn)).toHaveCount(0);
  await watchRoomRelease(page, creatureRow, flight, "flight");
  const draw = page.getByRole("button", { name: "Go to Draw", exact: true });
  await draw.click();
  await expect(page.locator(drawn)).toBeVisible({ timeout: 5000 });
  await expectRoomReleased(page, creatureRow);
});

function rowGeometry(page: Page) {
  return page.locator(`${viewer} [data-rail-yield]`).evaluateAll((rows) => rows.map((row) => {
    const { paddingLeft, paddingRight } = (row as HTMLElement).style;
    const sizes = Array.from(row.querySelectorAll<HTMLElement>("[data-permanent-card]"), (card) =>
      [card.dataset.permanentCard, card.offsetWidth, card.offsetHeight] as const).sort();
    return { paddingLeft, paddingRight, sizes };
  }));
}

test("creatures leaving a padded row leave the same card sizes and rail room as a fresh load", async ({ page }) => {
  const remaining = boardState(BOARD(2));
  await loadBoard(page, boardState(BOARD(24)), landscape);
  await prepareRestore(page, remaining);
  await waitForRoom(page);
  await expect(page.locator(creature(1073))).toBeVisible({ timeout: 5000 });
  await restore(page);
  await expect(page.locator(creature(1073))).toHaveCount(0, { timeout: 5000 });
  await expect(page.locator(creature(1051))).toBeVisible({ timeout: 5000 });
  await page.waitForTimeout(3000);
  const settled = await rowGeometry(page);

  const fresh = await page.context().newPage();
  try {
    await loadBoard(fresh, remaining, landscape);
    await expect(fresh.locator(creature(1051))).toBeVisible({ timeout: 5000 });
    await fresh.waitForTimeout(3000);
    const expected = await rowGeometry(fresh);
    const room = (rows: typeof expected) => rows.map(({ paddingLeft, paddingRight }) => [paddingLeft, paddingRight]);
    expect.soft(room(settled), "rail room after creatures leave matches a fresh load").toEqual(room(expected));
    expect(settled.map((row) => row.sizes), "card sizes after creatures leave match a fresh load")
      .toEqual(expected.map((row) => row.sizes));
  } finally {
    await fresh.close();
  }
});
