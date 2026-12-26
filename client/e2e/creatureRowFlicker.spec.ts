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
    players: seats.map((_, id) => ({ ...nativePlayerDefaults, id, lands_played_this_turn: 0, library: [], hand: id === 0 ? hand.map((card) => card.id) : [], graveyard: [] })),
    seat_order: seats.map((_, id) => id),
    objects: Object.fromEntries([...objects, ...hand, ...commanders].map((object) => [object.id, object])),
    battlefield: objects.map((object) => object.id), stack: [], exile: [], command_zone: commanders.map((object) => object.id), next_object_id: 9000,
    priority_player: 0, priority_passes: [], waiting_for: { type: "Priority", data: { player: 0 } }, priority_passing_modes: { 0: "FullControl" },
  };
}

const BOARD = (creatures: number): Seat[] => [{ lands: 11, creatures, tokens: 4, artifacts: 7, commander: true }, { lands: 3, creatures: 2, tokens: 0 }];

async function loadBoard(page: Page, seats: Seat[], viewport = { width: 1920, height: 1080 }, preferences: Record<string, unknown> = {}) {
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
  await page.getByRole("textbox").fill(JSON.stringify(boardState(seats)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
  await page.getByRole("button", { name: "Dismiss", exact: true }).click({ timeout: 1500 }).catch(() => undefined);
}

type RailFrame = { picture: string; simple: string };
type RailRecorder = { frames: RailFrame[]; xs: number[]; run: number; start(): void; stop(): void; read(): RailFrame[] };

/**
 * The full painted picture of the viewer's rows, installed into the page so every frame recorder reads the same facts:
 * each row's rail padding, its mode (one line, several lines, scrolling), the card ids on each line, the scroll range
 * and the card size. `simple` keeps the old padding-and-first-card-width picture only as a test's premise. `xs` follows
 * one creature's position apart from the layouts, as it moves while a layout stays.
 */
function installRailRecorder() {
  if ((window as unknown as { __railRecorder?: RailRecorder }).__railRecorder) return;
  const size = (cards: HTMLElement[]) => Array.from(new Set(cards.map((card) => `${card.offsetWidth}x${card.offsetHeight}`)))
    .sort().join(",") || "0x0";
  const picture = () => {
    const area = document.querySelector<HTMLElement>('[data-testid="player-area-0"]');
    const main = area?.querySelector<HTMLElement>('[data-debug-label="Creatures"] [data-permanent-card]');
    if (!area || !main) return null;
    const rows = Array.from(area.querySelectorAll<HTMLElement>("[data-rail-yield]"));
    const paddings = rows.map((row) => `${row.style.paddingLeft || 0}/${row.style.paddingRight || 0}`).join(" ");
    const simple = `${paddings} card=${main.offsetWidth}`;
    const layout = rows.map((row, index) => {
      const padding = `${row.style.paddingLeft || 0}/${row.style.paddingRight || 0}`;
      const faces = Array.from(row.querySelectorAll<HTMLElement>("[data-permanent-card]"))
        .filter((card) => !card.parentElement?.closest("[data-permanent-card]"))
        .map((card) => ({ card, box: card.getBoundingClientRect() }))
        .filter(({ box }) => box.width > 0 && box.height > 0);
      const lines: { top: number; bottom: number; height: number; items: typeof faces }[] = [];
      for (const item of faces.slice().sort((a, b) => a.box.top - b.box.top || a.box.left - b.box.left)) {
        const line = lines.find((one) => Math.min(one.bottom, item.box.bottom) - Math.max(one.top, item.box.top)
          > Math.min(one.height, item.box.height) * 0.5);
        if (line) {
          line.top = Math.min(line.top, item.box.top);
          line.bottom = Math.max(line.bottom, item.box.bottom);
          line.items.push(item);
        } else {
          lines.push({ top: item.box.top, bottom: item.box.bottom, height: item.box.height, items: [item] });
        }
      }
      const lineIds = lines.sort((a, b) => a.top - b.top).map((line) => line.items
        .sort((a, b) => a.box.left - b.box.left)
        .map(({ card }) => (card.dataset.groupedIds ?? card.dataset.permanentCard ?? "?").split(" ").join("+"))
        .join(","));
      const range = (element: HTMLElement) => Math.max(0, element.scrollHeight - element.clientHeight);
      const scrollers = [row, ...Array.from(row.querySelectorAll<HTMLElement>("[data-card-swing-clip]"))];
      const scroll = Math.max(...scrollers.map(range));
      const scrolling = scrollers.some((element) => /auto|scroll/.test(getComputedStyle(element).overflowY));
      const mode = scrolling ? "scrolling" : lineIds.length > 1 ? "several-lines" : "one-line";
      return `row=${index} padding=${padding} mode=${mode} lines=${lineIds.join("|") || "-"} scroll=${scroll} card=${size(faces.map(({ card }) => card))}`;
    }).join(" ; ");
    return { layout, simple };
  };
  const position = () => Math.round(document.querySelector<HTMLElement>('[data-testid="player-area-0"] [data-permanent-card="1050"]')
    ?.getBoundingClientRect().x ?? 0);
  const recorder: RailRecorder = {
    frames: [],
    xs: [],
    run: 0,
    start() {
      const run = ++this.run;
      this.frames = [];
      this.xs = [];
      const read = () => {
        if (this.run !== run) return;
        const next = picture();
        if (!next) return;
        const x = position();
        if (this.xs[this.xs.length - 1] !== x) this.xs.push(x);
        if (this.frames[this.frames.length - 1]?.picture !== next.layout) this.frames.push({ picture: next.layout, simple: next.simple });
      };
      read();
      const channel = new MessageChannel();
      channel.port1.onmessage = read;
      const tick = () => {
        if (this.run !== run) return;
        channel.port2.postMessage(0);
        requestAnimationFrame(tick);
      };
      requestAnimationFrame(tick);
    },
    stop() { this.run += 1; },
    read() { return this.frames.slice(); },
  };
  (window as unknown as { __railRecorder: RailRecorder }).__railRecorder = recorder;
  recorder.start();
}

/**
 * The values in turn, without repeats in a row. A limit on how often a board moves counts the paddings, or the old
 * padding and card width: the recorder also starts a frame for each step a card takes on its way.
 */
const turns = <T,>(values: T[]) => values.filter((value, index) => index === 0 || value !== values[index - 1]);
const paddingsOf = (picture: string) => picture.match(/padding=\S+/g)?.join(" ") ?? "";

/** Installs a fresh recorder into the loaded page and starts from the next painted frame. */
async function recordFromNow(page: Page) {
  await page.evaluate(installRailRecorder);
  await page.evaluate(() => (window as unknown as { __railRecorder: RailRecorder }).__railRecorder.start());
}

/** Records from the first painted frame of every document load, including reloads. */
function recordFromLoad(page: Page) {
  return page.addInitScript(installRailRecorder);
}

async function paintedFrames(page: Page) {
  return page.evaluate(() => (window as unknown as { __railRecorder: RailRecorder }).__railRecorder.read());
}

/** How often the viewer's board changes over 60 frames without input, the layout it shows, and the cards under a button. */
function watch(page: Page) {
  return page.evaluate(async () => {
    const area = document.querySelector('[data-testid="player-area-0"]');
    if (!area) throw new Error("no viewer area");
    const read = () => {
      const band = area.querySelector<HTMLElement>('[data-debug-label="Creatures"]');
      const card = band?.querySelector("[data-permanent-card]")?.getBoundingClientRect();
      const rows = Array.from(area.querySelectorAll<HTMLElement>("[data-rail-yield]"),
        (row) => `${row.clientHeight}:${row.style.paddingLeft || 0}/${row.style.paddingRight || 0}`);
      return `lane=${band?.clientHeight} card=${Math.round(card?.width ?? 0)} rows=${rows.join(" ")}`;
    };
    let last = read();
    let changes = 0;
    for (let frame = 0; frame < 60; frame += 1) {
      await new Promise(requestAnimationFrame);
      const now = read();
      if (now !== last) changes += 1;
      last = now;
    }
    // The first-run hint is passing: the board does not make room for it.
    const buttons = Array.from(document.querySelectorAll("[data-mobile-action-right] button, [data-testid='turn-status-line'], [data-commander-home] [data-command-dock]"))
      .filter((button) => !button.closest("[data-rail-nudge]"))
      .map((button) => button.getBoundingClientRect())
      .filter((box) => box.width && box.height);
    const covered = Array.from(area.querySelectorAll("[data-rail-yield] [data-permanent-card]"), (card) => card.getBoundingClientRect())
      .filter((card) => buttons.some((button) =>
        card.right > button.left && card.left < button.right && card.bottom > button.top && card.top < button.bottom)).length;
    return { changes, covered, layout: last, buttons: buttons.length };
  });
}

/** The rows' turns take a few frames to show, and the seat's settling a moment: watch once the board has had both. */
async function still(page: Page, at: string) {
  await page.waitForTimeout(2500);
  const seen = await watch(page);
  console.log(`FLICK ${at} changes=${seen.changes} covered=${seen.covered} ${seen.layout}`);
  expect.soft(seen.buttons, `${at}: the rail shows its buttons`).toBeGreaterThan(0);
  expect.soft(seen.changes, `${at}: changes without input`).toBe(0);
  expect.soft(seen.covered, `${at}: cards under the rail`).toBe(0);
  return seen.layout;
}

/** Replaces the game state from the in-game debug panel: the board stays mounted, as in a game. */
async function restore(page: Page, seats: Seat[]) {
  await restoreState(page, boardState(seats));
}

async function restoreState(page: Page, state: ReturnType<typeof boardState>) {
  await page.keyboard.press("Backquote");
  await page.getByPlaceholder("Paste GameState JSON...").fill(JSON.stringify(state));
  await page.getByRole("button", { name: "Restore", exact: true }).click();
  await expect(page.getByText("State restored from import", { exact: true }).first()).toBeVisible();
  await page.keyboard.press("Backquote");
  await expect(page.getByPlaceholder("Paste GameState JSON...")).toBeHidden();
}

/**
 * A drag a frame can see. The drag library starts a drag on the frame after a move and drops one that is let go
 * before that frame, which a slow machine does to a scripted drag made in one go.
 */
async function drag(page: Page, from: { x: number; y: number }, by: { x: number; y: number }) {
  const frame = () => page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  for (const part of [0.5, 1]) {
    await page.mouse.move(from.x + by.x * part, from.y + by.y * part, { steps: 4 });
    await frame();
  }
  await page.mouse.up();
}

for (const creatures of [20, 24]) {
  test(`${creatures + 4} creatures beside the rail hold still through resizes and creatures coming and going`, async ({ page }) => {
    test.setTimeout(420_000);
    await loadBoard(page, BOARD(creatures));
    const first = await still(page, "1920x1080 on load");
    expect.soft(first, "a row makes room for the rail on this board").toMatch(/\/[1-9]\d*px/);
    await page.setViewportSize({ width: 1540, height: 900 });
    await still(page, "1540x900");
    await page.setViewportSize({ width: 1920, height: 980 });
    await still(page, "1920x980");
    await page.setViewportSize({ width: 1920, height: 1080 });
    const resized = await still(page, "1920x1080 after two resizes");
    expect.soft(resized, "a load and a load with two resizes after it end the same").toBe(first);
    await restore(page, BOARD(creatures + 1));
    await still(page, "one creature more");
    await restore(page, BOARD(creatures));
    expect.soft(await still(page, "one creature less again"), "the same board, the same layout").toBe(resized);
  });
}

/** Every layout the viewer's rows paint in turn, from the moment a restored board is applied. */
async function layoutsThrough(page: Page, seats: Seat[]) {
  await page.keyboard.press("Backquote");
  await page.getByPlaceholder("Paste GameState JSON...").fill(JSON.stringify(boardState(seats)));
  await page.waitForTimeout(1500);
  await recordFromNow(page);
  await page.getByRole("button", { name: "Restore", exact: true }).click();
  await page.waitForTimeout(2500);
  const seen = (await paintedFrames(page)).map((frame) => frame.picture);
  await page.keyboard.press("Backquote");
  await expect(page.getByPlaceholder("Paste GameState JSON...")).toBeHidden();
  return seen;
}

const SMALL = (creatures: number): Seat[] => [{ lands: 7, creatures, tokens: 0 }, { lands: 3, creatures: 2, tokens: 0 }];

const ONE_LINE = (creatures: number): Seat[] => [{ lands: 7, creatures, tokens: 0, commander: true }, { lands: 3, creatures: 2, tokens: 0 }];

// The count includes where the change starts. A row can be measured while its cards still have the previous size, so the
// biggest board may go out and back once. Main keeps flipping on the two biggest boards.
for (const [label, board, creatures, most] of [["28 creatures", BOARD, 24, 3], ["24 creatures", BOARD, 20, 2],
  ["8 creatures and 7 lands", SMALL, 8, 2], ["12 creatures beside the commander", ONE_LINE, 12, 2],
  ["15 creatures beside the commander", ONE_LINE, 15, 2]] as const) {
  test(`${label}: a creature arriving or leaving pads the rows at most ${most} times in turn, then they hold still`, async ({ page }) => {
    test.setTimeout(420_000);
    await loadBoard(page, board(creatures));
    await page.waitForTimeout(2500);
    for (const [step, count] of [["one arrives", creatures + 1], ["it leaves", creatures]] as const) {
      const seen = await layoutsThrough(page, board(count));
      // The board did change: the creature beyond the first count is there, or gone again.
      await expect.soft(page.locator(`[data-testid="player-area-0"] [data-object-id="${1050 + creatures}"]`)).toHaveCount(count - creatures);
      console.log(`FLICK ${label}, ${step}: ${seen.join(" then ")}`);
      const paddings = turns(seen.map(paddingsOf));
      expect.soft(paddings.length, `${step}: the paddings in turn were ${paddings.join(" then ")}`).toBeLessThanOrEqual(most);
      expect.soft(seen.length - new Set(seen).size, `${step}: returns to a layout it left: ${seen.join(" then ")}`).toBe(0);
      await still(page, `${label}, ${step}`);
    }
  });
}

// 25 single creatures and a pile of 3, 11 lands and 7 artifacts: a board on which nothing needs the room at 1920x1080.
const WIDE = (): Seat[] => [{ lands: 11, creatures: 25, tokens: 3, artifacts: 7 }, { lands: 3, creatures: 2, tokens: 0 }];

/** Where the viewer's rows end and how wide a creature is drawn. */
function ending(page: Page) {
  return page.evaluate(() => {
    const area = document.querySelector('[data-testid="player-area-0"]')!;
    const rows = Array.from(area.querySelectorAll<HTMLElement>("[data-rail-yield]"), (row) => `${row.style.paddingLeft || 0}/${row.style.paddingRight || 0}`);
    const card = area.querySelector('[data-debug-label="Creatures"] [data-permanent-card]')?.getBoundingClientRect();
    return `rows=${rows.join(" ")} card=${Math.round(card?.width ?? 0)}`;
  });
}

for (const [width, height] of [[1920, 1080], [1600, 900], [1366, 768]]) {
  const room = width > 1366 ? "keep the same rail room" : "keep no more rail room than main";
  test(`at ${width}x${height} a load, a resize and a load after it ${room}`, async ({ page }) => {
    test.setTimeout(420_000);
    await loadBoard(page, WIDE(), { width, height });
    await still(page, `wide ${width}x${height} on load`);
    const loaded = await ending(page);
    await page.setViewportSize({ width: 1280, height: 720 });
    await page.waitForTimeout(2500);
    await page.setViewportSize({ width, height });
    await still(page, `wide ${width}x${height} resized back`);
    const resized = await ending(page);
    await page.reload();
    await expect(page.getByTestId("player-area-0")).toBeVisible();
    await still(page, `wide ${width}x${height} reloaded`);
    const reloaded = await ending(page);
    console.log(`FLICK wide ${width}x${height} load ${loaded} | resized ${resized} | reloaded ${reloaded}`);
    // On main nothing lies under the rail here with no room kept, so none may be.
    if (width > 1366) expect.soft(loaded, "a board that needs no room").toContain("rows=0/0 0/0");
    if (width > 1366) {
      expect.soft(resized, "after a resize").toBe(loaded);
      expect.soft(reloaded, "after loading again").toBe(loaded);
    } else {
      // Main rests with either none or 156px on the first row after a load here, with nothing under the rail
      // either way, so both are allowed.
      for (const seen of [loaded, resized, reloaded]) {
        expect.soft(seen, "no more room than main keeps").toMatch(/rows=0\/(0|156px) 0\/0 /);
      }
    }
  });
}

/** How often the rows' own boxes are read over 60 frames: the rail hook reads them on every look it takes. */
function looks(page: Page) {
  return page.evaluate(async () => {
    const counted = window as unknown as { rowReads: number };
    const before = counted.rowReads;
    for (let frame = 0; frame < 60; frame += 1) await new Promise(requestAnimationFrame);
    return counted.rowReads - before;
  });
}

test("after a load and after creatures tap, the rail hook stops looking", async ({ page }) => {
  test.setTimeout(420_000);
  await page.addInitScript(() => {
    const counted = window as unknown as { rowReads: number };
    counted.rowReads = 0;
    const original = Element.prototype.getBoundingClientRect;
    Element.prototype.getBoundingClientRect = function (this: Element) {
      if (this.hasAttribute("data-rail-yield")) counted.rowReads += 1;
      return original.call(this);
    };
  });
  await loadBoard(page, BOARD(24));
  await page.waitForTimeout(3000);
  expect.soft(await page.evaluate(() => (window as unknown as { rowReads: number }).rowReads), "the hook's reads are counted").toBeGreaterThan(0);
  expect.soft(await looks(page), "looks after the load").toBe(0);
  const before = await ending(page);
  const tapped = boardState(BOARD(24));
  for (const object of Object.values(tapped.objects) as unknown as { id: number; tapped: boolean }[]) {
    if (object.id >= 1050 && object.id < 1062) object.tapped = true;
  }
  await restoreState(page, tapped);
  await page.waitForTimeout(3000);
  await expect(page.locator('[data-testid="player-area-0"] [data-tap-angle]').first(), "creatures are drawn tapped").toBeVisible();
  expect.soft(await looks(page), "looks after creatures tap").toBe(0);
  const after = await ending(page);
  console.log(`FLICK tap: ${before} | ${after}`);
  // The paddings only: the first creature is tapped, and its tilt widens its box.
  expect.soft(after.split(" card=")[0], "a tap moves nothing").toBe(before.split(" card=")[0]);
});

/** A row's room must never move the seat's area: the area's place is part of what a row is asked. */
function areaWithRoom(page: Page) {
  return page.evaluate(() => {
    const seat = document.querySelector<HTMLElement>('[data-testid="player-area-0"]')!;
    // The element the hook measures: the seat's content, which the split view zooms.
    const content = seat.querySelector<HTMLElement>(":scope > div.flex-col.px-1")!;
    const rows = Array.from(seat.querySelectorAll<HTMLElement>("[data-rail-yield]"));
    const place = () => {
      const box = content.getBoundingClientRect();
      return `${Math.round(box.top)}+${Math.round(box.height)}`;
    };
    const kept = rows.map((row) => row.style.paddingRight);
    const places = ["", "600px"].map((room) => {
      for (const row of rows) row.style.paddingRight = room;
      return place();
    });
    rows.forEach((row, index) => { row.style.paddingRight = kept[index]; });
    return places;
  });
}

async function areaHolds(page: Page, at: string) {
  const [without, withRoom] = await areaWithRoom(page);
  console.log(`FLICK area ${at}: ${without} without room, ${withRoom} with`);
  expect.soft(withRoom, `${at}: the seat's area with and without room`).toBe(without);
}

test("a row's rail room never moves the seat's area", async ({ page }) => {
  test.setTimeout(420_000);
  await loadBoard(page, BOARD(24));
  await page.waitForTimeout(2500);
  await areaHolds(page, "1920x1080, log docked");
  await page.getByTestId("player-area-0").getByRole("button", { name: /^Expand .* group$/ }).first().click();
  await page.waitForTimeout(1500);
  await still(page, "a pile opened");
  await areaHolds(page, "a pile opened");
  await restore(page, [...BOARD(20), { lands: 4, creatures: 3, tokens: 0 }, { lands: 4, creatures: 3, tokens: 0 }]);
  await page.waitForTimeout(2500);
  await areaHolds(page, "four players");
});

test.describe("a phone held upright", () => {
  test.use({ hasTouch: true });
  test("keeps its seat area and settles", async ({ page }) => {
    test.setTimeout(420_000);
    await loadBoard(page, BOARD(12), { width: 390, height: 844 });
    await still(page, "390x844");
    await areaHolds(page, "390x844");
  });
});

test("a row at the edge of wrapping holds still", async ({ page }) => {
  test.setTimeout(420_000);
  await loadBoard(page, ONE_LINE(9), { width: 1366, height: 768 });
  await still(page, "9 creatures 1366x768");
  for (const creatures of [10, 11, 12, 13, 14]) {
    await restore(page, ONE_LINE(creatures));
    await still(page, `${creatures} creatures 1366x768`);
  }
});

/** How often the seat's room, zoom, place or creature size changes over 120 frames, and what it shows. */
function zoomedSeat(page: Page) {
  return page.evaluate(async () => {
    const seat = document.querySelector<HTMLElement>('[data-testid="player-area-0"]')!;
    const content = seat.querySelector<HTMLElement>(":scope > div.flex-col.px-1")!;
    const read = () => {
      const box = content.getBoundingClientRect();
      const card = seat.querySelector('[data-debug-label="Creatures"] [data-permanent-card]')?.getBoundingClientRect();
      const rows = Array.from(seat.querySelectorAll<HTMLElement>("[data-rail-yield]"), (row) => `${row.style.paddingLeft || 0}/${row.style.paddingRight || 0}`);
      return `zoom=${content.style.zoom || 1} area=${Math.round(box.top)}+${Math.round(box.height)}x${Math.round(box.width)} rows=${rows.join(" ")} card=${Math.round(card?.width ?? 0)}`;
    };
    let last = read();
    let changes = 0;
    for (let frame = 0; frame < 120; frame += 1) {
      await new Promise(requestAnimationFrame);
      const now = read();
      if (now !== last) changes += 1;
      last = now;
    }
    return { changes, layout: last, zoomed: Number(content.style.zoom || 1) < 1 };
  });
}

// Four players in the split view: the viewer's seat is zoomed to fit, from what its padded rows show.
// At 1366x768 this board never settles, on main as well: a fault of the seat fit, not of the rail room.
test("four players split at 1920x1080: a zoomed seat holds still with crowded rows", async ({ page }) => {
  test.setTimeout(900_000);
  const table = (creatures: number): Seat[] => [{ lands: 11, creatures, tokens: 4, artifacts: 7, commander: true },
    ...[0, 1, 2].map(() => ({ lands: 4, creatures: 3, tokens: 0 }))];
  await loadBoard(page, table(8), { width: 1920, height: 1080 }, { multiplayerBoardLayout: "split", multiplayerSplitLayoutNudgeDismissed: true });
  let zoomed = 0;
  for (const creatures of [8, 11, 14, 17, 20, 23, 26, 29]) {
    await restore(page, table(creatures));
    await page.waitForTimeout(3000);
    // The seat's own zoom may still be settling: count only once two looks a second apart agree.
    let layout = (await zoomedSeat(page)).layout;
    for (let tries = 0; tries < 10; tries += 1) {
      await page.waitForTimeout(1000);
      const next = (await zoomedSeat(page)).layout;
      if (next === layout) break;
      layout = next;
    }
    const seen = await zoomedSeat(page);
    console.log(`FLICK split 1920x1080 ${creatures} creatures changes=${seen.changes} ${seen.layout}`);
    expect.soft(seen.changes, `${creatures} creatures: changes without input`).toBe(0);
    if (seen.zoomed) zoomed += 1;
  }
  console.log(`FLICK split 1920x1080 zoomed on ${zoomed} boards`);
  expect.soft(zoomed, "the seat was zoomed on some board").toBeGreaterThan(0);
});

const LOAD_BOARDS: { name: string; seats: Seat[]; moves: number }[] = [
  { name: "7 lands and 7 support cards, 12 creatures", moves: 1,
    seats: [{ lands: 7, artifacts: 7, creatures: 12, tokens: 0, commander: true }, { lands: 3, creatures: 2, tokens: 0 }] },
  { name: "7 lands and 7 support cards, 20 creatures", moves: 1,
    seats: [{ lands: 7, artifacts: 7, creatures: 20, tokens: 0, commander: true }, { lands: 3, creatures: 2, tokens: 0 }] },
  { name: "11 lands and 7 support cards, 20 creatures and 4 tokens", moves: 1,
    seats: [{ lands: 11, artifacts: 7, creatures: 20, tokens: 4, commander: true }, { lands: 3, creatures: 2, tokens: 0 }] },
];

// The recorder reads after each frame is painted (the message posted in a frame callback is handled after paint), so
// only layouts on screen are counted, from the first frame a card exists.

// A flip goes back to a layout it left again and again. Main flips on most loads of these boards, not on every one, so
// one load would not show it.
const LOADS = 5;

for (const { name: board, seats, moves } of LOAD_BOARDS) {
  test(`${board}: a load moves the board at most ${moves} times and never goes back to a layout`, async ({ page }) => {
    test.setTimeout(420_000);
    await recordFromLoad(page);
    await loadBoard(page, seats);
    for (let load = 1; load <= LOADS; load += 1) {
      if (load > 1) {
        await page.reload();
        await expect(page.getByTestId("player-area-0")).toBeVisible();
      }
      await page.waitForTimeout(6000);
      const frames = await paintedFrames(page);
      const states = frames.map((frame) => frame.picture);
      const moved = turns(frames.map((frame) => frame.simple)).length - 1;
      console.log(`FLICK load ${board} ${load}: ${moved} moves, ${states.slice(0, 8).join(" then ")}`);
      expect.soft(states.length, `load ${load}: the board was seen`).toBeGreaterThan(0);
      expect.soft(moved, `load ${load}: moves`).toBeLessThanOrEqual(moves);
      expect.soft(states.length - new Set(states).size, `load ${load}: returns to a layout it left`).toBe(0);
      await still(page, `load ${load} of ${board}`);
    }
  });
}

// A flip at constant padding and first-card width used to leave no trace in the recorder. Wrapping a row into two
// lines and putting it back proves the full picture sees the change and the return.
test("the frame recorder reports a row wrapping into several lines and back at constant padding and card size", async ({ page }) => {
  test.setTimeout(180_000);
  await loadBoard(page, ONE_LINE(12));
  await page.waitForTimeout(3000);
  await recordFromNow(page);
  await page.evaluate(() => {
    const row = document.querySelector<HTMLElement>('[data-testid="player-area-0"] [data-debug-label="Creatures"] [data-battlefield-row]');
    if (!row) throw new Error("no creature row");
    row.style.flexWrap = "wrap";
    row.style.maxWidth = "420px";
  });
  await expect.poll(async () => (await paintedFrames(page)).some((frame) => /row=0 padding=[^ ]+ mode=several-lines/.test(frame.picture)),
    { message: "the creature row paints several lines", timeout: 10_000 }).toBe(true);
  await page.evaluate(() => {
    const row = document.querySelector<HTMLElement>('[data-testid="player-area-0"] [data-debug-label="Creatures"] [data-battlefield-row]');
    row?.style.removeProperty("flex-wrap");
    row?.style.removeProperty("max-width");
  });
  const first = (await paintedFrames(page))[0]?.picture;
  await expect.poll(async () => {
    const frames = await paintedFrames(page);
    return first !== undefined && frames.length > 1 && frames[frames.length - 1].picture === first;
  }, { message: "the row returns to the layout it left", timeout: 10_000 }).toBe(true);
  const frames = await paintedFrames(page);
  const simple = frames.map((frame) => frame.simple);
  console.log(`FLICK wrap: ${frames.map((frame) => frame.picture).join(" then ")}`);
  expect.soft(frames.some((frame) => /row=0 padding=[^ ]+ mode=several-lines/.test(frame.picture)), "the deliberate wrap was recorded").toBe(true);
  expect.soft(new Set(simple).size, `padding and first card width, the old picture: ${simple.join(" then ")}`).toBe(1);
  expect.soft(frames.length - new Set(frames.map((frame) => frame.picture)).size,
    `the full picture returns to a layout: ${frames.map((frame) => frame.picture).join(" then ")}`).toBeGreaterThan(0);
});

// The rail measure sets each card to its resting transform with `!important`. That outranks every animation, but not a
// CSS transition, so a card on its way must be moved by its inline transform alone.
test("a card glides by its inline transform alone, so the rail measure can set it to rest", async ({ page }) => {
  test.setTimeout(180_000);
  await loadBoard(page, ONE_LINE(12));
  await page.waitForTimeout(3000);
  await page.evaluate(() => {
    const seen = { glided: 0, run: [] as string[] };
    (window as unknown as { glides: typeof seen }).glides = seen;
    const tick = () => {
      for (const card of Array.from(document.querySelectorAll<HTMLElement>('[data-testid="player-area-0"] [data-permanent-card]'))) {
        if (card.style.transform.includes("translate3d")) seen.glided += 1;
        const { transitionProperty, transitionDuration } = getComputedStyle(card);
        const transition = /\b(all|transform)\b/.test(transitionProperty) && transitionDuration.split(",").some((time) => parseFloat(time) > 0);
        const animation = card.getAnimations().some((one) =>
          (one.effect as KeyframeEffect).getKeyframes().some((frame) => "transform" in frame));
        if (transition || animation) seen.run.push(`${card.dataset.permanentCard} ${transition ? "transition" : "animation"}`);
      }
      requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  });
  await restore(page, ONE_LINE(13));
  await page.waitForTimeout(1000);
  const { glided, run } = await page.evaluate(() => (window as unknown as { glides: { glided: number; run: string[] } }).glides);
  expect(glided, "frames with a card on its way").toBeGreaterThan(0);
  expect(run, "cards the browser moves itself").toEqual([]);
});

// A row can be measured while its cards still have the previous layout's size, so one change can move it twice, and
// each frame is read after it is painted, so only layouts on screen are counted.
test("a rail whose parts move moves the board at most twice each way and never goes back", async ({ page }) => {
  test.setTimeout(420_000);
  await loadBoard(page, BOARD(24));
  await page.waitForTimeout(3000);
  for (const [step, transform] of [["dragged up", "-260px -260px"], ["put back", ""]]) {
    await recordFromNow(page);
    await page.evaluate(async (next) => {
      document.querySelector<HTMLElement>("[data-flex-zone='actionRail']")!.style.translate = next;
      for (let frame = 0; frame < 150; frame += 1) await new Promise(requestAnimationFrame);
    }, transform);
    const seen = (await paintedFrames(page)).map((frame) => frame.picture);
    console.log(`FLICK rail ${step}: ${seen.join(" then ")}`);
    const paddings = turns(seen.map(paddingsOf));
    if (step === "dragged up") expect.soft(paddings.length, `rail ${step}: the paddings changed`).toBeGreaterThan(1);
    expect.soft(paddings.length, `rail ${step}: the paddings in turn were ${paddings.join(" then ")}`).toBeLessThanOrEqual(3);
    expect.soft(seen.length - new Set(seen).size, `rail ${step}: returns to a layout it left: ${seen.join(" then ")}`).toBe(0);
  }
});

const MOVE_BOARDS: { name: string; seats: Seat[] }[] = [
  ...LOAD_BOARDS,
  { name: "24 creatures and 4 tokens", seats: BOARD(24) },
  { name: "28 creatures and 4 tokens", seats: BOARD(28) },
];
// Down and up move the rail's parts past a row's edge; sideways changes how much room a row takes, and so how much the
// row above is left beside it.
const MOVES = ["0px 20px", "", "0px -20px", "", "-20px 0px", "", "-40px 0px", "", "0px 40px", ""];

/** The viewer's rows' paddings, and the width of a card in each. */
function railRows(page: Page) {
  return page.evaluate(() => {
    const rows = Array.from(document.querySelectorAll<HTMLElement>('[data-testid="player-area-0"] [data-rail-yield]'));
    return {
      paddings: rows.map((row) => `${row.style.paddingLeft || 0}/${row.style.paddingRight || 0}`).join(" "),
      cards: rows.map((row) => row.querySelector<HTMLElement>("[data-permanent-card]")?.offsetWidth ?? 0),
      sizes: rows.map((row) => {
        const card = row.querySelector<HTMLElement>("[data-permanent-card]");
        return card ? `${card.offsetWidth}x${card.offsetHeight}` : "0x0";
      }),
    };
  });
}

for (const { name: board, seats } of MOVE_BOARDS) {
  test(`${board}: a rail nudged a little never sends the rows back, and dragged away gives the room back`, async ({ page }) => {
    test.setTimeout(900_000);
    await loadBoard(page, seats);
    await page.waitForTimeout(6000);
    await still(page, `${board} before the moves`);
    const fresh = await railRows(page);
    console.log(`FLICK move ${board} fresh: ${fresh.paddings} cards=${fresh.cards.join("/")}`);
    for (const [index, transform] of MOVES.entries()) {
      const step = `${index + 1} to ${transform || "rest"}`;
      await recordFromNow(page);
      await page.evaluate(async (next) => {
        document.querySelector<HTMLElement>("[data-flex-zone='actionRail']")!.style.translate = next;
        for (let frame = 0; frame < 60; frame += 1) await new Promise(requestAnimationFrame);
      }, transform);
      const seen = (await paintedFrames(page)).map((frame) => frame.picture);
      expect.soft(seen.length - new Set(seen).size, `${board} ${step}: returns to a layout it left`).toBe(0);
      await still(page, `${board} ${step}`);
      const now = await railRows(page);
      console.log(`FLICK move ${board} ${step}: ${seen.join(" then ")} cards=${now.cards.join("/")}`);
      if (!transform) {
        for (const [row, width] of now.cards.entries()) {
          expect.soft(width, `${board} ${step}: cards in row ${row} against a fresh load`).toBeGreaterThanOrEqual(fresh.cards[row]);
        }
      }
    }
    // Dragged away by the player, the rail is level with none of these rows: the creature row gets its room back,
    // and no card lies under the rail.
    const panel = page.locator("[data-mobile-action-right] .corner-action-panel");
    const from = (await panel.boundingBox())!;
    // Premise: the player's drag moved the rail.
    await page.keyboard.press("Control+Shift+L");
    const at = (await panel.boundingBox())!;
    await drag(page, { x: at.x + at.width / 2, y: at.y + 12 }, { x: 0, y: -560 });
    await page.keyboard.press("Control+Shift+L");
    await expect.poll(async () => (await panel.boundingBox())!.y, { timeout: 30_000 }).toBeLessThan(from.y - 400);
    await still(page, `${board} dragged away`);
    const away = await railRows(page);
    const afterDrag = await watch(page);
    console.log(`FLICK move ${board} dragged away: ${away.paddings} cards=${away.cards.join("/")}`);
    expect.soft(away.paddings.split(" ")[0], `${board}: room kept on the creature row for a rail that is gone`).toBe("0/0");
    expect.soft(afterDrag.covered, `${board}: cards under the rail dragged away`).toBe(0);
  });
}

const OPPONENT = { lands: 3, creatures: 2, tokens: 0 };
const F1_BOARDS: [string, Seat[]][] = [
  ["7+12", [{ lands: 7, artifacts: 7, creatures: 12, tokens: 0, commander: true }, OPPONENT]],
  ["7+20", [{ lands: 7, artifacts: 7, creatures: 20, tokens: 0, commander: true }, OPPONENT]],
  ["11+20+4", [{ lands: 11, artifacts: 7, creatures: 20, tokens: 4, commander: true }, OPPONENT]],
  ["24+4", BOARD(24)],
  ["28+4", BOARD(28)],
];

/** Four of the lands are identical, so they lie in one pile: tapping one splits it, playing one joins it. */
function f1State(seats: Seat[], action: "rest" | "tap" | "play") {
  const state = boardState(seats);
  const objects = state.objects as unknown as Record<string, { zone: string; tapped: boolean; counters: Record<string, number> }>;
  for (const id of [1000, 1001, 1002, 1003]) objects[id].counters = {};
  if (action === "tap") objects[1000].tapped = true;
  if (action === "play") {
    // The first card in the viewer's hand is an Island: playing it moves it to the battlefield, joining the pile.
    const hand = state.players[0].hand;
    const played = hand[0];
    hand.splice(0, 1);
    objects[played].zone = "Battlefield";
    objects[played].counters = {};
    state.battlefield.push(played);
    state.lands_played_this_turn = 1;
    state.players[0].lands_played_this_turn = 1;
  }
  return state;
}

/** The same hand after a second land has been played into the pile the first one joined. */
function twoLandsPlayed(seats: Seat[]) {
  const state = f1State(seats, "play");
  const objects = state.objects as unknown as Record<string, { zone: string; counters: Record<string, number>; card_types: { core_types: string[] } }>;
  const hand = state.players[0].hand;
  const second = hand.find((id: number) => objects[id].card_types.core_types.includes("Land"));
  if (second === undefined) throw new Error("no second land in hand");
  hand.splice(hand.indexOf(second), 1);
  objects[second].zone = "Battlefield";
  objects[second].counters = {};
  state.battlefield.push(second);
  state.lands_played_this_turn = 2;
  state.players[0].lands_played_this_turn = 2;
  return state;
}

/** The nearest a creature at rest stands left of a button level with it. */
function gap(page: Page) {
  return page.evaluate(() => {
    const cards = Array.from(document.querySelectorAll('[data-testid="player-area-0"] [data-debug-label="Creatures"] [data-permanent-card]'),
      (card) => card.getBoundingClientRect());
    const buttons = Array.from(document.querySelectorAll("[data-mobile-action-right] button, [data-testid='turn-status-line'], [data-commander-home] [data-command-dock]"))
      .filter((button) => !button.closest("[data-rail-nudge]"))
      .map((button) => button.getBoundingClientRect())
      .filter((box) => box.width && box.height);
    const gaps = buttons.flatMap((button) =>
      cards.filter((card) => card.top < button.bottom && card.bottom > button.top).map((card) => button.left - card.right));
    return gaps.length ? Math.round(Math.min(...gaps)) : null;
  });
}

const TAKES = 5;

for (const [name, seats] of F1_BOARDS) {
  test(`F1 ${name}: tap a land, play a land`, async ({ page }) => {
    test.setTimeout(1_800_000);
    await loadBoard(page, seats);
    await page.waitForTimeout(3000);
    await page.keyboard.press("Backquote");
    const paste = page.getByPlaceholder("Paste GameState JSON...");
    const apply = async (action: "rest" | "tap" | "play") => {
      await paste.fill(JSON.stringify(f1State(seats, action)));
      await page.getByRole("button", { name: "Restore", exact: true }).click();
      await page.waitForTimeout(2500);
    };
    for (const action of ["tap", "play"] as const) {
      let returned = 0;
      for (let take = 1; take <= TAKES; take += 1) {
        await apply("rest");
        const room = await gap(page);
        await recordFromNow(page);
        await apply(action);
        const states = (await paintedFrames(page)).map((frame) => frame.picture);
        const end = await watch(page);
        if (action === "tap") {
          await expect.soft(page.locator('[data-testid="player-area-0"] [data-debug-label="Lands"] [data-tap-angle]').first(),
            `${name} ${take}: the tapped land is drawn tapped`).toBeVisible();
        }
        const returns = states.length - new Set(states).size;
        if (returns > 0) returned += 1;
        console.log(`F1TAKE ${name} ${action} ${take}: returns=${returns} moving=${end.changes} covered=${end.covered} gap=${room} | ${states.slice(0, 9).join(" then ")}`);
        expect.soft(states.length, `${name} ${action} ${take}: the board was seen`).toBeGreaterThan(0);
        expect.soft(states.length - new Set(states).size, `${name} ${action} ${take}: returns to a layout it left`).toBe(0);
        expect.soft(end.changes, `${name} ${action} ${take}: changes without input`).toBe(0);
        expect.soft(end.covered, `${name} ${action} ${take}: cards under the rail`).toBe(0);
      }
      console.log(`F1SUM ${name} ${action}: returned in ${returned} of ${TAKES}`);
    }
  });
}

// An upright 1024 screen puts the hand and the rows in a different place: playing one land, and two lands 200 ms apart,
// must leave no layout and come back to it.
test("at 1024x1366 one land played, and two played 200 ms apart, never send the rows back", async ({ page }) => {
  test.setTimeout(420_000);
  const seats = BOARD(24);
  await loadBoard(page, seats, { width: 1024, height: 1366 });
  await page.waitForTimeout(3000);
  await page.keyboard.press("Backquote");
  const cases = [
    ["one land", async () => { await apply(page, f1State(seats, "play")); }],
    ["two lands 200 ms apart", async () => {
      await apply(page, f1State(seats, "play"));
      await page.waitForTimeout(200);
      await apply(page, twoLandsPlayed(seats));
    }],
  ] as const;
  for (const [name, play] of cases) {
    await apply(page, f1State(seats, "rest"));
    await page.waitForTimeout(3000);
    await recordFromNow(page);
    await play();
    await page.waitForTimeout(3000);
    const seen = await followed(page);
    console.log(`FLICK 1024 ${name}: ${seen.layouts.join(" then ")}`);
    expect.soft(seen.layouts.length, `${name}: the board was seen`).toBeGreaterThan(0);
    expect.soft(seen.layouts.length - new Set(seen.layouts).size,
      `${name}: returns to a layout it left: ${seen.layouts.join(" then ")}`).toBe(0);
  }
});

// A press held on a creature stays on that creature when the rail moves while the press is held: the card stands still
// under it and the click lands there. What the click then does is not asked: on a slow host the hold outlasts the
// long-press delay, on main too.
test("a press held on a creature while the rail moves stays on that creature", async ({ page }) => {
  test.setTimeout(180_000);
  await loadBoard(page, BOARD(24));
  await still(page, "before a press held on a creature");
  const card = page.locator('[data-testid="player-area-0"] [data-debug-label="Creatures"] [data-permanent-card="1050"]');
  const id = await card.getAttribute("data-permanent-card");
  await page.evaluate(() => {
    const seen = window as unknown as { clicked: (string | null)[] };
    seen.clicked = [];
    window.addEventListener("click", (event) => {
      seen.clicked.push((event.target as Element).closest("[data-permanent-card]")?.getAttribute("data-permanent-card") ?? null);
    }, true);
  });
  const resting = (await card.boundingBox())!;
  await page.mouse.move(resting.x + resting.width / 2, resting.y + resting.height / 2);
  await page.waitForTimeout(150);
  // Read the box again once the pointer's hover has settled, so the press lands on the creature.
  const box = (await card.boundingBox())!;
  const x = box.x + box.width / 2;
  const y = box.y + box.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  const held = await page.evaluate(async (point: { x: number; y: number }) => {
    const under = document.elementFromPoint(point.x, point.y)?.closest("[data-permanent-card]")?.getAttribute("data-permanent-card") ?? null;
    const rail = document.querySelector<HTMLElement>("[data-flex-zone='actionRail']")!;
    const panel = document.querySelector<HTMLElement>("[data-mobile-action-right] .corner-action-panel");
    const paddings = () => Array.from(document.querySelectorAll<HTMLElement>('[data-testid="player-area-0"] [data-rail-yield]'),
      (row) => `${row.style.paddingLeft || 0}/${row.style.paddingRight || 0}`).join(" ");
    const top = panel?.getBoundingClientRect().top ?? 0;
    const before = paddings();
    const card = document.querySelector<HTMLElement>(`[data-permanent-card="${under}"]`)!;
    const at = card.getBoundingClientRect();
    rail.style.translate = "0px 20px";
    // The hook answers the move on its next frame.
    for (let frame = 0; frame < 2; frame += 1) await new Promise(requestAnimationFrame);
    const now = card.getBoundingClientRect();
    const stood = Math.round(Math.abs(now.x - at.x) + Math.abs(now.y - at.y) + Math.abs(now.width - at.width));
    return { under, top, before, moved: (panel?.getBoundingClientRect().top ?? 0) - top, after: paddings(), stood };
  }, { x, y });
  await page.mouse.up();
  console.log(`FLICK press: under=${held.under} rail=${Math.round(held.moved)}px paddings ${held.before} -> ${held.after}`);
  expect.soft(held.under, "the press starts on the creature").toBe(id);
  expect.soft(held.moved, "the rail moved 20px down while the press was held").toBeCloseTo(20, 0);
  expect.soft(held.stood, "the card stood still under the press").toBe(0);
  await expect.poll(() => page.evaluate(() => (window as unknown as { clicked: (string | null)[] }).clicked), { timeout: 30_000 })
    .toContain(id);
});

// Past twelve piles the creature row draws itself another way; the rail measure must still be able to size it.
test("a creature row that grows past twelve piles and shrinks again never goes out and back", async ({ page }) => {
  test.setTimeout(900_000);
  const table = (creatures: number): Seat[] => [{ lands: 7, artifacts: 7, creatures, tokens: 0, commander: true }, { lands: 3, creatures: 2, tokens: 0 }];
  await loadBoard(page, table(12));
  await page.waitForTimeout(3000);
  for (const creatures of [13, 16, 20, 19, 13, 12, 20]) {
    const seen = await layoutsThrough(page, table(creatures));
    console.log(`FLICK grow ${creatures}: ${seen.join(" then ")}`);
    expect.soft(seen.length - new Set(seen).size, `${creatures}: returns to a layout it left: ${seen.join(" then ")}`).toBe(0);
    await still(page, `grown to ${creatures}`);
  }
});

/** The 24 creature board with a Bonesplitter on the creature at the rail end, that one and the first tapped when asked. */
function equipped(tapped: boolean) {
  const state = boardState(BOARD(24));
  const objects = state.objects as unknown as Record<string, ReturnType<typeof boardObject> & { tapped: boolean; attachments?: number[] }>;
  const host = objects[1073];
  host.attachments = [1099];
  host.power = (host.power ?? 0) + 2;
  objects[1099] = boardObject(1099, 0, "artifact", {
    name: "Bonesplitter", base_name: "Bonesplitter", attached_to: { type: "Object", data: 1073 },
    card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
    base_card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] },
    mana_cost: { type: "Cost", generic: 1, shards: [] }, base_mana_cost: { type: "Cost", generic: 1, shards: [] },
  }) as unknown as typeof host;
  (state.battlefield as number[]).push(1099);
  for (const id of tapped ? [1050, 1073] : []) objects[id].tapped = true;
  return state;
}

// Turned slightly or fully: the buttons stay clear and no card is drawn anew.
for (const tapRotation of ["mtga", "classic"] as const) {
  test(`a tap on the creatures at both ends keeps the cards drawn and clear of the buttons, turned ${tapRotation}`, async ({ page }) => {
    test.setTimeout(420_000);
    await loadBoard(page, BOARD(24), undefined, { tapRotation });
    await restoreState(page, equipped(false));
    await page.waitForTimeout(3000);
    const creatures = page.locator('[data-testid="player-area-0"] [data-debug-label="Creatures"] [data-permanent-card]');
    const drawn = await creatures.evaluateAll((cards) => cards.map((card) => { (card as HTMLElement & { drawn?: boolean }).drawn = true; }).length);
    await restoreState(page, equipped(true));
    await page.waitForTimeout(3000);
    const kept = await creatures.evaluateAll((cards) => cards.filter((card) => (card as HTMLElement & { drawn?: boolean }).drawn).length);
    const end = await watch(page);
    console.log(`FLICK tap ${tapRotation}: kept ${kept} of ${drawn}, covered=${end.covered} changes=${end.changes}`);
    await expect.soft(page.locator('[data-testid="player-area-0"] [data-permanent-card="1073"][data-tap-angle]')).toBeVisible();
    expect.soft(kept, "cards drawn anew by the tap").toBe(drawn);
    expect.soft(end.changes, "changes without input").toBe(0);
    expect.soft(end.covered, "cards under the rail after the tap").toBe(0);
  });
}

test("a scrolled part of the board stays where the player scrolled it", async ({ page }) => {
  test.setTimeout(420_000);
  await loadBoard(page, BOARD(24), { width: 844, height: 390 });
  await page.waitForTimeout(3000);
  const scrolled = await page.evaluate(() => Array.from(document.querySelectorAll<HTMLElement>('[data-testid="player-area-0"] *'))
    .filter((part) => part.scrollHeight > part.clientHeight + 1 && /auto|scroll/.test(getComputedStyle(part).overflowY))
    .map((part) => {
      part.scrollTop = part.scrollHeight;
      part.dataset.testScrolled = "";
      return part.scrollTop;
    }));
  console.log(`FLICK scroll: ${scrolled.join()}`);
  expect.soft(scrolled.some((top) => top > 0), "a part of the board scrolls here").toBe(true);
  // A land tapped elsewhere in the seat: the rail measure looks again.
  const state = boardState(BOARD(24));
  (state.objects as unknown as Record<string, { tapped: boolean }>)[1000].tapped = true;
  await restoreState(page, state);
  await page.waitForTimeout(3000);
  const after = await page.locator("[data-test-scrolled]").evaluateAll((parts) => parts.map((part) => part.scrollTop));
  expect.soft(after, "scroll positions after the look").toEqual(scrolled);
});

/** How many of the viewer's cards lie under a button of the rail right now. */
function coveredNow(page: Page) {
  return page.evaluate(() => {
    const buttons = Array.from(document.querySelectorAll("[data-mobile-action-right] button, [data-testid='turn-status-line'], [data-commander-home] [data-command-dock]"))
      .filter((button) => !button.closest("[data-rail-nudge]"))
      .map((button) => button.getBoundingClientRect())
      .filter((box) => box.width && box.height);
    return Array.from(document.querySelectorAll('[data-testid="player-area-0"] [data-rail-yield] [data-permanent-card]'), (card) => card.getBoundingClientRect())
      .filter((card) => buttons.some((button) =>
        card.right > button.left && card.left < button.right && card.bottom > button.top && card.top < button.bottom)).length;
  });
}

/** The layouts in turn and the first creature's positions in turn, each without repeats in a row. */
async function followed(page: Page) {
  const layouts = (await paintedFrames(page)).map((frame) => frame.picture);
  return { layouts, xs: await page.evaluate(() => (window as unknown as { __railRecorder: RailRecorder }).__railRecorder.xs.slice()) };
}

/** Applies a state with the debug panel already open, and leaves it open. */
async function apply(page: Page, state: ReturnType<typeof boardState>) {
  await page.getByPlaceholder("Paste GameState JSON...").fill(JSON.stringify(state));
  // Dispatched: the panel's own notices move the button about when states follow each other.
  await page.getByRole("button", { name: "Restore", exact: true }).dispatchEvent("click");
}

test("cards leaving settle on the room and card sizes a fresh load keeps, and no layout comes back", async ({ page }) => {
  test.setTimeout(420_000);
  await loadBoard(page, BOARD(24));
  await still(page, "before cards leave");
  await page.keyboard.press("Backquote");
  await recordFromNow(page);
  await apply(page, boardState(BOARD(2)));
  await page.waitForTimeout(3000);
  const left = await followed(page);
  console.log(`FLICK leave many: ${left.layouts.join(" then ")}`);
  expect.soft(left.layouts.length, "the board was seen after twenty-two cards left").toBeGreaterThan(0);
  expect.soft(left.layouts.length - new Set(left.layouts).size,
    `returns after twenty-two cards left: ${left.layouts.join(" then ")}`).toBe(0);
  const settled = await railRows(page);
  const reference = await page.context().newPage();
  try {
    await loadBoard(reference, BOARD(2));
    await reference.waitForTimeout(3000);
    const fresh = await railRows(reference);
    console.log(`FLICK leave many fresh: ${settled.paddings} ${settled.sizes.join("/")} vs ${fresh.paddings} ${fresh.sizes.join("/")}`);
    expect.soft(settled.paddings, "the room after twenty-two cards left, against a fresh load of the same board")
      .toBe(fresh.paddings);
    expect.soft(settled.sizes, "card sizes after twenty-two cards left, against a fresh load of the same board")
      .toEqual(fresh.sizes);
  } finally {
    await reference.close();
  }
  await recordFromNow(page);
  await apply(page, boardState(BOARD(3)));
  await page.waitForTimeout(3000);
  const came = await followed(page);
  console.log(`FLICK one comes: ${came.layouts.join(" then ")}, x ${came.xs.join(" ")}`);
  expect.soft(came.layouts.length - new Set(came.layouts).size, `returns: ${came.layouts.join(" then ")}`).toBe(0);
  // What moves once the board is still glides: positions between where it stood and where it ends.
  if (came.layouts.length > 1) expect.soft(came.xs.length, `positions in turn: ${came.xs.join(" ")}`).toBeGreaterThan(2);
  await page.keyboard.press("Backquote");
  await still(page, "after one came");
});

test("ten creatures arriving one after another never send the rows back, and none lies under the rail meanwhile", async ({ page }) => {
  test.setTimeout(900_000);
  await loadBoard(page, BOARD(12));
  await still(page, "before the series");
  await page.keyboard.press("Backquote");
  await recordFromNow(page);
  const covered: number[] = [];
  for (let count = 13; count <= 22; count += 1) {
    await apply(page, boardState(BOARD(count)));
    await page.evaluate(async () => {
      for (let frame = 0; frame < 2; frame += 1) await new Promise(requestAnimationFrame);
    });
    covered.push(await coveredNow(page));
  }
  await page.waitForTimeout(3000);
  const seen = await followed(page);
  console.log(`FLICK series: ${seen.layouts.join(" then ")}, under the rail ${covered.join(" ")}`);
  expect.soft(seen.layouts.length - new Set(seen.layouts).size, `returns: ${seen.layouts.join(" then ")}`).toBe(0);
  expect.soft(covered.join(), "cards under the rail after each arrival").toBe(Array(10).fill(0).join());
  await page.keyboard.press("Backquote");
  await still(page, "after the series");
});

/** The second seat attacks with its first creature and the viewer declares blockers. */
function blocking() {
  const state = boardState(BOARD(24));
  const objects = state.objects as unknown as Record<string, { id: number; owner: number; tapped: boolean; card_types: { core_types: string[] } }>;
  objects[1150].tapped = true;
  const blockers = Object.values(objects).filter((object) => object.owner === 0
    && object.card_types.core_types.includes("Creature") && (state.battlefield as number[]).includes(object.id)).map((object) => object.id);
  return {
    ...state, active_player: 1, phase: "DeclareBlockers",
    combat: {
      attackers: [{ object_id: 1150, defending_player: 0, attack_target: { type: "Player", data: 0 } }],
      blocker_assignments: {}, blocker_to_attacker: {}, blockers_declared_by: [],
      pending_blocker_declaration_events: [], damage_assignments: {},
      first_strike_done: false, damage_step_index: null, pending_damage: [], regular_damage_done: false,
    },
    waiting_for: {
      type: "DeclareBlockers", data: {
        player: 0, valid_blocker_ids: blockers, valid_block_targets: Object.fromEntries(blockers.map((id) => [id, [1150]])),
      },
    },
  } as unknown as ReturnType<typeof boardState>;
}

test("choosing a blocking creature never sends the rows back", async ({ page }) => {
  test.setTimeout(420_000);
  await loadBoard(page, BOARD(24));
  await restoreState(page, blocking());
  await still(page, "before a block");
  await recordFromNow(page);
  await page.locator('[data-testid="player-area-0"] [data-permanent-card="1050"]').click();
  await page.locator('[data-permanent-card="1150"]').click();
  await expect.soft(page.locator('[data-arrow-key="1050:1150"]'), "the block is shown").toHaveCount(1);
  await page.waitForTimeout(3000);
  const seen = await followed(page);
  console.log(`FLICK block: ${seen.layouts.join(" then ")}`);
  expect.soft(seen.layouts.length - new Set(seen.layouts).size, `returns: ${seen.layouts.join(" then ")}`).toBe(0);
  await still(page, "with a blocker assigned");
});

test("a widget moved and resized never sends the rows back", async ({ page }) => {
  test.setTimeout(600_000);
  await loadBoard(page, BOARD(24));
  await still(page, "before a widget moves");
  await page.keyboard.press("Control+Shift+L");
  await page.waitForTimeout(2000);
  const widgets = await page.evaluate(() => Array.from(document.querySelectorAll<HTMLElement>("[data-flex-zone]"), (zone) => {
    const box = zone.getBoundingClientRect();
    return {
      zone: zone.dataset.flexZone ?? "", width: Math.round(box.width), height: Math.round(box.height),
      handle: zone.querySelector(":scope > [role='slider']") !== null,
    };
  }));
  console.log(`FLICK widgets: ${JSON.stringify(widgets)}`);
  const picked = widgets.find((widget) => widget.handle && widget.zone !== "actionRail" && widget.width > 60);
  expect(picked, "a widget other than the rail can be moved and resized").toBeDefined();
  const widget = page.locator(`[data-flex-zone='${picked!.zone}']`).first();
  const handle = widget.locator(":scope > [role='slider']");
  for (const [step, grip, by] of [["moved", widget, { x: -200, y: -120 }], ["resized", handle, { x: 120, y: 120 }]] as const) {
    const before = (await widget.boundingBox())!;
    await recordFromNow(page);
    const from = (await grip.boundingBox())!;
    await drag(page, { x: from.x + from.width / 2, y: from.y + from.height / 2 }, by);
    await expect.poll(async () => {
      const now = (await widget.boundingBox())!;
      return Math.abs(now.x - before.x) + Math.abs(now.y - before.y) + Math.abs(now.width - before.width);
    }, { message: `the widget was ${step}`, timeout: 30_000 }).toBeGreaterThan(20);
    await page.waitForTimeout(3000);
    const after = (await widget.boundingBox())!;
    const seen = await followed(page);
    console.log(`FLICK widget ${picked!.zone} ${step}: ${Math.round(before.x)},${Math.round(before.y)} ${Math.round(before.width)} -> ${Math.round(after.x)},${Math.round(after.y)} ${Math.round(after.width)}; ${seen.layouts.join(" then ")}`);
    expect.soft(seen.layouts.length - new Set(seen.layouts).size, `${step}: returns: ${seen.layouts.join(" then ")}`).toBe(0);
  }
  await page.keyboard.press("Control+Shift+L");
  await still(page, "after a widget moved and grew");
});
