// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";
import type { GameObject, PlayerId, Zone } from "../src/adapter/types.ts";
import { gameObjectFactory } from "../src/test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../src/test/factories/gameStateFactory.ts";

// CR 509.1a: declaring a blocker assigns it to an attacker. During declare
// blockers a mouse drag from a creature that can block onto an attacker stages
// that same pair a click on the blocker and then the attacker stages, and a
// release anywhere else stages nothing. Driven with real mouse input against
// the real WASM adapter through the shipped Load Game State UI.
function readContract(name: string): Record<string, unknown> {
  const value: unknown = JSON.parse(readFileSync(new URL(`../../fixtures/adapter-contract/${name}`, import.meta.url), "utf8"));
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error(`${name} is not an object`);
  return Object.fromEntries(Object.entries(value));
}
const envelope = readContract("state_update.json");
const nativeDefaults = (() => {
  const data = envelope.data;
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
interface PrintedCard {
  name: string;
  mana_cost: GameObject["mana_cost"];
  card_type: GameObject["card_types"];
  power: number | null;
  toughness: number | null;
  oracle_text: string | null;
}
const printed = (
  name: string, generic: number, shards: string[], core: string, subtypes: string[],
  power: number | null, toughness: number | null, oracle_text: string | null,
): PrintedCard => ({
  name, mana_cost: { type: "Cost", generic, shards }, card_type: { supertypes: [], core_types: [core], subtypes },
  power, toughness, oracle_text,
});
const cards = {
  "grizzly bears": printed("Grizzly Bears", 1, ["Green"], "Creature", ["Bear"], 2, 2, null),
  "savannah lions": printed("Savannah Lions", 0, ["White"], "Creature", ["Cat"], 2, 1, null),
  "banisher priest": printed("Banisher Priest", 1, ["White", "White"], "Creature", ["Human", "Cleric"], 2, 2,
    "When Banisher Priest enters, exile target creature an opponent controls until this creature leaves the battlefield."),
  "bonesplitter": printed("Bonesplitter", 1, [], "Artifact", ["Equipment"], null, null, "Equipped creature gets +2/+0.\nEquip {1}"),
};
type Key = keyof typeof cards;
const value = (number: number | null) => (number === null ? null : { type: "Fixed", value: number });
const database = Object.fromEntries(Object.entries(cards).map(([key, card]) =>
  [key, { ...card, ...noAbilities, power: value(card.power), toughness: value(card.toughness), loyalty: null, defense: null }]));

const BEARS = 101;
const LIONS = 200;
// `extras` makes the blocker a Banisher Priest that exiled an opponent's Grizzly Bears, whose ghost peeks out from behind it, with
// a Bonesplitter attached, whose edge peeks out beside it. A press can start on either.
const EXILED = 500;
const PEEK = 600;

function boardObject(key: Key, id: number, owner: PlayerId, zone: Zone, overrides: Partial<GameObject> = {}) {
  const card = cards[key];
  return {
    ...nativeObjectDefaults,
    ...gameObjectFactory.ownedBy(owner).withId(id).named(card.name).params({
      zone, card_types: card.card_type, mana_cost: card.mana_cost, power: card.power, toughness: card.toughness,
      ...overrides,
    }).build(),
    // The engine's printed values, which the client's type does not carry.
    base_name: card.name, base_card_types: card.card_type, base_mana_cost: card.mana_cost,
    base_power: card.power, base_toughness: card.toughness,
  };
}

// `crowd` (and `theirs`, for the attacker's side) adds that many more of the blocker's creature, each with its own counters so that none piles with another: then
// they do not fit their side and the board offers the creatures drawer.
function blockState(seats: number, extras = false, crowd = 0, theirs = 0) {
  const blocker: Key = extras ? "banisher priest" : "grizzly bears";
  const objects = [
    boardObject(blocker, BEARS, 0, "Battlefield", extras ? { attachments: [PEEK] } : {}),
    boardObject("savannah lions", LIONS, 1, "Battlefield", { tapped: true }),
  ];
  // Every other seat holds one untapped creature that is not in combat, so the 4-seat board is a real one.
  for (let seat = 2; seat < seats; seat++) objects.push(boardObject("grizzly bears", 300 + seat, seat, "Battlefield"));
  for (let n = 1; n <= crowd; n++) {
    objects.push(boardObject("grizzly bears", 700 + n, 0, "Battlefield", { counters: { P1P1: n }, power: 2 + n, toughness: 2 + n }));
  }
  for (let n = 1; n <= theirs; n++) {
    objects.push(boardObject("grizzly bears", 900 + n, 1, "Battlefield", { counters: { P1P1: n }, power: 2 + n, toughness: 2 + n }));
  }
  if (extras) {
    objects.push(boardObject("bonesplitter", PEEK, 0, "Battlefield", { attached_to: { type: "Object", data: BEARS } }));
    objects.push(boardObject("grizzly bears", EXILED, 1, "Exile"));
  }
  const state = gameStateFactory
    .withPlayers(...Array.from({ length: seats }, (_, id) => ({ ...nativePlayerDefaults, id, library: [], hand: [], graveyard: [] })))
    .withObjects(...objects)
    .params({ turn_number: 3, active_player: 1, priority_player: 0, phase: "DeclareBlockers" })
    .declareBlockers({
      player: 0, valid_blocker_ids: [BEARS], valid_block_targets: { [BEARS]: [LIONS] },
      block_capacities: { [BEARS]: 1 }, block_draft_rooms: { [BEARS]: [1] },
    })
    .build();
  return {
    ...nativeDefaults,
    ...state,
    rng_seed: 1,
    exile: extras ? [EXILED] : [],
    exile_links: extras ? [{ exiled_id: EXILED, source_id: BEARS, kind: { UntilSourceLeaves: { return_zone: "Battlefield" } } }] : [],
    priority_passing_modes: { 0: "FullControl" },
    combat: {
      attackers: [{ object_id: LIONS, defending_player: 0, attack_target: { type: "Player", data: 0 }, band_id: null }],
      blocker_assignments: {}, blocker_to_attacker: {}, blockers_declared_by: [], pending_blocker_declaration_events: [],
      damage_assignments: {}, first_strike_done: false, damage_step_index: null, pending_damage: [], regular_damage_done: false,
    },
  };
}

// What the real engine commits, read at the worker boundary: every `BlockersDeclared` event it emits (the pairs it
// accepted). Nothing the UI draws stands in for it.
interface EngineSpy { blocks: number[][][] }
const spy = (page: Page): Promise<EngineSpy> => page.evaluate(() => Reflect.get(window, "__engineSpy"));
const committedBlocks = async (page: Page) => (await spy(page)).blocks;
const sortedPairs = (pairs: number[][]) => pairs.map(([blocker, attacker]) => [blocker, attacker]).sort((a, b) => a[0] - b[0] || a[1] - b[1]);

async function loadPrompt(page: Page, seats: number, extras = false, crowd = 0, theirs = 0) {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.addInitScript(() => {
    const seen: { blocks: number[][][] } = { blocks: [] };
    Object.assign(window, { __engineSpy: seen });
    const isPair = (pair: unknown): pair is number[] => Array.isArray(pair) && pair.length === 2 && pair.every((id) => typeof id === "number");
    // An event is read only from the `events` list of a worker result's outcome; one of the wrong shape is recorded as a pair no
    // test expects.
    const record = (event: unknown) => {
      if (!event || typeof event !== "object" || !("type" in event) || event.type !== "BlockersDeclared") return;
      const data: unknown = "data" in event ? event.data : null;
      const pairs: unknown = data && typeof data === "object" && "assignments" in data ? data.assignments : null;
      seen.blocks.push(Array.isArray(pairs) && pairs.every(isPair) ? pairs : [[-1, -1]]);
    };
    const read = (message: unknown) => {
      if (!message || typeof message !== "object" || !("type" in message) || message.type !== "result") return;
      const events = ["data", "outcome", "result", "events"].reduce<unknown>(
        (value, key) => (value && typeof value === "object" ? Reflect.get(value, key) : undefined),
        message,
      );
      if (Array.isArray(events)) events.forEach(record);
    };
    window.Worker = class extends window.Worker {
      constructor(url: string | URL, options?: WorkerOptions) {
        super(url, options);
        this.addEventListener("message", (event: MessageEvent) => read(event.data));
      }
    };
  });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  // Every card has an image (a blank one), so the full card face is drawn as it is with art.
  const imaged = Object.fromEntries(Object.entries(database).map(([key, { name }], index) => [key, {
    oracle_id: `00000000-0000-4000-8000-${String(index).padStart(12, "0")}`, name, mana_cost: "", cmc: 0, type_line: "", face_names: [key], colors: [], color_identity: [], keywords: [],
    faces: [{ normal: `https://cards.scryfall.io/normal/front/0/0/${index}.jpg` }],
  }]));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: imaged }));
  await page.route("https://cards.scryfall.io/**", (route) => route.fulfill({ contentType: "image/svg+xml", body: '<svg xmlns="http://www.w3.org/2000/svg" width="488" height="680"><rect width="488" height="680" fill="#345"/></svg>' }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
  await page.addInitScript(() => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", cardSize: "medium", multiplayerBoardLayout: "focused", multiplayerSplitLayoutNudgeDismissed: true,
        animationSpeedMultiplier: 0, masterVolume: 0, sfxVolume: 0, musicVolume: 0,
        battlefieldCardDisplay: "full_card", tapRotation: "mtga", logPanelLastChoice: "closed",
        cardPreviewMode: "shift", boardBackground: "none", nativeEngineEnabled: false, priorityPassingMode: "FullControl",
      },
    }));
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(blockState(seats, extras, crowd, theirs)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
}

const card = (page: Page, id: number) => page.locator(`[data-permanent-card="${id}"]`).first();
const confirm = (page: Page, count: number) => page.getByRole("button", { name: `Confirm Blockers (${count})`, exact: true });
const pickPrompt = (page: Page) => page.getByText("Select the attacker this blocker should defend against", { exact: true });
const click = async (page: Page, id: number) => { await card(page, id).click(); };

async function centreOf(page: Page, id: number) {
  const box = await card(page, id).boundingBox();
  if (!box) throw new Error(`card ${id} is not painted`);
  return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
}

async function drag(page: Page, blockerId: number, attackerId: number) {
  const from = await centreOf(page, blockerId);
  const to = await centreOf(page, attackerId);
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  await page.mouse.move(to.x, to.y, { steps: 12 });
  await page.mouse.up();
}

const VIEWPORT = { width: 1920, height: 1080 };
const expectedDeclaration = [sortedPairs([[BEARS, LIONS]])];

for (const seats of [2, 4]) {
  test(`desktop 1920x1080, ${seats} seats: a real mouse drag commits the same BlockersDeclared as two clicks`, async ({ page, browser }, testInfo) => {
    await page.setViewportSize(VIEWPORT);
    await loadPrompt(page, seats);
    await expect(page.getByRole("button", { name: "Block with None", exact: true })).toBeVisible();
    expect(await committedBlocks(page)).toEqual([]);

    await drag(page, BEARS, LIONS);
    await expect(confirm(page, 1)).toBeVisible();
    // Releasing put the blocker down: the pick prompt is gone.
    await expect(pickPrompt(page)).toHaveCount(0);
    await confirm(page, 1).click();
    await expect.poll(async () => (await committedBlocks(page)).map(sortedPairs)).toEqual(expectedDeclaration);
    const byDrag = (await committedBlocks(page)).map(sortedPairs);

    const fresh = await browser.newContext({
      baseURL: testInfo.project.use.baseURL,
      serviceWorkers: "block",
      viewport: VIEWPORT,
    });
    try {
      const clicked = await fresh.newPage();
      await loadPrompt(clicked, seats);
      await expect(clicked.getByRole("button", { name: "Block with None", exact: true })).toBeVisible();
      await click(clicked, BEARS);
      await click(clicked, LIONS);
      await expect(confirm(clicked, 1)).toBeVisible();
      await confirm(clicked, 1).click();
      await expect.poll(async () => (await committedBlocks(clicked)).map(sortedPairs)).toEqual(expectedDeclaration);
      expect(byDrag).toEqual((await committedBlocks(clicked)).map(sortedPairs));
    } finally {
      await fresh.close();
    }
  });

  test(`desktop 1920x1080, ${seats} seats: releasing a drag on the empty board stages nothing`, async ({ page }) => {
    await page.setViewportSize(VIEWPORT);
    await loadPrompt(page, seats);
    await expect(page.getByRole("button", { name: "Block with None", exact: true })).toBeVisible();

    const from = await centreOf(page, BEARS);
    await page.mouse.move(from.x, from.y);
    await page.mouse.down();
    await page.mouse.move(40, Math.round(VIEWPORT.height / 2), { steps: 12 });
    await expect(pickPrompt(page)).toBeVisible();
    await page.mouse.up();

    await expect(page.getByRole("button", { name: /^Confirm Blockers/ })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Block with None", exact: true })).toBeVisible();
    await expect(pickPrompt(page)).toHaveCount(0);
    expect(await committedBlocks(page)).toEqual([]);
  });

  test(`desktop 1920x1080, ${seats} seats: the real click after a lost pointer capture does not reach the card`, async ({ page }) => {
    await page.setViewportSize(VIEWPORT);
    await loadPrompt(page, seats);
    await expect(page.getByRole("button", { name: "Block with None", exact: true })).toBeVisible();

    const from = await centreOf(page, BEARS);
    const to = await centreOf(page, LIONS);
    await page.mouse.move(from.x, from.y);
    await page.mouse.down();
    await page.mouse.move(to.x, to.y, { steps: 12 });
    await expect(pickPrompt(page)).toBeVisible();
    // The card gives up the mouse's capture (pointer id 1); the next move delivers lostpointercapture.
    await card(page, BEARS).evaluate((element) => element.releasePointerCapture(1));
    await page.mouse.move(from.x, from.y, { steps: 12 });
    await expect(pickPrompt(page)).toHaveCount(0);
    // Released over the source card, so the browser sends it a real click. The record listens first, at the window.
    await page.evaluate(() => {
      const seen: { pointerId: unknown; trusted: boolean; onBlocker: boolean; event: Event }[] = [];
      Object.assign(window, { __clicks: seen });
      window.addEventListener("click", (event) => seen.push({
        pointerId: Reflect.get(event, "pointerId"), trusted: event.isTrusted,
        onBlocker: event.target instanceof Element && event.target.closest('[data-permanent-card="101"]') !== null, event,
      }), true);
    });
    await page.mouse.up();
    // The drag's own mouse (pointer id 1) clicked the blocker: the card used that click up and picked nothing.
    expect(await page.evaluate(() => {
      const seen: { pointerId: unknown; trusted: boolean; onBlocker: boolean }[] = Reflect.get(window, "__clicks");
      return seen.map(({ pointerId, trusted, onBlocker }) => ({ pointerId, trusted, onBlocker }));
    })).toEqual([{ pointerId: 1, trusted: true, onBlocker: true }]);
    await expect(pickPrompt(page)).toHaveCount(0);

    // The next ordinary click works.
    await click(page, BEARS);
    await expect(pickPrompt(page)).toBeVisible();
  });
}

// A point where `part` shows from behind its host, or beside it.
async function showingPoint(part: Locator) {
  await expect(part).toBeVisible();
  const point = await part.evaluate((element) => {
    const box = element.getBoundingClientRect();
    for (let y = box.top + 2; y < box.bottom; y += 4) {
      for (let x = box.left + 2; x < box.right; x += 4) {
        if (element.contains(document.elementFromPoint(x, y))) return { x, y };
      }
    }
    return null;
  });
  if (!point) throw new Error("no part of it is on screen");
  return point;
}

async function dragFrom(page: Page, from: { x: number; y: number }, attackerId: number) {
  const to = await centreOf(page, attackerId);
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  await page.mouse.move(to.x, to.y, { steps: 12 });
  await page.mouse.up();
}

const noBlockStaged = (page: Page) => expect(page.getByRole("button", { name: /^Confirm Blockers/ })).toHaveCount(0);

test("desktop 1920x1080: a drag from the exiled card's ghost does not drag its host", async ({ page }) => {
  await page.setViewportSize(VIEWPORT);
  await loadPrompt(page, 2, true);
  await dragFrom(page, await showingPoint(card(page, BEARS).locator("[data-exile-ghost]")), LIONS);
  await noBlockStaged(page);
  // The press still ends in a click on the host, as it does without a drag: the blocker is picked.
  await expect(pickPrompt(page)).toBeVisible();

  // The host's own face still drags.
  await drag(page, BEARS, LIONS);
  await expect(confirm(page, 1)).toBeVisible();
});

test("desktop 1920x1080: a drag from the attached card's edge does not drag its host", async ({ page }) => {
  await page.setViewportSize(VIEWPORT);
  await loadPrompt(page, 2, true);
  await dragFrom(page, await showingPoint(card(page, PEEK)), LIONS);
  await noBlockStaged(page);
  await expect(pickPrompt(page)).toHaveCount(0);

  await drag(page, BEARS, LIONS);
  await expect(confirm(page, 1)).toBeVisible();
});

// A button pressed or lifted while another is held reaches the page as a move, so the browser itself decides what the
// drag sees in each order. The raw input events carry the held buttons as a real mouse reports them; Playwright's own
// mouse makes Chromium drop pointer capture when any button lifts, on a bare page too. A drag is read from its arrow:
// a left lift on the spot is also an ordinary click, which picks the blocker without any drag.
async function chordStart(page: Page) {
  await page.setViewportSize(VIEWPORT);
  await loadPrompt(page, 2);
  const from = await centreOf(page, BEARS);
  const to = await centreOf(page, LIONS);
  const cdp = await page.context().newCDPSession(page);
  let at = from;
  let held = 0;
  const bit = { left: 1, right: 2 };
  const send = (type: "mouseMoved" | "mousePressed" | "mouseReleased", button: "left" | "right" | "none") =>
    cdp.send("Input.dispatchMouseEvent", { type, x: at.x, y: at.y, button, buttons: held, clickCount: type === "mouseMoved" ? 0 : 1 });
  const mouse = {
    async move(point: { x: number; y: number }) {
      const start = at;
      for (let step = 1; step <= 6; step++) {
        at = { x: start.x + ((point.x - start.x) * step) / 6, y: start.y + ((point.y - start.y) * step) / 6 };
        await send("mouseMoved", held & 1 ? "left" : held & 2 ? "right" : "none");
      }
    },
    async down(button: "left" | "right") { held |= bit[button]; await send("mousePressed", button); },
    async up(button: "left" | "right") { held &= ~bit[button]; await send("mouseReleased", button); },
  };
  await send("mouseMoved", "none");
  await mouse.down("left");
  return { mouse, to, mid: { x: (from.x + to.x) / 2, y: (from.y + to.y) / 2 } };
}
const aim = (page: Page, held: boolean) => expect(page.locator("body > svg line[stroke-width='6']")).toHaveCount(held ? 1 : 0);

test("desktop 1920x1080: the right button pressed during the drag, then the left lifted, stages nothing", async ({ page }) => {
  const { mouse, to, mid } = await chordStart(page);
  await mouse.move(mid);
  await aim(page, true);
  await mouse.down("right");
  await mouse.move(to);
  await aim(page, true);
  // The chorded lift sends the captured blocker a real click. The record listens first, at the window.
  await page.evaluate(() => {
    const seen: object[] = [];
    Object.assign(window, { __clicks: seen });
    window.addEventListener("click", (event) => seen.push({
      pointerId: Reflect.get(event, "pointerId"), pointerType: Reflect.get(event, "pointerType"),
      button: event.button, buttons: event.buttons, detail: event.detail, trusted: event.isTrusted,
      onBlocker: event.target instanceof Element && event.target.closest('[data-permanent-card="101"]') !== null,
    }), true);
  });
  await mouse.up("left");
  expect(await page.evaluate(() => Reflect.get(window, "__clicks"))).toEqual(
    [{ pointerId: 1, pointerType: "mouse", button: 0, buttons: 2, detail: 1, trusted: true, onBlocker: true }],
  );
  await aim(page, false);
  await mouse.up("right");
  await noBlockStaged(page);
  // The card used that click up and picked nothing; the next ordinary click picks it.
  await expect(pickPrompt(page)).toHaveCount(0);
  await click(page, BEARS);
  await expect(pickPrompt(page)).toBeVisible();
});

test("desktop 1920x1080: the left button lifted under the right one before any drag stages nothing", async ({ page }) => {
  const { mouse, to } = await chordStart(page);
  await mouse.down("right");
  await mouse.up("left");
  // The lift on the spot is an ordinary click, as without any drag: it picks the blocker.
  await expect(pickPrompt(page)).toBeVisible();
  await mouse.move(to);
  await aim(page, false);
  await mouse.up("right");
  await noBlockStaged(page);
});

test("desktop 1920x1080: the left button pressed again under the right one does not revive the press", async ({ page }) => {
  const { mouse, to } = await chordStart(page);
  await mouse.down("right");
  await mouse.up("left");
  await expect(pickPrompt(page)).toBeVisible();
  await mouse.down("left");
  await mouse.move(to);
  await aim(page, false);
  await mouse.up("left");
  await mouse.up("right");
  await noBlockStaged(page);
});

test("desktop 1920x1080: the right button released first leaves the drag to the left one", async ({ page }) => {
  const { mouse, to, mid } = await chordStart(page);
  await mouse.move(mid);
  await mouse.down("right");
  await mouse.up("right");
  await aim(page, true);
  await mouse.move(to);
  await mouse.up("left");
  await expect(confirm(page, 1)).toBeVisible();
});

test("desktop 1280x720: a card in the creatures drawer is clicked, not dragged", async ({ page }) => {
  // So many creatures that no card size fits their side: the row scrolls and offers the drawer.
  await page.setViewportSize({ width: 1280, height: 720 });
  await loadPrompt(page, 2, false, 120);
  const drawer = page.locator("[data-battlefield-drawer]");
  const open = () => page.getByTestId("player-area-0").getByRole("button", { name: /^Open creatures drawer/ }).click();
  const press = async () => {
    const blocker = drawer.locator(`[data-permanent-card="${BEARS}"]`);
    // Hovering waits until the card stands still and takes the pointer: the drawer lays out its cards as it opens.
    await blocker.hover();
    const box = await blocker.boundingBox();
    if (!box) throw new Error("the blocker is not painted in the drawer");
    await page.mouse.down();
    await page.mouse.move(box.x + box.width / 2, Math.max(5, box.y - 200), { steps: 12 });
  };

  await open();
  await press();
  // A drag would have picked the blocker and drawn its arrow by now.
  await expect(pickPrompt(page)).toHaveCount(0);
  await aim(page, false);
  await page.mouse.up();
  // The press still ends in a click on its card, as it does without a drag: the blocker is picked.
  await expect(pickPrompt(page)).toBeVisible();
  await noBlockStaged(page);

  await press();
  await page.keyboard.press("Escape");
  await expect(drawer).toHaveCount(0);
  await page.mouse.up();
  await noBlockStaged(page);
});

test("desktop 800x650: the attacker's row scrolled under a still pointer greys the arrow before the release", async ({ page }) => {
  await page.setViewportSize({ width: 800, height: 650 });
  // Twelve creatures on the attacker's side: one row of them does not fit, and it scrolls.
  await loadPrompt(page, 2, false, 0, 11);
  const lions = card(page, LIONS);
  await lions.scrollIntoViewIfNeeded();
  // How far the row can still scroll either way.
  const room = await lions.evaluate((element) => {
    let row = element.parentElement;
    while (row && !(row.scrollHeight > row.clientHeight + 1 && getComputedStyle(row).overflowY === "auto")) row = row.parentElement;
    if (!row) return null;
    row.setAttribute("data-scrolled-row", "");
    return { down: row.scrollHeight - row.clientHeight - row.scrollTop, up: row.scrollTop };
  });
  if (!room) throw new Error("the attacker's row does not scroll");
  const by = room.down >= room.up ? room.down : -room.up;
  const box = await lions.boundingBox();
  const from = await centreOf(page, BEARS);
  if (!box) throw new Error("the attacker is not painted");
  // At the edge the card leaves first.
  const at = { x: box.x + box.width / 2, y: by > 0 ? box.y + box.height - 4 : box.y + 4 };
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  await page.mouse.move(at.x, at.y, { steps: 12 });
  const line = page.locator("body > svg line[stroke-width='6']");
  await expect(line).toHaveAttribute("stroke", "#38bdf8");

  await page.locator("[data-scrolled-row]").evaluate((row, top) => row.scrollBy({ top, behavior: "instant" }), by);
  expect(await lions.evaluate((element, point) => element.contains(document.elementFromPoint(point.x, point.y)), at)).toBe(false);
  await expect(line).toHaveAttribute("stroke", "#e2e8f0");
  await page.mouse.up();
  await noBlockStaged(page);
});
