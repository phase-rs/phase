// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";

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

const noAbilities = { abilities: [], triggers: [], static_abilities: [] as unknown[], replacements: [], keywords: [] };
const creature = (name: string, generic: number, shards: string[], subtypes: string[], power: number, toughness: number, oracle_text: string | null) => ({
  name, mana_cost: { type: "Cost", generic, shards }, card_type: { supertypes: [], core_types: ["Creature"], subtypes },
  power: { type: "Fixed", value: power }, toughness: { type: "Fixed", value: toughness }, loyalty: null, defense: null, oracle_text,
  ...noAbilities,
});
const database = {
  "grizzly bears": creature("Grizzly Bears", 1, ["Green"], ["Bear"], 2, 2, null),
  "savannah lions": creature("Savannah Lions", 0, ["White"], ["Cat"], 2, 1, null),
  "bonesplitter": { ...creature("Bonesplitter", 1, [], ["Equipment"], 0, 0, null), card_type: { supertypes: [], core_types: ["Artifact"], subtypes: ["Equipment"] } },
};
type Key = keyof typeof database;

const BEARS = 101;
const LIONS = 200;

function boardObject(key: Key, id: number, owner: number, overrides: Record<string, unknown> = {}) {
  const card = database[key];
  const power = card.power.value;
  const toughness = card.toughness.value;
  return {
    ...nativeObjectDefaults, id, card_id: id, owner, controller: owner, zone: "Battlefield",
    name: card.name, base_name: card.name, card_types: card.card_type, base_card_types: card.card_type,
    mana_cost: card.mana_cost, base_mana_cost: card.mana_cost, power, base_power: power, toughness, base_toughness: toughness,
    loyalty: null, base_loyalty: null, color: [], base_color: [], keywords: [], base_keywords: [], abilities: [], base_abilities: [],
    trigger_definitions: [], base_trigger_definitions: [], static_definitions: [], base_static_definitions: [],
    replacement_definitions: [], base_replacement_definitions: [], counters: {}, timestamp: 1, entered_battlefield_turn: 0, ...overrides,
  };
}

// `extras` puts two things on the blocker a press can start on: a creature card it exiled, whose ghost peeks out
// from behind it, and an Equipment attached to it, whose edge peeks out beside it.
const EXILED = 500;
const PEEK = 600;

function blockState(seats: number, extras = false) {
  const objects = [
    boardObject("grizzly bears", BEARS, 0),
    boardObject("savannah lions", LIONS, 1, { tapped: true }),
  ];
  // Every other seat holds one untapped creature that is not in combat, so the 4-seat board is a real one.
  for (let seat = 2; seat < seats; seat++) objects.push(boardObject("grizzly bears", 300 + seat, seat));
  if (extras) {
    objects[0] = boardObject("grizzly bears", BEARS, 0, { attachments: [PEEK] });
    objects.push(boardObject("bonesplitter", PEEK, 0, { power: null, toughness: null, base_power: null, base_toughness: null, attached_to: { type: "Object", data: BEARS } }));
    objects.push(boardObject("savannah lions", EXILED, 1, { zone: "Exile" }));
  }
  return {
    ...nativeDefaults,
    rng_seed: 1, turn_number: 3, active_player: 1, phase: "DeclareBlockers",
    players: Array.from({ length: seats }, (_, id) => ({ ...nativePlayerDefaults, id, library: [], hand: [], graveyard: [] })),
    seat_order: Array.from({ length: seats }, (_, id) => id),
    objects: Object.fromEntries(objects.map((object) => [object.id, object])),
    battlefield: objects.map((object) => object.id).filter((id) => id !== EXILED),
    stack: [], exile: extras ? [EXILED] : [], command_zone: [], next_object_id: 5000,
    exile_links: extras ? [{ exiled_id: EXILED, source_id: BEARS, kind: "TrackedBySource" }] : [],
    priority_player: 0, priority_passes: [],
    waiting_for: {
      type: "DeclareBlockers",
      data: {
        player: 0, valid_blocker_ids: [BEARS],
        valid_block_targets: { [BEARS]: [LIONS] },
        block_capacities: { [BEARS]: 1 },
        block_draft_rooms: { [BEARS]: [1] },
      },
    },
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
const spy = (page: Page) => page.evaluate(() => (window as unknown as { __engineSpy: EngineSpy }).__engineSpy);
const committedBlocks = async (page: Page) => (await spy(page)).blocks;
const sortedPairs = (pairs: number[][]) => pairs.map(([blocker, attacker]) => [blocker, attacker]).sort((a, b) => a[0] - b[0] || a[1] - b[1]);

async function loadPrompt(page: Page, seats: number, extras = false) {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.addInitScript(() => {
    const seen: EngineSpy = { blocks: [] };
    (window as unknown as { __engineSpy: EngineSpy }).__engineSpy = seen;
    const walk = (value: unknown, depth: number) => {
      if (depth > 12 || value === null || typeof value !== "object") return;
      if (Array.isArray(value)) {
        for (const item of value) walk(item, depth + 1);
        return;
      }
      const record = value as Record<string, unknown>;
      if (record.type === "BlockersDeclared") {
        const data = record.data as { assignments?: unknown } | undefined;
        if (Array.isArray(data?.assignments)) seen.blocks.push(data.assignments.map((pair: number[]) => [pair[0], pair[1]]));
      }
      for (const [key, inner] of Object.entries(record)) if (key !== "objects") walk(inner, depth + 1);
    };
    const NativeWorker = window.Worker;
    window.Worker = class extends NativeWorker {
      constructor(url: string | URL, options?: WorkerOptions) {
        super(url, options);
        this.addEventListener("message", (event: MessageEvent) => walk(event.data, 0));
      }
    } as typeof Worker;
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
  await page.getByRole("textbox").fill(JSON.stringify(blockState(seats, extras)));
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
      const seen: { pointerId: number; trusted: boolean; onBlocker: boolean; event: Event }[] = [];
      (window as unknown as { __clicks: typeof seen }).__clicks = seen;
      window.addEventListener("click", (event) => seen.push({
        pointerId: (event as PointerEvent).pointerId, trusted: event.isTrusted,
        onBlocker: (event.target as Element).closest('[data-permanent-card="101"]') !== null, event,
      }), true);
    });
    await page.mouse.up();
    // The drag's own mouse (pointer id 1) clicked the blocker, and that click was stopped before the card saw it.
    expect(await page.evaluate(() => (window as unknown as { __clicks: { pointerId: number; trusted: boolean; onBlocker: boolean; event: Event }[] }).__clicks
      .map(({ pointerId, trusted, onBlocker, event }) => ({ pointerId, trusted, onBlocker, stopped: event.defaultPrevented }))))
      .toEqual([{ pointerId: 1, trusted: true, onBlocker: true, stopped: true }]);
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

// A button pressed or lifted while another is held reaches the page as a move, so the browser itself decides what
// the drag sees in each order.
for (const order of ["pressed during the drag", "held when the left button lifts first"] as const) {
  test(`desktop 1920x1080: the right button ${order} stages nothing`, async ({ page }) => {
    await page.setViewportSize(VIEWPORT);
    await loadPrompt(page, 2);
    const from = await centreOf(page, BEARS);
    const to = await centreOf(page, LIONS);
    await page.mouse.move(from.x, from.y);
    await page.mouse.down();
    await page.mouse.down({ button: "right" });
    if (order === "pressed during the drag") {
      await page.mouse.move(to.x, to.y, { steps: 12 });
      await page.mouse.up();
    } else {
      await page.mouse.up();
      await page.mouse.move(to.x, to.y, { steps: 12 });
    }
    await page.mouse.up({ button: "right" });
    await noBlockStaged(page);
  });
}
