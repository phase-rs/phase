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

function boardState(seats: 2 | 3 | 4) {
  const objects = Array.from({ length: seats }, (_, seat) => [
    ...landKeys.map((key, index) => boardObject(key, 100 + seat * 20 + index, seat, { tapped: seat !== 0 })),
    boardObject("grizzly bears", 110 + seat * 20, seat),
    boardObject("sol ring", 111 + seat * 20, seat),
  ]).flat();
  return {
    ...nativeDefaults,
    rng_seed: 1, turn_number: 3, active_player: 0, phase: "PreCombatMain",
    players: Array.from({ length: seats }, (_, id) => ({ ...nativePlayerDefaults, id, library: [], hand: [], graveyard: [] })),
    seat_order: Array.from({ length: seats }, (_, id) => id),
    objects: Object.fromEntries(objects.map((object) => [object.id, object])),
    battlefield: objects.map((object) => object.id),
    stack: [], exile: [], command_zone: [], next_object_id: 1000,
    priority_player: 0, priority_passes: [],
    waiting_for: { type: "Priority", data: { player: 0 } },
    priority_passing_modes: { 0: "FullControl" },
  };
}

async function loadBoard(page: Page, {
  seats, display, tapRotation, log,
}: { seats: 2 | 3 | 4; display: "art_crop" | "full_card"; tapRotation: "mtga" | "classic"; log: "open" | "closed" }) {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ display, tapRotation, log }) => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", multiplayerBoardLayout: "focused", multiplayerSplitLayoutNudgeDismissed: true,
        animationSpeedMultiplier: 0, masterVolume: 0, sfxVolume: 0, musicVolume: 0,
        battlefieldCardDisplay: display, tapRotation, logPanelLastChoice: log,
        cardPreviewMode: "side", boardBackground: "none", nativeEngineEnabled: false,
        priorityPassingMode: "FullControl",
      },
    }));
  }, { display, tapRotation, log });
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(boardState(seats)));
  await page.getByRole("button", { name: "Load", exact: true }).click();
  await expect(page.getByTestId("player-area-0")).toBeVisible();
}

const cases = [
  // Howard's screenshot: iPad-class landscape, art-crop faces, two seats.
  ...(["art_crop", "full_card"] as const).flatMap((display) =>
    (["mtga", "classic"] as const).flatMap((tapRotation) => [
      { name: `iPad 1024x768 log open, 2 seats, ${display}, ${tapRotation}`, viewport: { width: 1024, height: 768 }, seats: 2 as const, display, tapRotation, log: "open" as const },
      { name: `iPad 1024x768 log closed, 2 seats, ${display}, ${tapRotation}`, viewport: { width: 1024, height: 768 }, seats: 2 as const, display, tapRotation, log: "closed" as const },
      // More seats leave the focused opponent a shorter band.
      { name: `desktop 1440x900, 3 seats focused, ${display}, ${tapRotation}`, viewport: { width: 1440, height: 900 }, seats: 3 as const, display, tapRotation, log: "closed" as const },
    ])),
  { name: "phone 390x844, 2 seats, full_card, mtga", viewport: { width: 390, height: 844 }, seats: 2 as const, display: "full_card" as const, tapRotation: "mtga" as const, log: "closed" as const },
  { name: "phone 844x390, 2 seats, full_card, mtga", viewport: { width: 844, height: 390 }, seats: 2 as const, display: "full_card" as const, tapRotation: "mtga" as const, log: "closed" as const },
];

for (const scenario of cases) {
  test(`${scenario.name}: every tapped opponent land is painted inside the rows' scrollport at scroll origin`, async ({ page }) => {
    await page.setViewportSize(scenario.viewport);
    await loadBoard(page, scenario);
    // Dismiss the first-run priority nudge when it is shown; it is not part of the board.
    await page.getByRole("button", { name: "Dismiss", exact: true }).click({ timeout: 1500 }).catch(() => undefined);
    const opponent = page.getByTestId("player-area-1");
    const rows = opponent.locator("[data-opponent-rows-scroller]");
    await expect(rows).toBeVisible();
    const lands = opponent.locator("[data-opponent-paint-row='lands'] [data-permanent-card]");
    await expect(lands).toHaveCount(4);
    expect(await rows.evaluate((element) => element.scrollTop)).toBe(0);
    // The rotated painted node, not its layout slot: getBoundingClientRect
    // includes the tap transform. Poll so the fit can settle after layout.
    const overflow = () => rows.evaluate((viewport) => {
      const band = viewport.getBoundingClientRect();
      return Array.from(viewport.querySelectorAll("[data-opponent-paint-row='lands'] [data-permanent-card]")).map((card) => {
        const rect = card.getBoundingClientRect();
        return {
          id: card.getAttribute("data-permanent-card"),
          top: Math.max(0, band.top - rect.top), bottom: Math.max(0, rect.bottom - band.bottom),
          left: Math.max(0, band.left - rect.left), right: Math.max(0, rect.right - band.right),
        };
      });
    });
    await expect.poll(async () => Math.max(...(await overflow()).flatMap((edges) => [edges.top, edges.bottom, edges.left, edges.right]))).toBeLessThan(0.6);
    // The face is readable, not collapsed to hide the clip.
    for (const card of await lands.all()) {
      const box = await card.boundingBox();
      expect(box).not.toBeNull();
      expect(box!.height).toBeGreaterThan(30);
      expect(box!.width).toBeGreaterThan(30);
    }
  });
}
