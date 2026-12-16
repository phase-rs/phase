// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

// CR 509.1a + CR 101.1: a blocker cannot be declared blocking more creatures than it may block. The declare-blockers
// draft reads each blocker's rooms from the prompt itself (`block_draft_rooms`, built by the engine) and refuses a click
// that would exceed them, instead of letting the engine reject the whole declaration at Confirm. A Taunting Elf prompt
// ("All creatures able to block this creature do so.") is drafted and completed the same way, from the prompt alone.
//
// State: the shipped Load Game State UI and the real WASM adapter, driven with real mouse clicks. Seat 0 defends with
// Foriysian Brigade ("This creature can block an additional creature each combat."), Grizzly Bears and Palace Guard
// ("This creature can block any number of creatures."); seat 1 attacks with Savannah Lions, Goblin Guide and Dark
// Confidant. Names, costs, types, stats and Oracle text are the printed ones.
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

const extraBlockers = (count: number | null, description: string) => ({
  mode: { ExtraBlockers: { count } }, affected: { type: "SelfRef" }, modifications: [], condition: null,
  affected_zone: null, effect_zone: null, active_zones: [], characteristic_defining: false, description,
});
const brigadeStatic = extraBlockers(1, "~ can block an additional creature each combat.");
const guardStatic = extraBlockers(null, "~ can block any number of creatures.");
const tauntStatic = {
  mode: { MustBeBlockedByAll: {} }, affected: { type: "SelfRef" }, modifications: [], condition: null,
  affected_zone: null, effect_zone: null, active_zones: [], characteristic_defining: false, description: "All creatures able to block ~ do so.",
};

const noAbilities = { abilities: [], triggers: [], static_abilities: [] as unknown[], replacements: [], keywords: [] };
const creature = (name: string, generic: number, shards: string[], subtypes: string[], power: number, toughness: number, oracle_text: string | null, static_abilities: unknown[] = []) => ({
  name, mana_cost: { type: "Cost", generic, shards }, card_type: { supertypes: [], core_types: ["Creature"], subtypes },
  power: { type: "Fixed", value: power }, toughness: { type: "Fixed", value: toughness }, loyalty: null, defense: null, oracle_text,
  ...noAbilities, static_abilities,
});
const database = {
  "foriysian brigade": creature("Foriysian Brigade", 3, ["White"], ["Human", "Soldier"], 2, 4, "This creature can block an additional creature each combat.", [brigadeStatic]),
  "grizzly bears": creature("Grizzly Bears", 1, ["Green"], ["Bear"], 2, 2, null),
  "palace guard": creature("Palace Guard", 2, ["White"], ["Human", "Soldier"], 1, 4, "This creature can block any number of creatures.", [guardStatic]),
  "savannah lions": creature("Savannah Lions", 0, ["White"], ["Cat"], 2, 1, null),
  "goblin guide": creature("Goblin Guide", 0, ["Red"], ["Goblin", "Scout"], 2, 2,
    "Haste\nWhenever this creature attacks, defending player reveals the top card of their library. If it's a land card, that player puts it into their hand."),
  "dark confidant": creature("Dark Confidant", 1, ["Black"], ["Human", "Wizard"], 2, 1,
    "At the beginning of your upkeep, reveal the top card of your library and put that card into your hand. You lose life equal to its mana value."),
  "taunting elf": creature("Taunting Elf", 0, ["Green"], ["Elf"], 0, 1, "All creatures able to block this creature do so.", [tauntStatic]),
  "llanowar elves": creature("Llanowar Elves", 0, ["Green"], ["Elf", "Druid"], 1, 1, "{T}: Add {G}."),
};
type Key = keyof typeof database;

const BRIGADE = 100;
const BEARS = 101;
const GUARD = 102;
const LIONS = 200;
const GUIDE = 201;
const CONFIDANT = 202;
// The Taunting Elf scenario: the Elf (200) and a Savannah Lions (201) attack; Grizzly Bears can block one.
const ELF = 200;
const SECOND = 201;
// The pile scenario: three identical Savannah Lions attack beside Goblin Guide.
const PILE = [200, 203, 204];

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

type Scenario = "mixed" | "pile" | "taunt";

function blockState(seats: number, scenario: Scenario = "mixed") {
  const withStatic = (statics: unknown[]) => ({ static_definitions: statics, base_static_definitions: statics });
  const objects = scenario === "taunt"
    ? [
      boardObject("grizzly bears", BEARS, 0),
      boardObject("taunting elf", ELF, 1, { ...withStatic([tauntStatic]), tapped: true }),
      boardObject("savannah lions", SECOND, 1, { tapped: true }),
    ]
    : scenario === "pile"
    ? [
      boardObject("foriysian brigade", BRIGADE, 0, withStatic([brigadeStatic])),
      boardObject("grizzly bears", BEARS, 0),
      ...PILE.map((id) => boardObject("savannah lions", id, 1, { tapped: true })),
      boardObject("goblin guide", GUIDE, 1, { tapped: true }),
    ]
    : [
      boardObject("foriysian brigade", BRIGADE, 0, withStatic([brigadeStatic])),
      boardObject("grizzly bears", BEARS, 0),
      boardObject("palace guard", GUARD, 0, withStatic([guardStatic])),
      boardObject("savannah lions", LIONS, 1, { tapped: true }),
      boardObject("goblin guide", GUIDE, 1, { tapped: true }),
      boardObject("dark confidant", CONFIDANT, 1, { tapped: true }),
    ];
  // Every other seat holds one untapped creature that is not in combat, so the 4-seat board is a real one.
  for (let seat = 2; seat < seats; seat++) objects.push(boardObject("llanowar elves", 300 + seat, seat));
  const attackers = scenario === "taunt" ? [ELF, SECOND] : scenario === "pile" ? [...PILE, GUIDE] : [LIONS, GUIDE, CONFIDANT];
  const blockers = scenario === "taunt" ? [BEARS] : scenario === "pile" ? [BRIGADE, BEARS] : [BRIGADE, BEARS, GUARD];
  // What the engine publishes for each scenario: a blocker's limit (null for any number) and, built from it, the rooms
  // left after each block it already holds.
  const published = scenario === "taunt"
    ? { capacities: { [BEARS]: 1 }, rooms: { [BEARS]: [1] } }
    : scenario === "pile"
    ? { capacities: { [BRIGADE]: 2, [BEARS]: 1 }, rooms: { [BRIGADE]: [2, 1], [BEARS]: [1] } }
    : { capacities: { [BRIGADE]: 2, [BEARS]: 1, [GUARD]: null }, rooms: { [BRIGADE]: [2, 1], [BEARS]: [1], [GUARD]: [3, 2, 1] } };
  return {
    ...nativeDefaults,
    rng_seed: 1, turn_number: 3, active_player: 1, phase: "DeclareBlockers",
    players: Array.from({ length: seats }, (_, id) => ({ ...nativePlayerDefaults, id, library: [], hand: [], graveyard: [] })),
    seat_order: Array.from({ length: seats }, (_, id) => id),
    objects: Object.fromEntries(objects.map((object) => [object.id, object])),
    battlefield: objects.map((object) => object.id),
    stack: [], exile: [], command_zone: [], next_object_id: 5000,
    priority_player: 0, priority_passes: [],
    // The prompt as the engine publishes it: each offered blocker's limit and the rooms the draft is held to.
    waiting_for: {
      type: "DeclareBlockers",
      data: {
        player: 0, valid_blocker_ids: blockers,
        valid_block_targets: Object.fromEntries(blockers.map((blocker) => [blocker, attackers])),
        ...(scenario === "taunt" ? { must_be_blocked_targets: { [BEARS]: [ELF] } } : {}),
        block_capacities: published.capacities,
        block_draft_rooms: published.rooms,
      },
    },
    priority_passing_modes: { 0: "FullControl" },
    combat: {
      attackers: attackers.map((attacker) => ({ object_id: attacker, defending_player: 0, attack_target: { type: "Player", data: 0 }, band_id: null })),
      blocker_assignments: {}, blocker_to_attacker: {}, blockers_declared_by: [], pending_blocker_declaration_events: [],
      damage_assignments: {}, first_strike_done: false, damage_step_index: null, pending_damage: [], regular_damage_done: false,
    },
  };
}

// What the real engine commits, read at the worker boundary: every `BlockersDeclared` event it emits (the pairs it
// accepted) and the waiting state it moved to. Nothing the UI draws stands in for either.
interface EngineSpy { blocks: number[][][]; waiting: string[]; armed: boolean[] }
const spy = (page: Page) => page.evaluate(() => (window as unknown as { __engineSpy: EngineSpy }).__engineSpy);
const committedBlocks = async (page: Page) => (await spy(page)).blocks;
const sortedPairs = (pairs: number[][]) => pairs.map(([blocker, attacker]) => [blocker, attacker]).sort((a, b) => a[0] - b[0] || a[1] - b[1]);

async function loadPrompt(page: Page, seats: number, scenario: Scenario = "mixed") {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.addInitScript(() => {
    const seen: EngineSpy = { blocks: [], waiting: [], armed: [] };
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
      // Every game-state snapshot, in order: whether seat 0 holds a Pass turn (`SetAutoPass`, UntilTurnBoundary) in it. A
      // state omits an empty `auto_pass` map, so a missing map is "not armed".
      if (record.waiting_for && Array.isArray(record.players)) {
        const autoPass = record.auto_pass as Record<string, { type?: unknown }> | undefined;
        seen.armed.push(autoPass?.["0"]?.type === "UntilTurnBoundary");
      }
      const waiting = record.waiting_for as { type?: unknown } | undefined;
      if (waiting && typeof waiting.type === "string") seen.waiting.push(waiting.type);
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
  await page.getByRole("textbox").fill(JSON.stringify(blockState(seats, scenario)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
}

const card = (page: Page, id: number) => page.locator(`[data-permanent-card="${id}"]`).first();
const confirm = (page: Page, count: number) => page.getByRole("button", { name: `Confirm Blockers (${count})`, exact: true });
// Settled: the click lands on the card the player sees, not a card still sliding into its row.
const click = async (page: Page, id: number) => { await card(page, id).click(); };

const SETUPS = [
  { name: "desktop 1920x1080", viewport: { width: 1920, height: 1080 } },
  { name: "iPad landscape 1180x820", viewport: { width: 1180, height: 820 } },
];

for (const { name, viewport } of SETUPS) {
  for (const seats of [2, 4]) {
    test(`${name}, ${seats} seats: a blocker's clicks stop at the rooms the engine offers, and the declaration is accepted`, async ({ page }, testInfo) => {
      await page.setViewportSize(viewport);
      await loadPrompt(page, seats);
      const frame = async (stage: string) => {
        // Frames are compared build against build: no card preview (shift mode) and the pointer parked on empty table, so
        // only the draft differs between them.
        await page.mouse.move(40, Math.round(viewport.height / 2));
        await page.waitForTimeout(400);
        await page.screenshot({ path: testInfo.outputPath(`${viewport.width}x${viewport.height}-${seats}p-${stage}.png`) });
      };
      await expect(page.getByRole("button", { name: "Block with None", exact: true })).toBeVisible();
      // Precondition: nothing is staged, so there is nothing to confirm yet.
      await expect(page.getByRole("button", { name: /^Confirm Blockers/ })).toHaveCount(0);

      // t = 0: the first click comes the moment the prompt shows; the offer is bound with the prompt, so it lands.
      const started = Date.now();
      await click(page, BRIGADE);
      await click(page, LIONS);
      await expect(confirm(page, 1)).toBeVisible();
      testInfo.annotations.push({ type: "first-block-ms", description: String(Date.now() - started) });
      await frame("1-brigade-one-block");

      // Foriysian Brigade can block two: the second attacker is taken, the third click changes nothing.
      await click(page, GUIDE);
      await expect(confirm(page, 2)).toBeVisible();
      await click(page, CONFIDANT);
      await frame("2-brigade-third-refused");
      expect.soft(await confirm(page, 3).count(), "a third block for Foriysian Brigade").toBe(0);
      await expect(confirm(page, 2)).toBeVisible();

      // Grizzly Bears can block one: its second attacker is refused.
      await click(page, BEARS);
      await click(page, LIONS);
      await expect(confirm(page, 3)).toBeVisible();
      await click(page, GUIDE);
      await frame("3-bears-second-refused");
      expect.soft(await confirm(page, 4).count(), "a second block for Grizzly Bears").toBe(0);

      // Palace Guard can block any number of creatures.
      await click(page, GUARD);
      await click(page, LIONS);
      await click(page, GUIDE);
      await click(page, CONFIDANT);
      await expect(confirm(page, 6)).toBeVisible();
      await frame("4-guard-any-number");

      // Precondition: the engine has committed nothing yet.
      expect(await committedBlocks(page)).toEqual([]);

      // The engine commits exactly the six staged pairs, not an empty or partial declaration.
      await confirm(page, 6).click();
      await expect.poll(async () => (await committedBlocks(page)).map(sortedPairs)).toEqual([
        sortedPairs([[BRIGADE, LIONS], [BRIGADE, GUIDE], [BEARS, LIONS], [GUARD, LIONS], [GUARD, GUIDE], [GUARD, CONFIDANT]]),
      ]);
      await expect(page.getByRole("button", { name: "Block with None", exact: true })).toHaveCount(0);
      await expect(page.getByRole("button", { name: /^Confirm Blockers/ })).toHaveCount(0);
      expect((await spy(page)).waiting.at(-1)).not.toBe("DeclareBlockers");
    });
  }
}

// Arming Pass turn (Enter) while the blocker prompt is open installs a standing preference and hands back the same
// prompt: the optional declaration is still the defender's to make (CR 509.1). The staged block therefore survives it, and
// the engine commits exactly that block afterwards. Before, the engine treated the install as a new decision, rotated the
// decision id, and the draft restarted.
test("desktop 1920x1080, 2 seats: arming Pass turn at the blocker prompt keeps the staged block, and the engine commits it", async ({ page }) => {
  await page.setViewportSize(SETUPS[0].viewport);
  await loadPrompt(page, 2);
  await click(page, BRIGADE);
  await click(page, LIONS);
  await expect(confirm(page, 1)).toBeVisible();

  expect((await spy(page)).armed, "nothing is armed before the key press").not.toContain(true);
  await page.keyboard.press("Enter");
  // The engine applied the install: its snapshot carries the armed request and still waits on the declaration.
  await expect.poll(async () => (await spy(page)).armed).toContain(true);
  expect((await spy(page)).waiting.at(-1)).toBe("DeclareBlockers");
  // The worker's answer reaches the page before the store commits it, and the draft could be judged against a snapshot the
  // store has not taken yet. Escape cancels only a request the committed viewer shows as cancellable and can never arm
  // one, so once a press cancels (a state without the request after one with it), the store has taken the armed snapshot.
  await expect.poll(async () => {
    await page.keyboard.press("Escape");
    await page.waitForTimeout(250);
    const flags = (await spy(page)).armed;
    const first = flags.indexOf(true);
    return first >= 0 && flags.slice(first).includes(false);
  }, { timeout: 20_000 }).toBe(true);
  expect((await spy(page)).waiting.at(-1)).toBe("DeclareBlockers");
  await expect(confirm(page, 1)).toBeVisible();
  expect(await committedBlocks(page)).toEqual([]);

  await confirm(page, 1).click();
  await expect.poll(async () => (await committedBlocks(page)).map(sortedPairs)).toEqual([sortedPairs([[BRIGADE, LIONS]])]);
});

// A required block is draftable and completable from the prompt alone: Taunting Elf ("All creatures able to block this
// creature do so.") attacks beside Savannah Lions, Grizzly Bears is the only blocker. The browser holds no other source for
// the rooms than the prompt, and the engine must commit the one block it requires.
for (const { name, viewport } of SETUPS) {
  for (const seats of [2, 4]) {
    test(`${name}, ${seats} seats: the Taunting Elf's required block is staged from the prompt and the engine commits exactly it`, async ({ page }) => {
      await page.setViewportSize(viewport);
      await loadPrompt(page, seats, "taunt");
      await expect(page.getByRole("button", { name: "Block with None", exact: true })).toBeVisible();
      expect(await committedBlocks(page)).toEqual([]);

      await click(page, BEARS);
      await click(page, ELF);
      await expect(confirm(page, 1)).toBeVisible();
      // Grizzly Bears can block one creature: the second attacker is refused at the click.
      await click(page, SECOND);
      await expect(confirm(page, 1)).toBeVisible();
      expect(await confirm(page, 2).count()).toBe(0);

      await confirm(page, 1).click();
      await expect.poll(async () => (await committedBlocks(page)).map(sortedPairs)).toEqual([[[BEARS, ELF]]]);
      await expect(page.getByRole("button", { name: /^Confirm Blockers/ })).toHaveCount(0);
      expect((await spy(page)).waiting.at(-1)).not.toBe("DeclareBlockers");
    });
  }
}

// Change in what a player sees: while blockers are being chosen, a pile of identical attackers opens into separate cards only
// where the picked blocker can still be added (or already holds one of the pile); before, it opened whenever any blocker was offered it.
// A stacked pile paints its three cards a stagger apart; an open pile paints them a card apart, so the horizontal spread of the
// three Lions against a card's own width tells the two apart exactly (the DOM holds all three nodes either way).
for (const { name, viewport } of SETUPS) {
  for (const seats of [2, 4]) {
    test(`${name}, ${seats} seats: a pile of identical attackers opens only while the picked blocker can still be added to it`, async ({ page }, testInfo) => {
      await page.setViewportSize(viewport);
      await loadPrompt(page, seats, "pile");
      const frame = async (stage: string) => {
        // Frames are compared build against build: no card preview (shift mode) and the pointer parked on empty table, so
        // only the draft differs between them.
        await page.mouse.move(40, Math.round(viewport.height / 2));
        await page.waitForTimeout(400);
        await page.screenshot({ path: testInfo.outputPath(`${viewport.width}x${viewport.height}-${seats}p-pile-${stage}.png`) });
      };
      // Spread of the Lions' left edges, in widths of one card (Goblin Guide, tapped like them, is the yardstick).
      const lionSpread = async () => {
        const lefts = await Promise.all(PILE.map(async (id) => (await card(page, id).boundingBox())?.x ?? Number.NaN));
        const guide = await card(page, GUIDE).boundingBox();
        expect(guide, "Goblin Guide is painted").not.toBeNull();
        return (Math.max(...lefts) - Math.min(...lefts)) / (guide?.width ?? Number.NaN);
      };
      const pickPrompt = page.getByText("Select the attacker this blocker should defend against", { exact: true });
      await expect(page.getByRole("button", { name: "Block with None", exact: true })).toBeVisible();
      await expect(page.getByRole("button", { name: /^Confirm Blockers/ })).toHaveCount(0);

      // Nothing picked: the blockers can still be added to the pile, so it is open.
      // The pile is open with nothing picked. (No custom assertion message: the lanes tell an assertion failure from an error by the leading "expect(".)
      await expect.poll(lionSpread).toBeGreaterThan(1.5);
      await frame("1-nothing-picked");

      // Grizzly Bears block one creature, and now hold Goblin Guide: it cannot be added to the Lions.
      await click(page, BEARS);
      await expect(pickPrompt, "precondition: Grizzly Bears is the picked blocker").toBeVisible();
      await click(page, GUIDE);
      await expect(confirm(page, 1), "precondition: Grizzly Bears already holds its one block").toBeVisible();
      await expect(pickPrompt, "precondition: Grizzly Bears is still the picked blocker").toBeVisible();
      // The pile of Lions is stacked while Grizzly Bears (full) is the picked blocker.
      await expect.poll(lionSpread).toBeLessThan(0.5);
      await frame("2-bears-full");

      // Foriysian Brigade can block two: the pile opens again and a Lion can be picked.
      await click(page, BRIGADE);
      await expect(pickPrompt, "precondition: Foriysian Brigade is the picked blocker").toBeVisible();
      // The pile of Lions opens for Foriysian Brigade.
      await expect.poll(lionSpread).toBeGreaterThan(1.5);
      await frame("3-brigade-picked");
      await click(page, PILE[1]);
      await expect(confirm(page, 2)).toBeVisible();
    });
  }
}
