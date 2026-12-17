// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, test, type Page } from "@playwright/test";

// A focused opponent's land row (four TAPPED lands) must be painted inside the
// opponent rows' scrollport at scroll origin, in every card face, tap style,
// player count and screen size. Before the fix the row was taller than the
// band (50% of the seat, 40% on short screens) and its bottom was cut off.
//
// State: the shipped Load Game State UI and the real WASM adapter. Native
// defaults come from the serialized adapter contracts, not from app imports.
// Card names, costs, types and Oracle text are the printed ones; only the typed
// ability arrays are dropped (this spec asserts layout, not rules).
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
const land = (name: string, subtypes: string[], supertypes: string[], oracle_text: string) => ({
  name, mana_cost: { type: "NoCost" }, card_type: { supertypes, core_types: ["Land"], subtypes },
  power: null, toughness: null, loyalty: null, defense: null, oracle_text, ...noAbilities,
});
const database = {
  island: land("Island", ["Island"], ["Basic"], "({T}: Add {U}.)"),
  swamp: land("Swamp", ["Swamp"], ["Basic"], "({T}: Add {B}.)"),
  "restless reef": land("Restless Reef", [], [],
    "This land enters tapped.\n{T}: Add {U} or {B}.\n{2}{U}{B}: Until end of turn, this land becomes a 4/4 blue and black Shark creature with deathtouch. It's still a land.\nWhenever this land attacks, target player mills four cards."),
  "multiversal passage": land("Multiversal Passage", [], [],
    "As this land enters, choose a basic land type. Then you may pay 2 life. If you don't, it enters tapped.\nThis land is the chosen type."),
  "grizzly bears": {
    name: "Grizzly Bears", mana_cost: { type: "Cost", generic: 1, shards: ["Green"] },
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
    power: { type: "Fixed", value: 2 }, toughness: { type: "Fixed", value: 2 }, loyalty: null, defense: null, oracle_text: null, ...noAbilities,
  },
  "wild growth": {
    name: "Wild Growth", mana_cost: { type: "Cost", generic: 0, shards: ["Green"] },
    card_type: { supertypes: [], core_types: ["Enchantment"], subtypes: ["Aura"] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: "Enchant land\nWhenever enchanted land is tapped for mana, its controller adds an additional {G}.", ...noAbilities,
  },
  "invasion of kamigawa": {
    name: "Invasion of Kamigawa", mana_cost: { type: "Cost", generic: 3, shards: ["Blue"] },
    card_type: { supertypes: [], core_types: ["Battle"], subtypes: ["Siege"] },
    power: null, toughness: null, loyalty: null, defense: "4",
    oracle_text: "(As a Siege enters, choose an opponent to protect it. You and others can attack it. When it's defeated, exile it, then cast it transformed.)\nWhen this Siege enters, tap target artifact or creature an opponent controls and put a stun counter on it. (If a permanent with a stun counter would become untapped, remove one from it instead.)",
    ...noAbilities,
  },
  "isamaru, hound of konda": {
    name: "Isamaru, Hound of Konda", mana_cost: { type: "Cost", generic: 0, shards: ["White"] },
    card_type: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Dog"] },
    power: { type: "Fixed", value: 2 }, toughness: { type: "Fixed", value: 2 }, loyalty: null, defense: null, oracle_text: null, ...noAbilities,
  },
  "sol ring": {
    name: "Sol Ring", mana_cost: { type: "Cost", generic: 1, shards: [] },
    card_type: { supertypes: [], core_types: ["Artifact"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "{T}: Add {C}{C}.", ...noAbilities,
  },
};
type CardKey = keyof typeof database;
const landKeys: CardKey[] = ["island", "swamp", "restless reef", "multiversal passage"];

function boardObject(key: CardKey, id: number, owner: number, overrides: Record<string, unknown> = {}) {
  const card = database[key];
  const power = card.power === null ? null : Number(card.power.value);
  const toughness = card.toughness === null ? null : Number(card.toughness.value);
  return {
    ...nativeObjectDefaults,
    id, card_id: 1 + (id % 997), owner, controller: owner, zone: "Battlefield",
    name: card.name, base_name: card.name,
    card_types: card.card_type, base_card_types: card.card_type,
    mana_cost: card.mana_cost, base_mana_cost: card.mana_cost,
    power, base_power: power, toughness, base_toughness: toughness,
    loyalty: null, base_loyalty: null, color: [], base_color: [],
    keywords: [], base_keywords: [], abilities: [], base_abilities: [],
    trigger_definitions: [], base_trigger_definitions: [], static_definitions: [], base_static_definitions: [],
    replacement_definitions: [], base_replacement_definitions: [],
    counters: {}, timestamp: 1, entered_battlefield_turn: 0,
    ...overrides,
  };
}

type Scene = {
  seats: 2 | 3 | 4; twoHG?: boolean;
  /** Opponent lands start untapped (the viewer's own lands are always untapped). */
  untapped?: boolean;
  /** Extra untapped Islands per opponent, on top of the four printed lands. */
  extraLands?: number;
  /** Six Treasure tokens (a collapsed group) in each opponent's support row. */
  tokens?: boolean;
  /** Wild Growth on each opponent's Island. */
  attach?: boolean;
  /** An Invasion of Kamigawa Battle in each opponent's "other" row. */
  battle?: boolean;
  /** Isamaru, Hound of Konda as each opponent's commander: the command dock is an unshrunk sibling of the land row. */
  command?: boolean;
};

function boardState(scene: Scene) {
  const { seats } = scene;
  const objects: ReturnType<typeof boardObject>[] = [];
  const commanders: ReturnType<typeof boardObject>[] = [];
  let nextId = 100;
  for (let seat = 0; seat < seats; seat++) {
    const tapped = seat !== 0 && !scene.untapped;
    const auraId = scene.attach ? nextId++ : 0;
    const lands = landKeys.map((key, index) => boardObject(key, nextId++, seat, {
      tapped, ...(scene.attach && index === 0 ? { attachments: [auraId] } : {}),
    }));
    for (let index = 0; index < (scene.extraLands ?? 0); index++) lands.push(boardObject("island", nextId++, seat));
    objects.push(...lands);
    if (scene.attach) {
      objects.push(boardObject("wild growth", auraId, seat, { attached_to: { type: "Object", data: lands[0].id } }));
    }
    if (scene.tokens) {
      for (let index = 0; index < 6; index++) {
        objects.push(boardObject("sol ring", nextId++, seat, {
          name: "Treasure", base_name: "Treasure", is_token: true, tapped,
          card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Treasure"] },
          base_card_types: { supertypes: [], core_types: ["Artifact"], subtypes: ["Treasure"] },
          token_rules_text: "{T}, Sacrifice this artifact: Add one mana of any color.",
        }));
      }
    }
    if (scene.battle && seat !== 0) {
      objects.push(boardObject("invasion of kamigawa", nextId++, seat, {
        counters: { Defense: 4 }, chosen_attributes: [{ type: "Player", value: 0 }],
      }));
    }
    objects.push(boardObject("grizzly bears", nextId++, seat));
    objects.push(boardObject("sol ring", nextId++, seat));
    if (scene.command && seat !== 0) {
      const commander = boardObject("isamaru, hound of konda", nextId++, seat, { zone: "Command", is_commander: true });
      commanders.push(commander);
    }
  }
  // The viewer's hand is mounted too: a real neighbour of the opponent band.
  const hand = [boardObject("island", nextId++, 0, { zone: "Hand" }), boardObject("swamp", nextId++, 0, { zone: "Hand" })];
  const all = [...objects, ...commanders, ...hand];
  const formatConfig = scene.twoHG
    ? { ...nativeDefaults.format_config as Record<string, unknown>, format: "TwoHeadedGiant", team_based: true, min_players: 4, max_players: 4, starting_life: 30 }
    : nativeDefaults.format_config;
  return {
    ...nativeDefaults,
    format_config: formatConfig,
    rng_seed: 1, turn_number: 3, active_player: 0, phase: "PreCombatMain",
    players: Array.from({ length: seats }, (_, id) => ({
      ...nativePlayerDefaults, id, library: [], hand: id === 0 ? hand.map((card) => card.id) : [], graveyard: [],
    })),
    seat_order: Array.from({ length: seats }, (_, id) => id),
    objects: Object.fromEntries(all.map((object) => [object.id, object])),
    battlefield: objects.map((object) => object.id),
    stack: [], exile: [], command_zone: commanders.map((object) => object.id), next_object_id: 5000,
    priority_player: 0, priority_passes: [],
    waiting_for: { type: "Priority", data: { player: 0 } },
    priority_passing_modes: { 0: "FullControl" },
  };
}

type Display = "art_crop" | "full_card";
type TapRotation = "mtga" | "classic";
type CardSize = "small" | "medium" | "large";
type Setup = {
  scene: Scene; display: Display; tapRotation: TapRotation; log: "open" | "closed";
  cardSize: CardSize; layout: "focused" | "split";
};

async function loadBoard(page: Page, setup: Setup) {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ display, tapRotation, log, cardSize, layout }) => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", cardSize, multiplayerBoardLayout: layout, multiplayerSplitLayoutNudgeDismissed: true,
        animationSpeedMultiplier: 0, masterVolume: 0, sfxVolume: 0, musicVolume: 0,
        battlefieldCardDisplay: display, tapRotation, logPanelLastChoice: log, commandZoneDisplay: "inline",
        cardPreviewMode: "side", boardBackground: "none", nativeEngineEnabled: false,
        priorityPassingMode: "FullControl",
      },
    }));
  }, setup);
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(boardState(setup.scene)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
  // The first-run priority nudge is not part of the board.
  await page.getByRole("button", { name: "Dismiss", exact: true }).click({ timeout: 1500 }).catch(() => undefined);
}

/** Largest distance (px) any opponent permanent's painted, rotated box sticks
 * out of ANY clipping ancestor (overflow other than visible). getBoundingClientRect
 * includes the tap transform; the layout slot would miss the rotation overhang. */
function paintedOverflow(page: Page, rowSelector: string) {
  return page.evaluate((rowSelector) => {
    const worst: { id: string | null; px: number }[] = [];
    for (const area of Array.from(document.querySelectorAll('[data-testid^="player-area-"]'))) {
      if (area.getAttribute("data-testid") === "player-area-0") continue;
      for (const card of Array.from(area.querySelectorAll(rowSelector))) {
        const rect = card.getBoundingClientRect();
        let px = 0;
        for (let ancestor = card.parentElement; ancestor && ancestor !== document.documentElement; ancestor = ancestor.parentElement) {
          const css = getComputedStyle(ancestor);
          const clipX = css.overflowX !== "visible";
          const clipY = css.overflowY !== "visible";
          if (!clipX && !clipY) continue;
          const box = ancestor.getBoundingClientRect();
          if (clipX) px = Math.max(px, box.left - rect.left, rect.right - box.right);
          if (clipY) px = Math.max(px, box.top - rect.top, rect.bottom - box.bottom);
        }
        worst.push({ id: card.getAttribute("data-permanent-card"), px });
      }
    }
    return worst;
  }, rowSelector);
}

/** Inline land and support cards per opponent seat (collapsed rows render a summary tile instead and drop out of these selectors). */
function inlineCounts(page: Page) {
  return page.evaluate(() => Array.from(document.querySelectorAll('[data-testid^="player-area-"]'))
    .filter((area) => area.getAttribute("data-testid") !== "player-area-0")
    .map((area) => ({
      lands: area.querySelectorAll("[data-opponent-paint-row='lands'] [data-permanent-card]").length,
      support: area.querySelectorAll("[data-opponent-paint-row='support'] [data-permanent-card]").length,
      all: area.querySelectorAll("[data-permanent-card]").length,
    })));
}

const rowCards = "[data-opponent-paint-row='lands'] [data-permanent-card], [data-opponent-paint-row='support'] [data-permanent-card]";
const scene2: Scene = { seats: 2 };
const base = { display: "full_card" as Display, tapRotation: "mtga" as TapRotation, log: "closed" as const, cardSize: "medium" as CardSize, layout: "focused" as const };
const ipad = { width: 1024, height: 768 };
const desktop = { width: 1440, height: 900 };

/** What each opponent must show inline: land cards, support cards (grouped tokens count once, an Aura is a card), or, when a row collapses
 * to a summary tile, 0 plus that tile's name. Split overview has no fitted rows: every permanent is counted instead. */
type Inline = { lands: number; support: number; landsSummary?: RegExp };
const printed: Inline = { lands: 4, support: 1 };
const withAura: Inline = { lands: 5, support: 1 };
const withTokens: Inline = { lands: 4, support: 2 };
const eightLands: Inline = { lands: 8, support: 1 };
const splitCards = 6;
const cases: { name: string; viewport: { width: number; height: number }; setup: Setup; inline?: Inline }[] = [
  // Howard's screenshot: iPad-class landscape, art-crop faces, two seats.
  ...(["art_crop", "full_card"] as const).flatMap((display) =>
    (["mtga", "classic"] as const).flatMap((tapRotation) => [
      { name: `iPad log open, 2 seats, ${display}, ${tapRotation}`, viewport: ipad, setup: { ...base, scene: scene2, display, tapRotation, log: "open" as const } },
      { name: `iPad log closed, 2 seats, ${display}, ${tapRotation}`, viewport: ipad, setup: { ...base, scene: scene2, display, tapRotation } },
      { name: `desktop, 3 seats focused, ${display}, ${tapRotation}`, viewport: desktop, setup: { ...base, scene: { seats: 3 as const }, display, tapRotation } },
    ])),
  { name: "phone 390x844, 2 seats", viewport: { width: 390, height: 844 }, setup: { ...base, scene: scene2 } },
  { name: "phone 844x390 (compact), 2 seats", viewport: { width: 844, height: 390 }, setup: { ...base, scene: scene2 } },
  { name: "phone 640x300 (compact, tiny), 2 seats, 8 lands", viewport: { width: 640, height: 300 }, setup: { ...base, scene: { seats: 2, extraLands: 4 } }, inline: { lands: 0, support: 1, landsSummary: /Open lands drawer \(8 lands\)/ } },
  { name: "phone 844x390 (compact), 4 seats focused", viewport: { width: 844, height: 390 }, setup: { ...base, scene: { seats: 4 } } },
  // Untapped and tapped lands mixed, wrapping lands plus support.
  { name: "iPad log open, 2 seats, 8 lands (4 untapped), art_crop", viewport: ipad, setup: { ...base, scene: { seats: 2, extraLands: 4 }, display: "art_crop", log: "open" }, inline: eightLands },
  { name: "iPad, 2 seats, all lands untapped", viewport: ipad, setup: { ...base, scene: { seats: 2, untapped: true, extraLands: 4 }, log: "open" } },
  { name: "phone 390x844, 2 seats, 6 Treasure tokens", viewport: { width: 390, height: 844 }, setup: { ...base, scene: { seats: 2, tokens: true } }, inline: withTokens },
  { name: "phone 390x844, 2 seats, Aura on a land", viewport: { width: 390, height: 844 }, setup: { ...base, scene: { seats: 2, attach: true } }, inline: withAura },
  { name: "iPad log open, 2 seats, Aura on a land, art_crop", viewport: ipad, setup: { ...base, scene: { seats: 2, attach: true }, display: "art_crop", log: "open" }, inline: withAura },
  // Seat counts and formats.
  { name: "iPad, 4 seats focused", viewport: ipad, setup: { ...base, scene: { seats: 4 } } },
  { name: "desktop, 4 seats focused, art_crop", viewport: desktop, setup: { ...base, scene: { seats: 4 }, display: "art_crop" } },
  { name: "iPad, 2HG focused", viewport: ipad, setup: { ...base, scene: { seats: 4, twoHG: true } } },
  { name: "desktop, 2HG focused", viewport: desktop, setup: { ...base, scene: { seats: 4, twoHG: true } } },
  { name: "desktop, 3 seats split overview", viewport: desktop, setup: { ...base, scene: { seats: 3 }, layout: "split" } },
  { name: "desktop, 4 seats split overview", viewport: desktop, setup: { ...base, scene: { seats: 4 }, layout: "split" } },
  { name: "desktop, 2HG split overview", viewport: desktop, setup: { ...base, scene: { seats: 4, twoHG: true }, layout: "split" } },
  // An inline command dock is an unshrunk, vertically centred sibling of the land row in the same middle row.
  { name: "iPad log open, 2 seats, command dock, art_crop", viewport: ipad, setup: { ...base, scene: { seats: 2, command: true }, display: "art_crop", log: "open" } },
  { name: "iPad log open, 2 seats, command dock and Aura, art_crop", viewport: ipad, setup: { ...base, scene: { seats: 2, command: true, attach: true }, display: "art_crop", log: "open" }, inline: withAura },
  { name: "desktop, 3 seats focused, command dock", viewport: desktop, setup: { ...base, scene: { seats: 3, command: true } } },
  { name: "phone 390x844, 2 seats, command dock, Treasure tokens", viewport: { width: 390, height: 844 }, setup: { ...base, scene: { seats: 2, command: true, tokens: true } }, inline: withTokens },
  // The Card Size preference at both ends.
  { name: "iPad log open, Card Size small, art_crop", viewport: ipad, setup: { ...base, scene: scene2, display: "art_crop", log: "open", cardSize: "small" } },
  { name: "iPad log open, Card Size large, art_crop", viewport: ipad, setup: { ...base, scene: scene2, display: "art_crop", log: "open", cardSize: "large" } },
  { name: "desktop, 4 seats, Card Size large", viewport: desktop, setup: { ...base, scene: { seats: 4 }, cardSize: "large" } },
];

// One board per behaviour by default, to fit the browser job's time limit; PHASE_E2E_FULL=1 runs every board.
const picks = [
  "iPad, 4 seats focused",
  "iPad, 2HG focused",
  "desktop, 4 seats split overview",
  "iPad log open, 2 seats, command dock and Aura, art_crop",
  "desktop, 4 seats, Card Size large",
  "phone 390x844, 2 seats, 6 Treasure tokens",
];
for (const scenario of process.env.PHASE_E2E_FULL ? cases : cases.filter((entry) => picks.includes(entry.name))) {
  test(`${scenario.name}: every opponent land and support card is painted inside every clipping ancestor at scroll origin`, async ({ page }) => {
    await page.setViewportSize(scenario.viewport);
    await loadBoard(page, scenario.setup);
    const opponent = page.getByTestId("player-area-1");
    await expect(opponent.locator("[data-permanent-card]").first()).toBeVisible();
    if (scenario.setup.layout === "focused") {
      const rows = opponent.locator("[data-opponent-rows-scroller]");
      await expect(rows).toBeVisible();
      expect(await rows.evaluate((element) => element.scrollTop)).toBe(0);
    }
    // The split overview has no fitted rows (and no scroller): check every permanent there.
    const split = scenario.setup.layout === "split";
    const inline = scenario.inline ?? printed;
    // A focused layout mounts one opponent (the focused seat); the split overview mounts every opponent.
    const opponents = split ? scenario.setup.scene.seats - 1 : 1;
    // Presence invariant: every expected land and support card (and nothing else) is mounted and measured. Removing lands must fail here
    // instead of passing on whatever is left.
    const counts = await inlineCounts(page);
    expect(counts).toHaveLength(opponents);
    for (const count of counts) {
      if (split) expect(count.all).toBe(splitCards);
      else {
        expect(count.lands).toBe(inline.lands);
        expect(count.support).toBe(inline.support);
      }
    }
    if (inline.landsSummary && !split) {
      await expect(opponent.getByRole("button", { name: inline.landsSummary })).toBeVisible();
    }
    if (scenario.setup.scene.command) {
      // A split pane draws its own dock. The focused opponent's is drawn exactly once: under their
      // piles, or on a phone or a short window still in their area.
      if (split) await expect(opponent.locator("[data-command-dock]")).toBeVisible();
      else {
        await expect(page.locator('[data-command-dock="opponent"]')).toHaveCount(1);
        await expect(page.locator('[data-command-dock="opponent"]')).toBeVisible();
      }
    }
    const selector = split ? "[data-permanent-card]" : rowCards;
    const expectedReadings = opponents * (split ? splitCards : inline.lands + inline.support);
    await expect.poll(async () => {
      const readings = await paintedOverflow(page, selector);
      expect(readings).toHaveLength(expectedReadings);
      return Math.max(...readings.map((reading) => reading.px));
    }).toBeLessThan(0.6);
    // The faces are readable, not collapsed to hide the clip.
    for (const card of await opponent.locator(selector).all()) {
      const box = await card.boundingBox();
      expect(box).not.toBeNull();
      expect(box!.height).toBeGreaterThan(18);
      expect(box!.width).toBeGreaterThan(12);
    }
  });
}

test("a Battle above the lands keeps Card Size and scrolls: lands are reachable at the bottom of the band", async ({ page }) => {
  await page.setViewportSize(ipad);
  await loadBoard(page, { ...base, scene: { seats: 2, battle: true }, display: "art_crop", log: "open" });
  const opponent = page.getByTestId("player-area-1");
  const rows = opponent.locator("[data-opponent-rows-scroller]");
  await expect(opponent.locator("[data-permanent-card]").filter({ hasText: "Invasion of Kamigawa" }).first()).toBeVisible();
  await expect.poll(async () => {
    // Scrolled on each try: the rows are still being fitted after the first paint, which can move the end of the band.
    await rows.evaluate((element) => { element.scrollTop = element.scrollHeight; });
    const readings = await paintedOverflow(page, "[data-opponent-paint-row='lands'] [data-permanent-card]");
    // All four printed lands are mounted and measured (an empty list must not pass as "inside").
    expect(readings).toHaveLength(printed.lands);
    return Math.max(...readings.map((reading) => reading.px));
  }, {
    message: "after scrolling the band to its end, every land is inside it",
  }).toBeLessThan(0.6);
});
