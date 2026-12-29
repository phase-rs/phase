// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import * as fs from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";
import { openOnlineFixture } from "./onlineGameFixture";

// The Choose Attack Target dialog is opened from the action rail, which a player can drag or resize (Flex Layout). Wherever the
// rail is, the dialog stays inside the window, scrolls inside itself, and every button can be reached.
//
// State: the shipped Load Game State UI and the real WASM adapter. Names, costs, types and stats are the printed ones; abilities and
// Oracle text are dropped (this spec asserts layout).
function contract(name: string): Record<string, unknown> {
  const value: unknown = JSON.parse(fs.readFileSync(new URL(`../../fixtures/adapter-contract/${name}`, import.meta.url), "utf8"));
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error(`${name} is not an object`);
  return Object.fromEntries(Object.entries(value));
}
const nativeDefaults = (contract("state_update.json").data as { state: Record<string, unknown> }).state;
const nativeObjectDefaults = contract("game_object.json");
const nativePlayerDefaults = (nativeDefaults.players as Record<string, unknown>[])[0];

const noAbilities = { abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [] };
const card = (name: string, core: string, generic: number, shards: string[], stats: [number, number] | null = null) => ({
  name,
  mana_cost: { type: "Cost", generic, shards },
  card_type: { supertypes: [], core_types: [core], subtypes: [] },
  power: stats ? { type: "Fixed", value: stats[0] } : null,
  toughness: stats ? { type: "Fixed", value: stats[1] } : null,
  loyalty: null, defense: null, oracle_text: null, ...noAbilities,
});
/** "No more than one creature can attack each combat." */
const arbiterStatic = {
  mode: { MaxAttackersEachCombat: { max: 1, defender: null } }, affected: null, modifications: [], condition: null,
  affected_zone: null, effect_zone: null, active_zones: [], characteristic_defining: false,
  description: "No more than one creature can attack each combat.",
};
/** "You control enchanted creature." */
const controlMagicStatic = {
  mode: "Continuous",
  affected: { type: "Typed", type_filters: ["Creature"], controller: null, properties: [{ type: "EnchantedBy" }] },
  modifications: [{ type: "ChangeController" }], condition: null, affected_zone: null, effect_zone: null, active_zones: [],
  characteristic_defining: false, description: "You control enchanted creature.",
};
const enchantCreature = { Enchant: { type: "Typed", type_filters: ["Creature"], controller: null, properties: [] } };
const database = {
  "control magic": {
    ...card("Control Magic", "Enchantment", 2, ["Blue", "Blue"]),
    card_type: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Aura"] }, keywords: [enchantCreature], static_abilities: [controlMagicStatic],
  },
  "silent arbiter": { ...card("Silent Arbiter", "Creature", 4, [], [1, 5]), static_abilities: [arbiterStatic] },
  "serra angel": card("Serra Angel", "Creature", 3, ["White", "White"], [4, 4]),
  "grizzly bears": card("Grizzly Bears", "Creature", 1, ["Green"], [2, 2]),
  "jace beleren": card("Jace Beleren", "Planeswalker", 1, ["Blue", "Blue"]),
  "liliana vess": card("Liliana Vess", "Planeswalker", 3, ["Black", "Black"]),
  "chandra nalaar": card("Chandra Nalaar", "Planeswalker", 3, ["Red", "Red"]),
  "dralnu, lich lord": card("Dralnu, Lich Lord", "Creature", 3, ["Blue", "Black"], [3, 3]),
  mountain: card("Mountain", "Land", 0, []),
  forest: card("Forest", "Land", 0, []),
  swamp: card("Swamp", "Land", 0, []),
  island: card("Island", "Land", 0, []),
  plains: card("Plains", "Land", 0, []),
};

function boardObject(key: keyof typeof database, id: number, owner: number, overrides: Record<string, unknown> = {}) {
  const { name, card_type, mana_cost, power, toughness } = database[key];
  return {
    ...nativeObjectDefaults, id, card_id: id, owner, controller: owner, zone: "Battlefield", name, base_name: name,
    card_types: card_type, base_card_types: card_type, mana_cost, base_mana_cost: mana_cost,
    power: power?.value ?? null, base_power: power?.value ?? null, toughness: toughness?.value ?? null,
    base_toughness: toughness?.value ?? null, loyalty: null, base_loyalty: null, color: [], base_color: [], keywords: [],
    base_keywords: [], abilities: [], base_abilities: [], trigger_definitions: [], base_trigger_definitions: [],
    static_definitions: [], base_static_definitions: [], replacement_definitions: [], base_replacement_definitions: [],
    counters: {}, timestamp: 1, entered_battlefield_turn: 0, ...overrides,
  };
}

/** Seat 0 declares three attackers; every opponent is a target, with `walkers` planeswalkers each. */
function attackState(seats: number, walkers: number) {
  const objects = [boardObject("serra angel", 100, 0), boardObject("grizzly bears", 101, 0), boardObject("grizzly bears", 102, 0)];
  const attackers = objects.map((object) => object.id);
  const targets: { type: string; data: number }[] = [];
  const walkerKeys = ["jace beleren", "liliana vess", "chandra nalaar"] as const;
  let nextId = 103;
  for (let seat = 1; seat < seats; seat++) {
    targets.push({ type: "Player", data: seat });
    for (let index = 0; index < walkers; index++) {
      objects.push(boardObject(walkerKeys[index], nextId, seat, { loyalty: 3, base_loyalty: 3, counters: { loyalty: 3 } }));
      targets.push({ type: "Planeswalker", data: nextId++ });
    }
  }
  return {
    ...nativeDefaults,
    rng_seed: 1, turn_number: 3, active_player: 0, phase: "DeclareAttackers",
    players: Array.from({ length: seats }, (_, id) => ({ ...nativePlayerDefaults, id, life: 40, library: [], hand: [], graveyard: [] })),
    seat_order: Array.from({ length: seats }, (_, id) => id),
    objects: Object.fromEntries(objects.map((object) => [object.id, object])),
    battlefield: objects.map((object) => object.id),
    stack: [], exile: [], command_zone: [], next_object_id: 5000, priority_player: 0, priority_passes: [],
    waiting_for: { type: "DeclareAttackers", data: { player: 0, valid_attacker_ids: attackers, valid_attack_targets: targets } },
    priority_passing_modes: { 0: "FullControl" },
  };
}

/** Where the player has put the action rail: docked, resized, or dragged. */
type Rail = "docked" | "resized" | "dragged";
const RAIL_LAYOUT = {
  docked: undefined,
  resized: { scales: { actionRail: 1.2 } },
  dragged: { widgets: { actionRail: { dx: -120, dy: -60 } } },
};

async function openPicker(page: Page, seats: number, walkers: number, rail: Rail, log: "open" | "closed" = "closed", state = attackState(seats, walkers)): Promise<Locator> {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
  await page.addInitScript(([flexLayout, log]) => {
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", animationSpeedMultiplier: 0, masterVolume: 0, sfxVolume: 0, musicVolume: 0, boardBackground: "none",
        nativeEngineEnabled: false, logPanelLastChoice: log, multiplayerSplitLayoutNudgeDismissed: true,
        priorityPassingMode: "FullControl", ...(flexLayout ? { flexLayout } : {}),
      },
    }));
  }, [RAIL_LAYOUT[rail], log] as const);
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(state));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await page.getByRole("button", { name: "Attack with All", exact: true }).click({ timeout: 30_000 });
  await page.getByRole("button", { name: "Confirm Attackers (3)", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Choose Attack Target" });
  await expect(dialog).toBeVisible();
  return dialog;
}

/** The dialog's box lies inside the window. */
async function expectOnScreen(page: Page, dialog: Locator) {
  const { width, height } = page.viewportSize()!;
  await expect.poll(async () => {
    const box = (await dialog.boundingBox())!;
    return box.x >= 0 && box.y >= 0 && box.x + box.width <= width + 0.5 && box.y + box.height <= height + 0.5;
  }).toBe(true);
}

/** A click at the button's centre lands on it. */
const hittable = (button: Locator) => button.evaluate((element) => {
  const box = element.getBoundingClientRect();
  return element.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2));
});

/** The used CSS zoom of an element (1 when `zoom` is absent/unset). */
const zoomOf = (target: Locator) => target.evaluate((element) => {
  const zoom = Number.parseFloat(getComputedStyle(element).getPropertyValue("zoom"));
  return Number.isFinite(zoom) ? zoom : 1;
});

/** Write a custom property on the board column, the same element GamePage measures. */
async function setColumnProperty(page: Page, name: string, value: string) {
  await page.locator("[data-game-board-column]").evaluate((element, [property, next]: readonly [string, string]) => {
    (element as HTMLElement).style.setProperty(property, next);
  }, [name, value] as const);
}

/** The overlay, restore tab and corner controls must read one computed scale. */
async function expectSameZoom(
  overlay: Locator,
  restore: Locator,
  corner: Locator,
  expected?: number,
) {
  await expect.poll(async () => {
    const zooms = [await zoomOf(overlay), await zoomOf(restore), await zoomOf(corner)];
    const same = Math.max(...zooms) - Math.min(...zooms) < 0.001;
    return same && (expected === undefined || zooms.every((zoom) => Math.abs(zoom - expected) < 0.001));
  }).toBe(true);
}

const SIZES: [width: number, height: number, touch: boolean][] = [
  [390, 740, true], [844, 390, true], [1024, 1366, true], [1366, 1024, true], [1440, 900, false], [2560, 1440, false],
  [568, 320, true],
];

for (const [width, height, touch] of SIZES) {
  test.describe(`${width}x${height}`, () => {
    test.use({ viewport: { width, height }, hasTouch: touch, isMobile: touch });
    for (const rail of ["docked", "resized", "dragged"] as const) {
      test(`the attack dialog stays on screen and reaches its last row with the rail ${rail}`, async ({ page }) => {
        const dialog = await openPicker(page, 4, 3, rail);
        await expectOnScreen(page, dialog);
        const rows = dialog.getByRole("button", { name: /^Attack .+ with 3 creatures$/ });
        await expect(rows).toHaveCount(12);
        const cancel = dialog.getByRole("button", { name: "Cancel", exact: true });
        await rows.last().scrollIntoViewIfNeeded();
        expect(await hittable(rows.last())).toBe(true);
        expect(await hittable(cancel)).toBe(true);
        if (touch) {
          for (const button of [rows.last(), cancel]) expect((await button.boundingBox())!.height).toBeGreaterThanOrEqual(43.5);
        }
        await expectOnScreen(page, dialog);
      });
    }
  });
}

test("Cancel returns focus to a Confirm Attackers opener its activation never focused", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const dialog = await openPicker(page, 4, 3, "docked");
  await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(dialog).toHaveCount(0);

  const confirm = page.getByRole("button", { name: "Confirm Attackers (3)", exact: true });
  await page.getByRole("button", { name: "Clear Attackers", exact: true }).focus();
  await expect(confirm).not.toBeFocused();
  // dispatchEvent fires the click without focusing the button: the same
  // unfocused activation Safari gives a pointer click.
  await confirm.dispatchEvent("click");
  const reopened = page.getByRole("dialog", { name: "Choose Attack Target" });
  await expect(reopened).toBeVisible();
  await expect(reopened).toBeFocused();

  await reopened.getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(confirm).toBeFocused();
});

test("an attack the engine refuses keeps the chosen targets", { tag: "@smoke" }, async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  // Each creature may attack, but Silent Arbiter lets only one of them, so the engine refuses all three (CR 508.1c).
  const state = attackState(4, 0);
  const arbiter = boardObject("silent arbiter", 200, 1, { static_definitions: [arbiterStatic], base_static_definitions: [arbiterStatic] });
  Object.assign(state.objects, { [arbiter.id]: arbiter });
  state.battlefield.push(arbiter.id);
  const dialog = await openPicker(page, 4, 0, "docked", "closed", state);
  await dialog.getByRole("button", { name: "Distribute", exact: true }).click();
  await dialog.getByRole("button", { name: "Even Split All", exact: true }).click();
  const declare = dialog.getByRole("button", { name: "Declare 3 Attackers", exact: true });
  await declare.click();
  await expect(page.getByText(/^That action is not /)).toBeVisible();
  await expect(dialog).toHaveCount(0);
  await page.getByRole("button", { name: "Confirm Attackers (3)", exact: true }).click();
  await expect(declare).toBeEnabled();
});

/** Makes the next sandbox action (`concede`) a concession by that seat, and records the attack that is sent. */
async function carryConcessions(page: Page) {
  // No local control concedes for another seat. The sandbox's Set Life button carries that seat's own concession to the
  // engine instead: the action, the game it lands in and everything it sends back are real.
  await page.addInitScript(() => {
    const view = window as unknown as { __concede?: number; __attacks?: unknown };
    const send = Worker.prototype.postMessage as (...args: unknown[]) => void;
    Worker.prototype.postMessage = function (this: Worker, ...args: unknown[]) {
      const command = (args[0] as { request?: { command?: { actor: number; action?: { type: string; data?: unknown } } } } | null)?.request?.command;
      const seat = view.__concede;
      if (command?.action?.type === "Debug" && seat !== undefined) {
        delete view.__concede;
        command.actor = seat;
        command.action = { type: "Concede", data: { player_id: seat } };
      }
      if (command?.action?.type === "DeclareAttackers") view.__attacks = (command.action.data as { attacks: unknown }).attacks;
      send.apply(this, args);
    } as typeof Worker.prototype.postMessage;
  });
}
/** Seat `seat` concedes. The sandbox panel is open on Set Life, and its Set Life button carries the concession. */
async function concede(page: Page, seat: number) {
  await page.evaluate((seat) => { (window as unknown as { __concede?: number }).__concede = seat; }, seat);
  await page.getByRole("button", { name: "Set Life", exact: true }).click();
}
async function openSetLife(page: Page) {
  await page.keyboard.press("Backquote");
  await page.getByRole("button", { name: "actions", exact: true }).click();
  await page.getByRole("button", { name: /^Set Life \+?$/ }).click();
  await page.getByRole("spinbutton").fill("39");
}
const sentAttacks = (page: Page) => page.evaluate(() => (window as unknown as { __attacks?: [number, unknown][] }).__attacks);

test("an open window outlives a life change, and drops only the target of an opponent who concedes", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await carryConcessions(page);
  const dialog = await openPicker(page, 4, 0, "docked", "closed");
  await dialog.getByRole("button", { name: "Distribute", exact: true }).click();
  await dialog.getByRole("button", { name: "Even Split All", exact: true }).click();
  const declare = dialog.getByRole("button", { name: "Declare 3 Attackers", exact: true });
  await expect(declare).toBeEnabled();
  const totals = dialog.getByRole("list", { name: "Attack totals" }).getByRole("listitem");
  await expect(totals).toHaveCount(3);

  await openSetLife(page);
  await page.getByRole("button", { name: "Set Life", exact: true }).click();
  await expect(page.getByText("SetLife applied", { exact: true })).toBeVisible();
  await expect(page.getByText("39", { exact: true }).first()).toBeVisible();
  await expect(declare).toBeEnabled();

  await concede(page, 2);
  await expect(dialog.getByRole("button", { name: "Assign 1 more", exact: true })).toBeDisabled();
  await expect(totals).toHaveCount(2);
  await page.keyboard.press("Backquote");

  await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
  await page.getByRole("button", { name: "Confirm Attackers (3)", exact: true }).click();
  await expect(dialog.getByRole("button", { name: "Assign 1 more", exact: true })).toBeDisabled();
  await dialog.getByRole("button", { name: /^Assign one to / }).and(page.locator(":enabled:visible")).first().click();
  await declare.click();
  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole("button", { name: /^Confirm Attackers/ })).toHaveCount(0);
  // The two attackers aimed at the opponents still in the game went where they were sent before the concession.
  const attacks = await sentAttacks(page);
  expect(attacks).toHaveLength(3);
  expect(attacks).toContainEqual([100, { type: "Player", data: 1 }]);
  expect(attacks).toContainEqual([102, { type: "Player", data: 3 }]);
});

test("a borrowed creature leaves the attack with its owner, and the others go where they were sent", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await carryConcessions(page);
  // Seat 0 controls seat 4's Grizzly Bears through Control Magic. They leave the game with their owner (CR 800.4a).
  const state = attackState(5, 0);
  const bears = boardObject("grizzly bears", 102, 4, { controller: 0, attachments: [200] });
  const aura = boardObject("control magic", 200, 0, {
    attached_to: { type: "Object", data: 102 }, keywords: [enchantCreature], base_keywords: [enchantCreature], static_definitions: [controlMagicStatic], base_static_definitions: [controlMagicStatic],
  });
  Object.assign(state.objects, { 102: bears, 200: aura });
  state.battlefield.push(aura.id);
  const dialog = await openPicker(page, 5, 0, "docked", "closed", state);
  await dialog.getByRole("button", { name: "Distribute", exact: true }).click();
  await dialog.getByRole("button", { name: "Even Split All", exact: true }).click();
  await expect(dialog.getByRole("button", { name: "Declare 3 Attackers", exact: true })).toBeEnabled();
  await openSetLife(page);
  await concede(page, 4);
  const declare = dialog.getByRole("button", { name: "Declare 2 Attackers", exact: true });
  await expect(declare).toBeEnabled();
  await page.keyboard.press("Backquote");
  await declare.click();
  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole("button", { name: /^Confirm Attackers/ })).toHaveCount(0);
  expect(await sentAttacks(page)).toEqual([[100, { type: "Player", data: 1 }], [101, { type: "Player", data: 2 }]]);
});

test("Cancel keeps the chosen targets, except those of an attacker taken out on the board", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const dialog = await openPicker(page, 4, 0, "docked");
  await dialog.getByRole("button", { name: "Distribute", exact: true }).click();
  await dialog.getByRole("button", { name: "Even Split All", exact: true }).click();
  const declare = dialog.getByRole("button", { name: "Declare 3 Attackers", exact: true });
  await expect(declare).toBeEnabled();
  await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(dialog).toHaveCount(0);

  const confirm = page.getByRole("button", { name: "Confirm Attackers (3)", exact: true });
  await confirm.click();
  await expect(declare).toBeEnabled();
  await dialog.getByRole("button", { name: "Cancel", exact: true }).click();

  const angel = page.locator('[data-permanent-card="100"]');
  await angel.click();
  await expect(page.getByRole("button", { name: "Confirm Attackers (2)", exact: true })).toBeVisible();
  await angel.click();
  await confirm.click();
  await expect(dialog.getByRole("button", { name: "Assign 1 more", exact: true })).toBeDisabled();
  await dialog.getByRole("button", { name: /^Assign one to / }).and(page.locator(":enabled:visible")).first().click();
  await declare.click();
  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole("button", { name: /^Confirm Attackers/ })).toHaveCount(0);
});

test("the attack dialog's last row and Cancel are reachable by keyboard with the rail resized", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const dialog = await openPicker(page, 4, 3, "resized");
  const rows = dialog.getByRole("button", { name: /^Attack .+ with 3 creatures$/ });
  // Opening puts focus on the dialog itself, so Tab has to walk to the rows.
  expect(await dialog.evaluate((element) => element === document.activeElement)).toBe(true);
  await page.keyboard.press("Tab");
  await expect(dialog.getByRole("button", { name: "Attack All", exact: true })).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(dialog.getByRole("button", { name: "Distribute", exact: true })).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(rows.first()).toBeFocused();
  for (let press = 0; press < 11; press++) await page.keyboard.press("Tab");
  await expect(rows.last()).toBeFocused();
  await expect(rows.last()).toBeInViewport({ ratio: 1 });
  await page.keyboard.press("Tab");
  const cancel = dialog.getByRole("button", { name: "Cancel", exact: true });
  await expect(cancel).toBeFocused();
  await expect(cancel).toBeInViewport({ ratio: 1 });
  await page.keyboard.press("Enter");
  await expect(dialog).toHaveCount(0);
  // Closing gives focus back to the button that opened the dialog.
  await expect(page.getByRole("button", { name: "Confirm Attackers (3)", exact: true })).toBeFocused();
});

test.describe("touch assignment in the narrow picker", () => {
  test.use({ viewport: { width: 390, height: 500 }, hasTouch: true, isMobile: true });

  test("a real touch pan reaches and taps an assignment stepper that starts out of view", async ({ page }) => {
    const dialog = await openPicker(page, 4, 3, "docked");
    await dialog.getByRole("button", { name: "Distribute", exact: true }).tap();
    const stack = dialog.locator("button[aria-expanded]").first();
    await expect(stack).toHaveAttribute("aria-expanded", "false");
    await stack.tap();
    await expect(stack).toHaveAttribute("aria-expanded", "true");

    const body = dialog.locator("xpath=./div/div[2]");
    const plus = dialog.getByRole("button", { name: /^Assign one to / }).last();
    // Tapping the stack header may already have scrolled the list to it, so the
    // pan is measured from wherever that left it.
    const scrolled = () => body.evaluate((element) => element.scrollTop);
    const before = await scrolled();
    // Precondition: the assignment control exists but is out of view. It is
    // reached only by real touch panning below, never by script scrolling.
    expect(await hittable(plus)).toBe(false);

    const bodyBox = (await body.boundingBox())!;
    const start = {
      x: Math.round(bodyBox.x + bodyBox.width / 2),
      y: Math.round(bodyBox.y + bodyBox.height - 12),
    };
    const cdp = await page.context().newCDPSession(page);
    try {
      for (let attempt = 0; attempt < 10 && !(await hittable(plus)); attempt++) {
        await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [start] });
        for (let step = 1; step <= 12; step++) {
          await cdp.send("Input.dispatchTouchEvent", {
            type: "touchMove",
            touchPoints: [{ x: start.x, y: start.y - step * 10 }],
          });
          await page.waitForTimeout(16);
        }
        await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
        // Let any fling settle before the next reachability check.
        await page.waitForTimeout(150);
      }
    } finally {
      await cdp.detach();
    }
    expect(await hittable(plus)).toBe(true);
    expect(await scrolled()).toBeGreaterThan(before);
    // A fling can outlast the last pan. Tapping coordinates measured while the
    // list is still moving lands on the wrong spot, so wait for it to stop.
    let last = -1;
    await expect
      .poll(async () => {
        const now = await scrolled();
        const settled = now === last;
        last = now;
        await page.waitForTimeout(100);
        return settled;
      })
      .toBe(true);
    expect(await hittable(plus)).toBe(true);

    const count = plus.locator("xpath=..").getByRole("button", { name: /^Send all to / });
    await expect(count).toHaveText("0");
    const box = (await plus.boundingBox())!;
    await page.touchscreen.tap(Math.round(box.x + box.width / 2), Math.round(box.y + box.height / 2));
    await expect(count).toHaveText("1");
  });
});

test("two players: the dialog opens over the whole window with the rail dragged", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const dialog = await openPicker(page, 2, 2, "dragged");
  await expectOnScreen(page, dialog);
  const box = (await dialog.boundingBox())!;
  expect(Math.abs(box.x + box.width / 2 - 720)).toBeLessThanOrEqual(2);
  expect(Math.abs(box.y + box.height / 2 - 450)).toBeLessThanOrEqual(2);
});

for (const [width, height] of [[375, 812], [390, 844], [812, 375], [568, 320], [1366, 1024]]) {
  test.describe(`touch ${width}x${height}`, () => {
    test.use({ viewport: { width, height }, hasTouch: true, isMobile: true });
    test("Distribute keeps its actions reachable and its controls 44px", async ({ page }) => {
      const dialog = await openPicker(page, 4, 3, "resized");
      await dialog.getByRole("button", { name: "Distribute", exact: true }).tap();
      const stack = dialog.locator("button[aria-expanded]").first();
      if (await stack.isVisible()) await stack.tap();
      await expectOnScreen(page, dialog);
      const short = await dialog.locator("button:visible").evaluateAll((buttons) =>
        buttons.filter((button) => button.getBoundingClientRect().height < 43.5).map((button) => button.textContent));
      expect(short).toEqual([]);
      for (const name of [/^Assign 3 more$/, /^Cancel$/]) {
        const button = dialog.getByRole("button", { name });
        await button.scrollIntoViewIfNeeded();
        await expect(button).toBeInViewport({ ratio: 1 });
      }
      await dialog.getByRole("button", { name: "Cancel", exact: true }).tap();
      await expect(dialog).toHaveCount(0);
    });
  });
}

for (const [width, height] of [[2560, 1440], [3840, 2160]]) {
  test(`peek moves the dialog aside and restores it on screen at ${width}x${height}`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    const dialog = await openPicker(page, 4, 3, "resized");
    await dialog.getByRole("button", { name: "Move dialog out of the way", exact: true }).click();
    const restore = page.getByRole("button", { name: "Restore dialog", exact: true });
    await expect(restore).toBeInViewport({ ratio: 1 });
    // Peeked, the dialog has slid past the board's right edge.
    expect((await dialog.boundingBox())!.x).toBeGreaterThanOrEqual(width - 40);
    const tab = (await restore.boundingBox())!;
    expect(Math.abs(tab.y + tab.height / 2 - height / 2)).toBeLessThanOrEqual(2);
    await restore.click();
    await expectOnScreen(page, dialog);
  });
}

async function joinAttackPicker(page: Page) {
  const { sockets } = await openOnlineFixture(page, attackState(4, 3), { database, playerCount: 4 });
  await page.getByRole("button", { name: "Attack with All", exact: true }).click({ timeout: 30_000 });
  await page.getByRole("button", { name: "Confirm Attackers (3)", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Choose Attack Target" });
  await expect(dialog).toBeVisible();
  expect(sockets).toHaveLength(1);
  return { sockets, dialog };
}

test("the real connection-lost banner stays above the open picker and its Return to Menu works", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const { sockets, dialog } = await joinAttackPicker(page);

  // Drop the real transport; the adapter's reconnect is answered with Error.
  await sockets[0].close();
  const returnToMenu = page.getByRole("button", { name: "Return to Menu", exact: true });
  await expect(returnToMenu).toBeVisible({ timeout: 15_000 });
  // The app must leave the picker open under the banner.
  await expect(dialog).toBeVisible();

  const hit = await returnToMenu.evaluate((element) => {
    const box = element.getBoundingClientRect();
    const top = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2);
    return top !== null && element.contains(top);
  });
  expect(hit).toBe(true);

  await returnToMenu.click();
  await page.waitForURL((url) => url.pathname === "/", { timeout: 10_000 });
});

// At 240px tall the banner leaves the board column too short for the tab below the button: it stands beside it.
for (const height of [375, 240]) {
  test(`a moved-aside picker stays clear of the Game Menu button under the connection banner, log open, 812x${height}`, async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    const { sockets } = await joinAttackPicker(page);
    await page.getByLabel("Move dialog out of the way").click();
    const menu = page.getByRole("button", { name: "Game menu", exact: true });
    await menu.click();
    await page.getByRole("button", { name: "Open Game Log", exact: true }).click();
    await page.setViewportSize({ width: 812, height });
    await sockets[0]!.close();
    await expect(page.getByRole("button", { name: "Return to Menu", exact: true })).toBeVisible({ timeout: 15_000 });
    await page.waitForTimeout(700);
    const log = page.getByRole("region", { name: "Game log panel", exact: true });
    await expect(log, "the log is still open").toBeVisible();
    const restore = page.getByLabel("Restore dialog");
    const tab = (await restore.boundingBox())!;
    const button = (await menu.boundingBox())!;
    expect(tab.x >= button.x + button.width || tab.y >= button.y + button.height,
      "the restore tab does not cover the pushed-down menu button").toBe(true);
    expect(tab.y + tab.height, "the whole tab stays on the board, above the log")
      .toBeLessThanOrEqual((await log.boundingBox())!.y + 0.5);
    await menu.click();
    await expect(page.locator(".game-menu-scroll"), "the menu button takes its own tap").toBeVisible();
    await menu.click();
    await restore.click();
    await expect(page.getByRole("dialog", { name: "Choose Attack Target" })).toBeVisible();
  });
}

function cleanupDiscardState() {
  const game = attackState(2, 0);
  const hand = Array.from({ length: 8 }, (_, i) => boardObject("mountain", 200 + i, 0, { zone: "Hand" }));
  const ids = hand.map(({ id }) => id);
  return {
    ...game,
    phase: "Cleanup",
    players: game.players.map((p) => p.id === 0 ? { ...p, hand: ids } : p),
    objects: { ...game.objects, ...Object.fromEntries(hand.map((card) => [card.id, card])) },
    waiting_for: { type: "DiscardToHandSize", data: { player: 0, count: 1, cards: ids } },
    un_actions: { enabled_players: [0], menu: [{ type: "Physical", data: "TouchFace" }] },
  };
}

test("an arriving discard prompt takes the pointer over open Log options", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const state = cleanupDiscardState();
  const { deliver } = await openOnlineFixture(page, {
    ...state, waiting_for: { type: "Priority", data: { player: 1 } },
  }, { database, playerCount: 2, preferences: { logPanelLastChoice: "open" } });
  const options = page.getByRole("button", { name: "Log options", exact: true });
  const menu = page.getByRole("dialog", { name: "Log options", exact: true });
  await options.click();
  const box = (await menu.boundingBox())!;
  const point = { x: box.x + box.width / 2, y: box.y + box.height / 2 };

  deliver(state, []);
  await expect(page.getByLabel("Move dialog out of the way")).toBeVisible();
  expect(await page.evaluate(({ x, y }) => Boolean(document.elementFromPoint(x, y)?.closest("[data-popover-menu]")), point)).toBe(false);
  await page.mouse.click(point.x, point.y);
  await expect(menu).toHaveCount(0);
  await expect(options).not.toBeFocused();
});

test("Restore aligns to the stacked log at 1100px with a 20px browser font", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await openOnlineFixture(page, cleanupDiscardState(), {
    database, playerCount: 2, preferences: { logPanelLastChoice: "open" },
  });
  await page.getByLabel("Move dialog out of the way").click();

  const cdp = await page.context().newCDPSession(page);
  await cdp.send("Page.enable");
  await cdp.send("Page.setFontSizes", { fontSizes: { standard: 20 } });
  await page.setViewportSize({ width: 1100, height: 700 });
  const log = page.getByRole("region", { name: "Game log panel", exact: true });
  const view = log.getByRole("button", { name: "Timeline", exact: true });
  const restore = page.getByLabel("Restore dialog");
  await expect(view).toBeVisible();
  await expect(restore).toHaveAttribute("data-peek-tab", "square");
  await expect.poll(async () => {
    const [tab, button] = await Promise.all([restore.boundingBox(), view.boundingBox()]);
    return tab && button ? tab.y + tab.height / 2 - button.y : null;
  }).toBeCloseTo(22, 0);
  expect(await log.evaluate((el) => getComputedStyle(el).getPropertyValue("--game-log-width").trim())).toBe("0px");

  await restore.click();
  await expect(page.getByLabel("Move dialog out of the way")).toBeVisible();
});

test.describe("short log behind a connection banner", () => {
  test.use({ hasTouch: true });
  for (const [height, top, bottom] of [[160, 0, 0], [212, 32, 21]] as const)
  test(`Un-actions and Restore keep separate touch targets under the banner at 568x${height}`, async ({ page }) => {
    await page.setViewportSize({ width: 568, height: 320 });
    const { sockets } = await openOnlineFixture(page, cleanupDiscardState(), { database, playerCount: 2 });
    await page.getByLabel("Move dialog out of the way").tap();
    await page.getByRole("button", { name: "Game menu", exact: true }).tap();
    await page.getByRole("button", { name: "Open Game Log", exact: true }).tap();
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { top, bottom } });
    await page.setViewportSize({ width: 568, height });
    await sockets[0]!.close();
    await expect(page.getByRole("button", { name: "Return to Menu", exact: true })).toBeVisible();
    await expect(page.getByRole("region", { name: "Game log panel", exact: true })).toBeVisible();
    const restore = page.getByLabel("Restore dialog");
    const launcher = page.getByRole("button", { name: "Open Un-actions menu" });
    await expect(launcher).toBeVisible();
    await expect(restore).toBeVisible();
    // The previous hit areas overlapped at this point inside the launcher.
    await page.touchscreen.tap(53, height / 2 + 15);
    await expect(page.getByRole("menu")).toBeVisible({ timeout: 3000 });
    await expect(restore).toHaveCount(1);
    await page.getByRole("button", { name: "Close Un-actions menu" }).tap();
    await expect(restore).toBeVisible();
    // The view row can scroll up into the same strip. Its buttons must
    // still take their own taps beside the fixed launcher and Restore.
    const log = page.getByRole("region", { name: "Game log panel", exact: true });
    const timeline = log.getByRole("button", { name: "Timeline", exact: true });
    const entries = log.getByRole("region", { name: "Game log", exact: true });
    expect((await entries.boundingBox())!.x, "entries and views clear the same lane, without stacking the left reservations")
      .toBeCloseTo((await timeline.boundingBox())!.x, 0);
    await log.getByRole("button", { name: "Details", exact: true }).tap();
    await expect(timeline).toHaveAttribute("aria-pressed", "false");
    await log.evaluate((panel) => { panel.scrollTop = 61; });
    const view = (await timeline.boundingBox())!;
    const y = height / 2 + 15;
    expect(view.y).toBeLessThan(y);
    expect(view.y + view.height).toBeGreaterThan(y);
    expect(view.x).toBeGreaterThanOrEqual(108);
    await page.touchscreen.tap(view.x + 12, y);
    await expect(timeline).toHaveAttribute("aria-pressed", "true");
    const box = (await restore.boundingBox())!;
    const button = (await launcher.boundingBox())!;
    expect(box.x).toBeGreaterThanOrEqual(button.x + button.width);
    expect(await restore.evaluate((el) => {
      const r = el.getBoundingClientRect();
      const owns = (x: number, y: number) => el.contains(document.elementFromPoint(x, y));
      return Array.from({ length: 44 }, (_, i) => i + 0.5).every((offset) =>
        owns(r.x + offset, r.y + 22) && owns(r.x + 22, r.y + offset));
    })).toBe(true);
    await page.touchscreen.tap(box.x + 42, box.y + 22);
    await expect(restore).toHaveCount(0);
    await expect(page.getByLabel("Move dialog out of the way")).toBeInViewport();
  });
});

function sacrificeState(extraPriorChoices = 0) {
  const p0Picks = (["mountain", "forest", "swamp", "island"] as const).map((name, index) =>
    boardObject(name, 10 + index, 0),
  );
  for (let i = 0; i < extraPriorChoices; i++) p0Picks.push(boardObject("mountain", 30 + i, 0));
  const p1Lands = (["island", "plains", "forest", "swamp"] as const).map((name, index) =>
    boardObject(name, 20 + index, 1),
  );
  const p1Picks = p1Lands.map(({ id }) => id);
  const objects = [...p0Picks, boardObject("dralnu, lich lord", 14, 0), ...p1Lands, boardObject("dralnu, lich lord", 24, 1)];
  const state = {
    ...attackState(2, 0),
    phase: "PreCombatMain",
    priority_player: 1,
    objects: Object.fromEntries(objects.map((object) => [object.id, object])),
    battlefield: objects.map(({ id }) => id),
    waiting_for: { type: "EffectZoneChoice", data: {
      player: 1, cards: [...p1Picks, 24], count: 4, source_id: 24, effect_kind: "Sacrifice", zone: "Battlefield",
      prior_choices: p0Picks.map(({ id, name }) => ({ player: 0, chosen: { id, public_name: name } })),
    } },
  };
  return { state, p0Picks, p1Picks };
}

test("long sacrifice history scrolls by wheel and keyboard without blocking choices on a short screen", async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 480 });
  const { state, p1Picks } = sacrificeState(24);
  await openOnlineFixture(page, state, { database, playerCount: 2, yourPlayer: 1 });
  const prompt = page.getByRole("dialog", { name: "Sacrifice 4 permanents" });
  const history = prompt.getByRole("region", { name: "Previous choices" });
  const rows = history.getByRole("listitem");
  await expect(rows).toHaveCount(28);
  await expect(rows.last()).not.toBeInViewport();
  await history.hover();
  await page.mouse.wheel(0, 1000);
  await expect(rows.last()).toBeInViewport({ ratio: 1 });
  expect(await hittable(rows.last())).toBe(true);
  await history.press("Home");
  await expect(rows.first()).toBeInViewport({ ratio: 1 });

  for (const id of p1Picks) await page.locator(`[data-permanent-card="${id}"]`).click();
  const confirm = prompt.getByRole("button", { name: "Sacrifice (4/4)" });
  await expect(confirm).toBeInViewport({ ratio: 1 });
  await confirm.click();
});

test("the battlefield sacrifice prompt preserves four prior choices across a WebSocket reconnect", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const { state, p0Picks, p1Picks } = sacrificeState();
  const { sockets, actions } = await openOnlineFixture(page, state, {
    database, playerCount: 2,
    yourPlayer: 1,
    resume: true,
    afterSelectCards: { ...state, priority_player: 0, waiting_for: { type: "Priority", data: { player: 0 } } },
  });
  const prompt = page.getByRole("dialog", { name: "Sacrifice 4 permanents" });
  const rows = prompt.getByRole("list", { name: "Previous choices" }).getByRole("listitem");
  const expected = [
    "Seat 1 — Mountain · Object #10",
    "Seat 1 — Forest · Object #11",
    "Seat 1 — Swamp · Object #12",
    "Seat 1 — Island · Object #13",
  ];
  const permanent = (id: number) => page.locator(`[data-permanent-card="${id}"]`);
  await expect(rows).toHaveText(expected);
  await permanent(p1Picks[0]).click();
  await expect(prompt.getByRole("button", { name: "Sacrifice (1/4)" })).toBeDisabled();
  expect(sockets).toHaveLength(1);

  await sockets[0].close();
  const reconnecting = page.getByText(/^Reconnecting… \(attempt/);
  await expect(reconnecting).toBeVisible();
  await expect.poll(() => sockets.length).toBe(2);
  await expect(reconnecting).toBeHidden();
  // The replacement snapshot clears the half-entered selection but carries the public rows.
  await expect(prompt.getByRole("button", { name: "Sacrifice (0/4)" })).toBeDisabled();
  await expect(rows).toHaveText(expected);
  for (const { id } of p0Picks) await expect(permanent(id)).toBeVisible();
  for (const id of p1Picks) await permanent(id).click();
  await prompt.getByRole("button", { name: "Sacrifice (4/4)" }).click();
  await expect.poll(() => actions.filter(({ action }) => action.type === "SelectCards")
    .map(({ socket, action }) => ({ connection: sockets.indexOf(socket), action }))).toEqual([
    { connection: 1, action: { type: "SelectCards", data: { cards: p1Picks } } },
  ]);
  await expect(prompt).toBeHidden();
});

for (const rail of ["docked", "dragged"] as const) {
  test(`the picker overlay covers ordinary rail controls with the rail ${rail}`, async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await openPicker(page, 4, 3, rail);
    const button = page.getByRole("button", { name: "Clear Attackers", exact: true });
    const box = (await button.boundingBox())!;
    const hit = await page.evaluate(({ x, y }) => {
      const top = document.elementFromPoint(x, y);
      const overlay = document.querySelector('[role="dialog"]')?.parentElement ?? null;
      const railButton = Array.from(document.querySelectorAll("button"))
        .find((candidate) => candidate.textContent?.trim() === "Clear Attackers") ?? null;
      // The overlay is appended after the rail, so paint order alone would
      // cover it; its layer has to be the higher one too. DraggableWidget's
      // own node sits `relative` with no z-index directly inside the rail's
      // `absolute z-[34]` dock - climb past any positioned ancestor whose
      // z-index does not resolve to a number (no stacking context of its
      // own to compare), not just past `static` ones, or this stops one
      // level too early with "auto"/NaN and the comparison is always false.
      let rail = railButton?.parentElement ?? null;
      while (rail && Number.isNaN(Number(getComputedStyle(rail).zIndex))) rail = rail.parentElement;
      return {
        overPicker: top !== null && overlay !== null && overlay.contains(top),
        overRailButton: top !== null && railButton !== null && railButton.contains(top),
        layeredAboveRail: overlay !== null && rail !== null
          && Number(getComputedStyle(overlay).zIndex) > Number(getComputedStyle(rail).zIndex),
      };
    }, { x: box.x + box.width / 2, y: box.y + box.height / 2 });
    expect(hit).toEqual({ overPicker: true, overRailButton: false, layeredAboveRail: true });
  });
}

test("one corner scale drives the overlay, the restore tab and the corner controls", async ({ page }) => {
  await page.setViewportSize({ width: 3840, height: 2160 });
  const dialog = await openPicker(page, 4, 3, "docked");
  await dialog.getByRole("button", { name: "Move dialog out of the way", exact: true }).click();
  const restore = page.getByRole("button", { name: "Restore dialog", exact: true });
  await expect(restore).toBeVisible();
  const overlay = dialog.locator("xpath=..");
  const corner = page.locator("[data-corner-controls]");

  const screenScale = await page.evaluate(() =>
    Number.parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--screen-scale")) || 1);
  expect(screenScale).toBeGreaterThan(1);
  await expectSameZoom(overlay, restore, corner, 1 + (screenScale - 1) * 0.6);

  // All three consumers must read the shared --corner-zoom, not a private copy.
  await setColumnProperty(page, "--corner-zoom", "1.07");
  await expectSameZoom(overlay, restore, corner, 1.07);
});

test("the corner scale follows resize and an overflowing dialog keeps the 85% height cap", async ({ page }) => {
  await page.setViewportSize({ width: 2560, height: 1440 });
  const height = await page.evaluate(() => innerHeight);
  const dialog = await openPicker(page, 6, 3, "docked");
  const body = dialog.locator("xpath=./div/div[2]");
  const card = dialog.locator("xpath=./div");

  const screenScale = await page.evaluate(() =>
    Number.parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--screen-scale")) || 1);
  expect(screenScale).toBeGreaterThan(1);
  await expect.poll(() => body.evaluate((element) => element.scrollHeight > element.clientHeight + 1)).toBe(true);
  // Without a scale above 1 the height check would pass with no division at all.
  expect(await zoomOf(dialog.locator("xpath=.."))).toBeGreaterThan(1);
  const capped = (await card.boundingBox())!.height;
  expect(capped).toBeLessThanOrEqual(0.85 * height + 0.5);
  expect(capped).toBeGreaterThan(0.85 * height - 1);

  await dialog.getByRole("button", { name: "Move dialog out of the way", exact: true }).click();
  await expect(page.getByRole("button", { name: "Restore dialog", exact: true })).toBeVisible();

  // Read in the same task as the write, before an observer can intervene.
  // The input to --corner-zoom is --corner-scale, not a rail fit limit.
  const immediate = await page.locator("[data-game-board-column]").evaluate((column: HTMLElement) => {
    const consumers = [
      document.querySelector('[role="dialog"]')!.parentElement!,
      document.querySelector('[aria-label="Restore dialog"]')!,
      document.querySelector("[data-corner-controls]")!,
    ];
    column.style.setProperty("--corner-scale", "1.05");
    const zooms = consumers.map((node) => Number(getComputedStyle(node).zoom));
    column.style.removeProperty("--corner-scale");
    return zooms;
  });
  expect(immediate).toEqual([1.05, 1.05, 1.05]);

  // Widget fit limits the rail's transform, not the shared chrome zoom.
  // Resize the real viewport to 13/12 of reference size: 1 + 0.6/12 = 1.05.
  await page.setViewportSize({ width: 2080, height: 1170 });
  await expectSameZoom(
    dialog.locator("xpath=.."),
    page.getByRole("button", { name: "Restore dialog", exact: true }),
    page.locator("[data-corner-controls]"),
    1.05,
  );
  expect((await card.boundingBox())!.height).toBeCloseTo(0.85 * 1170, 0);
});

test("with the game log docked, the dialog is centred in the play area beside it", async ({ page }) => {
  await page.setViewportSize({ width: 1366, height: 1024 });
  const dialog = await openPicker(page, 4, 3, "resized", "open");
  const board = (await page.locator("[data-game-board-column]").boundingBox())!;
  expect(board.width).toBeLessThan(1366);
  await expect.poll(async () => {
    const box = (await dialog.boundingBox())!;
    return Math.abs(box.x + box.width / 2 - (board.x + board.width / 2));
  }).toBeLessThanOrEqual(2);
});
