// The page callbacks below run in the browser; the Node project this spec is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
/// <reference lib="es2024.promise" />
import { readFileSync } from "node:fs";
import { expect, test, type Locator, type Page } from "@playwright/test";
import type { GameState, Keyword, KeywordView, LocalMutationRequest } from "../src/adapter/types";
import { buildKeywordViews } from "../src/test/factories/keywordViews";
import { openOnlineFixture } from "./onlineGameFixture";

// Keyword markers and status pills on the battlefield. The Load Game State tests
// use the real WASM adapter and its keyword projection; the reconnect test drives
// the real WebSocket adapter. Names, costs, types, stats and Oracle text are printed.
//
// Viewer (seat 0) controls Serra Angel (printed Flying and Vigilance), Wall of
// Omens (printed Defender, nothing granted) and Akroma's Memorial, which grants
// flying, first strike, vigilance, trample, haste and protection from black and
// from red. So Serra Angel mixes printed and granted keywords, the Wall's
// granted list is the Memorial's whole list, which the engine projects.
// Every opponent controls a Grizzly Bears that Disrupt Decorum goaded for seat 0.
const envelope: unknown = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8"));
if (!envelope || typeof envelope !== "object" || !("data" in envelope)
  || !envelope.data || typeof envelope.data !== "object" || !("state" in envelope.data)
  || !envelope.data.state || typeof envelope.data.state !== "object") {
  throw new Error("StateUpdate contract fixture has no state");
}
const nativeDefaults = envelope.data.state;
const objectContract: unknown = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/game_object.json", import.meta.url), "utf8"));
if (!objectContract || typeof objectContract !== "object" || Array.isArray(objectContract)) {
  throw new Error("GameObject contract fixture is not an object");
}
const nativeObjectDefaults = objectContract;
if (!("players" in nativeDefaults) || !Array.isArray(nativeDefaults.players)) {
  throw new Error("StateUpdate contract fixture has no players");
}
const playerContract: unknown = nativeDefaults.players[0];
if (!playerContract || typeof playerContract !== "object" || Array.isArray(playerContract)) {
  throw new Error("StateUpdate contract fixture has no player defaults");
}
const nativePlayerDefaults = playerContract;

const GRANTED = [
  "Flying", "FirstStrike", "Vigilance", "Trample", "Haste",
  { Protection: { Color: "Black" } }, { Protection: { Color: "Red" } },
];
const noAbilities = { abilities: [], triggers: [], replacements: [] };

function printedCard(shard: string, key: string) {
  const rows = readFileSync(new URL(`../../crates/engine/tests/fixtures/integration_cards/${shard}.jsonl`, import.meta.url), "utf8");
  const row = rows.split("\n").find((line) => line.startsWith(`{"key":"${key}",`));
  if (!row) throw new Error(`Missing printed fixture: ${key}`);
  const { card } = JSON.parse(row) as { card: {
    name: string; mana_cost: object; card_type: object; oracle_text: string;
    power: { value: number } | null; toughness: { value: number } | null;
    loyalty: string | null; defense: string | null; keywords: unknown[];
    abilities: unknown[]; triggers: unknown[]; static_abilities: unknown[]; replacements: unknown[];
  } };
  return { ...card, power: card.power?.value ?? null, toughness: card.toughness?.value ?? null };
}

const opalescenceText = "Each other non-Aura enchantment is a creature in addition to its other types and has base power and base toughness each equal to its mana value.";
const database = {
  forest: {
    name: "Forest", mana_cost: { type: "NoCost" },
    card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Forest"] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {G}.)",
    ...noAbilities, static_abilities: [], keywords: [],
  },
  mountain: {
    name: "Mountain", mana_cost: { type: "NoCost" },
    card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Mountain"] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {R}.)",
    ...noAbilities, static_abilities: [], keywords: [],
  },
  island: {
    name: "Island", mana_cost: { type: "NoCost" },
    card_type: { supertypes: ["Basic"], core_types: ["Land"], subtypes: ["Island"] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: "({T}: Add {U}.)",
    ...noAbilities, static_abilities: [], keywords: [],
  },
  isamaru: {
    name: "Isamaru, Hound of Konda", mana_cost: { type: "Cost", generic: 0, shards: ["White"] },
    card_type: { supertypes: ["Legendary"], core_types: ["Creature"], subtypes: ["Dog"] },
    power: "2", toughness: "2", loyalty: null, defense: null, oracle_text: null,
    ...noAbilities, static_abilities: [], keywords: [],
  },
  "serra angel": {
    name: "Serra Angel", mana_cost: { type: "Cost", generic: 3, shards: ["White", "White"] },
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Angel"] },
    power: "4", toughness: "4", loyalty: null, defense: null, oracle_text: "Flying, vigilance",
    ...noAbilities, static_abilities: [], keywords: ["Flying", "Vigilance"],
  },
  "wall of omens": {
    name: "Wall of Omens", mana_cost: { type: "Cost", generic: 1, shards: ["White"] },
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Wall"] },
    power: "0", toughness: "4", loyalty: null, defense: null,
    oracle_text: "Defender\nWhen this creature enters, draw a card.",
    ...noAbilities, static_abilities: [], keywords: ["Defender"],
  },
  "grizzly bears": {
    name: "Grizzly Bears", mana_cost: { type: "Cost", generic: 1, shards: ["Green"] },
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Bear"] },
    power: "2", toughness: "2", loyalty: null, defense: null, oracle_text: null,
    ...noAbilities, static_abilities: [], keywords: [],
  },
  "vile bile": {
    name: "Vile Bile", mana_cost: { type: "Cost", generic: 1, shards: ["Black"] },
    card_type: { supertypes: [], core_types: ["Creature"], subtypes: ["Ooze"] },
    // The engine stores integer stats; printed Vile Bile is 2½/2½.
    power: "2", toughness: "2", loyalty: null, defense: null,
    oracle_text: "Whenever a player's skin or fingernail touches this creature, that player loses 2 life.",
    ...noAbilities, static_abilities: [], keywords: [],
    triggers: [{
      mode: "Touched",
      execute: {
        kind: "Spell",
        effect: { type: "LoseLife", amount: { type: "Fixed", value: 2 }, target: { type: "TriggeringPlayer" } },
        cost: null, sub_ability: null, duration: null, description: null, target_prompt: null, condition: null,
        optional_targeting: false, optional: false, forward_result: false,
      },
      valid_card: { type: "SelfRef" }, origin: null, destination: null, trigger_zones: ["Battlefield"],
      phase: null, optional: false, damage_kind: "Any", secondary: false, valid_target: { type: "Player" },
      valid_source: null, description: "Whenever a player's skin or fingernail touches ~, that player loses 2 life.",
      constraint: null, condition: null, batched: false,
    }],
  },
  "akroma's memorial": {
    name: "Akroma's Memorial", mana_cost: { type: "Cost", generic: 7, shards: [] },
    card_type: { supertypes: ["Legendary"], core_types: ["Artifact"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: "Creatures you control have flying, first strike, vigilance, trample, haste, and protection from black and from red.",
    ...noAbilities,
    static_abilities: [{
      mode: "Continuous",
      affected: { type: "Typed", type_filters: ["Creature"], controller: "You", properties: [] },
      modifications: GRANTED.map((keyword) => ({ type: "AddKeyword", keyword })),
      condition: null, affected_zone: null, effect_zone: null, active_zones: [], characteristic_defining: false,
      description: "Creatures you control have flying, first strike, vigilance, trample, haste, and protection from black and from red.",
    }],
    keywords: [],
  },
  "barbarian class": printedCard("b", "barbarian class"),
  opalescence: {
    name: "Opalescence", mana_cost: { type: "Cost", generic: 2, shards: ["White", "White"] },
    card_type: { supertypes: [], core_types: ["Enchantment"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null, oracle_text: opalescenceText,
    ...noAbilities, keywords: [],
    static_abilities: [{
      mode: "Continuous",
      affected: { type: "Typed", type_filters: ["Enchantment", { Non: { Subtype: "Aura" } }], controller: null, properties: [{ type: "Another" }] },
      modifications: [
        { type: "AddType", core_type: "Creature" },
        { type: "SetPowerDynamic", value: { type: "Ref", qty: { type: "ObjectManaValue", scope: { type: "Recipient" } } } },
        { type: "SetToughnessDynamic", value: { type: "Ref", qty: { type: "ObjectManaValue", scope: { type: "Recipient" } } } },
      ],
      condition: null, affected_zone: null, effect_zone: null, active_zones: [], characteristic_defining: false,
      description: opalescenceText,
    }],
  },
  "rogue's passage": {
    name: "Rogue's Passage", mana_cost: { type: "NoCost" },
    card_type: { supertypes: [], core_types: ["Land"], subtypes: [] },
    power: null, toughness: null, loyalty: null, defense: null,
    oracle_text: "{T}: Add {C}.\n{4}, {T}: Target creature can't be blocked this turn.",
    ...noAbilities, static_abilities: [], keywords: [],
  },
  "benevolent blessing": printedCard("b", "benevolent blessing"),
  "flickering ward": printedCard("f", "flickering ward"),
  "black knight": printedCard("b", "black knight"),
  "mother of runes": printedCard("m", "mother of runes"),
  "deadeye navigator": printedCard("d", "deadeye navigator"),
  "invasion of kamigawa": {
    name: "Invasion of Kamigawa", mana_cost: { type: "Cost", generic: 3, shards: ["Blue"] },
    card_type: { supertypes: [], core_types: ["Battle"], subtypes: ["Siege"] },
    power: null, toughness: null, loyalty: null, defense: "4",
    oracle_text: "(As a Siege enters, choose an opponent to protect it. You and others can attack it. When it's defeated, exile it, then cast it transformed.)\nWhen this Siege enters, tap target artifact or creature an opponent controls and put a stun counter on it. (If a permanent with a stun counter would become untapped, remove one from it instead.)",
    ...noAbilities, static_abilities: [], keywords: [],
  },
  "lightning bolt": printedCard("l", "lightning bolt"),
  plains: printedCard("p", "plains"),
  "silver knight": printedCard("s", "silver knight"),
  "apostle's blessing": printedCard("a", "apostle's blessing"),
  "marchesa, the black rose": printedCard("m", "marchesa, the black rose"),
} as const;
type CardKey = keyof typeof database;
const identities: Record<CardKey, { cardId: number; color: string[] }> = {
  forest: { cardId: 1, color: [] },
  "serra angel": { cardId: 2, color: ["White"] },
  "wall of omens": { cardId: 3, color: ["White"] },
  "grizzly bears": { cardId: 4, color: ["Green"] },
  "akroma's memorial": { cardId: 5, color: [] },
  mountain: { cardId: 6, color: [] },
  island: { cardId: 7, color: [] },
  isamaru: { cardId: 8, color: ["White"] },
  "barbarian class": { cardId: 9, color: ["Red"] },
  "vile bile": { cardId: 10, color: ["Black"] },
  opalescence: { cardId: 11, color: ["White"] },
  "rogue's passage": { cardId: 12, color: [] },
  "deadeye navigator": { cardId: 13, color: ["Blue"] },
  "invasion of kamigawa": { cardId: 14, color: ["Blue"] },
  "lightning bolt": { cardId: 15, color: ["Red"] },
  "benevolent blessing": { cardId: 16, color: ["White"] },
  "flickering ward": { cardId: 17, color: ["White"] },
  "black knight": { cardId: 18, color: ["Black"] },
  "mother of runes": { cardId: 19, color: ["White"] },
  plains: { cardId: 20, color: [] },
  "silver knight": { cardId: 21, color: ["White"] },
  "apostle's blessing": { cardId: 22, color: ["White"] },
  "marchesa, the black rose": { cardId: 23, color: ["Blue", "Black", "Red"] },
};

const SERRA = 101;
const WALL = 102;
const MEMORIAL = 103;
const bearOf = (seat: number) => 110 + seat;
const SERRA_PILE = 300;
const OPPONENT_MEMORIAL = 306;
const MOUNTAIN_FAN = 310;
const BARBARIAN_CLASS = 320;
const SERRA_PRINTED_REF = { oracle_id: "4b7ac066-e5c7-43e6-9e7e-2739b24a905d", face_name: "Serra Angel" };

function boardObject(key: CardKey, id: number, owner: number, zone: "Battlefield" | "Library" | "Command" | "Hand", overrides: Record<string, unknown> = {}) {
  const card = database[key];
  const identity = identities[key];
  const power = card.power === null ? null : Number(card.power);
  const toughness = card.toughness === null ? null : Number(card.toughness);
  const defense = card.defense === null ? null : Number(card.defense);
  return {
    ...nativeObjectDefaults,
    id, card_id: identity.cardId, owner, controller: owner, zone,
    name: card.name, base_name: card.name,
    card_types: card.card_type, base_card_types: card.card_type,
    mana_cost: card.mana_cost, base_mana_cost: card.mana_cost,
    power, base_power: power, toughness, base_toughness: toughness,
    loyalty: card.loyalty, base_loyalty: card.loyalty,
    defense, base_defense: defense,
    color: identity.color, base_color: identity.color,
    keywords: card.keywords, base_keywords: card.keywords,
    abilities: card.abilities, base_abilities: card.abilities,
    trigger_definitions: card.triggers, base_trigger_definitions: card.triggers,
    static_definitions: card.static_abilities, base_static_definitions: card.static_abilities,
    replacement_definitions: card.replacements, base_replacement_definitions: card.replacements,
    counters: {},
    timestamp: 1,
    entered_battlefield_turn: 0,
    ...overrides,
  };
}

const libraries = [0, 1, 2, 3, 4, 5].map((seat) => Array.from({ length: 20 }, (_, index) =>
  boardObject("forest", (seat < 4 ? 200 : 500) + seat * 20 + index, seat, "Library")));

/** The viewer's creatures hold Memorial's keywords on top of their printed ones. */
function granted(printed: readonly unknown[]) {
  return { keywords: [...printed, ...GRANTED.filter((keyword) => !printed.includes(keyword))] };
}

function boardState(seats: 2 | 4 | 6, tapSerra: boolean, crowded: boolean, counted = false, mountainFan = false, tokenCopies = false, withClass = false) {
  const opponents = Array.from({ length: seats - 1 }, (_, index) => index + 1);
  // Put a land row and a commander alongside the counted creature in the narrow split pane.
  const commanders = seats === 6 ? [boardObject("isamaru", 410, 1, "Command", { is_commander: true })] : [];
  const objects = [
    boardObject("serra angel", SERRA, 0, "Battlefield", { ...granted(database["serra angel"].keywords), tapped: tapSerra }),
    boardObject("wall of omens", WALL, 0, "Battlefield", granted(database["wall of omens"].keywords)),
    boardObject("akroma's memorial", MEMORIAL, 0, "Battlefield"),
    ...(withClass ? [boardObject("barbarian class", BARBARIAN_CLASS, 0, "Battlefield", { class_level: 3 })] : []),
    ...(mountainFan ? Array.from({ length: 3 }, (_, index) =>
      boardObject("mountain", MOUNTAIN_FAN + index, 0, "Battlefield", { tapped: true })) : []),
    ...(crowded || counted ? Array.from({ length: 5 }, (_, index) =>
      boardObject("serra angel", SERRA_PILE + index, 1, "Battlefield", {
        goaded_by: [0],
        ...(counted && {
          ...granted(database["serra angel"].keywords), tapped: tapSerra,
          base_characteristics_initialized: true, base_controller: 1,
        }),
        ...(tokenCopies && {
          is_token: true, display_source: "Card",
          printed_ref: SERRA_PRINTED_REF, base_printed_ref: SERRA_PRINTED_REF,
        }),
      })) : []),
    ...(counted ? [boardObject("akroma's memorial", OPPONENT_MEMORIAL, 1, "Battlefield", {
      base_characteristics_initialized: true, base_controller: 1,
    })] : []),
    ...Array.from({ length: crowded ? 84 : counted && seats === 4 ? 6 : seats === 6 ? 4 : 0 }, (_, index) =>
      boardObject("grizzly bears", 400 + index, 1, "Battlefield", {
        goaded_by: [0], counters: { P1P1: index + 1 },
        ...(counted && { base_characteristics_initialized: true, base_controller: 1 }),
      })),
    ...(!crowded ? opponents.filter(seat => !counted || seat !== 1).map((seat) =>
      boardObject("grizzly bears", bearOf(seat), seat, "Battlefield", { goaded_by: [0] })) : []),
    ...(seats === 6 ? (["forest", "mountain", "island"] as const).map((key, index) => boardObject(key, 411 + index, 1, "Battlefield")) : []),
    ...commanders,
    ...libraries.slice(0, seats).flat(),
  ];
  return {
    ...nativeDefaults,
    // The current printed fixtures omit entry_onset only for WhenFollowed.
    ability_onset_record: "Recorded",
    rng_seed: 1,
    players: libraries.slice(0, seats).map((library, id) => ({
      ...nativePlayerDefaults, id, library: library.map((object) => object.id), hand: [],
    })),
    seat_order: Array.from({ length: seats }, (_, id) => id),
    objects: Object.fromEntries(objects.map((object) => [object.id, object])),
    battlefield: objects.filter((object) => object.zone === "Battlefield").map((object) => object.id),
    ...(commanders.length ? { command_zone: commanders.map((commander) => commander.id) } : {}),
    next_object_id: seats === 6 ? 700 : 500,
    stack: [],
    waiting_for: { type: "Priority", data: { player: 0 } },
    turn_number: 2,
    priority_passing_modes: { 0: "FullControl" },
    ring_bearer: { 0: SERRA },
  };
}

async function loadBoard(page: Page, seats: 2 | 4 | 6, { display = "full_card", tapRotation = "mtga", tapSerra = false, crowded = false, counted = false, mountainFan = false, tokenCopies = false, withClass = false, withVileBile = false, language = "en", customize }: {
  display?: "art_crop" | "full_card"; tapRotation?: "mtga" | "classic"; tapSerra?: boolean; crowded?: boolean; counted?: boolean; mountainFan?: boolean; tokenCopies?: boolean; withClass?: boolean; withVileBile?: boolean;
  language?: "en" | "de";
  customize?: (state: { objects: Record<number, object>; battlefield: number[]; players: object[] } & Pick<GameState, "dungeon_progress">) => void;
} = {}) {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.addInitScript(({ display, tapRotation, split, mountainFan, withVileBile, language }) => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 41,
      state: {
        language, cardSize: "medium", multiplayerBoardLayout: split ? "split" : "focused",
        multiplayerSplitLayoutNudgeDismissed: true, animationSpeedMultiplier: 0,
        dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
        battlefieldCardDisplay: display, tapRotation,
        cardPreviewMode: "side", boardBackground: "none", nativeEngineEnabled: false,
        priorityPassingMode: "FullControl",
        ...(withVileBile && { unCardActionsEnabled: true }),
        // The right-aligned lands cell puts Mountain's top-left corner below Serra's row.
        ...(mountainFan && { flexLayout: { activePreset: "custom", landSupportRatio: 0.53, cellAlign: { lands: "end" } } }),
      },
    }));
  }, { display, tapRotation, split: crowded || counted && seats > 2, mountainFan, withVileBile, language });
  await page.goto("/");
  await page.getByRole("button", { name: language === "de" ? "Spielzustand laden" : "Load Game State", exact: true }).click();
  const state = boardState(seats, tapSerra, crowded, counted, mountainFan, tokenCopies, withClass);
  if (withVileBile) {
    state.objects[bearOf(1)] = boardObject("vile bile", bearOf(1), 1, "Battlefield", granted([]));
    state.objects[OPPONENT_MEMORIAL] = boardObject("akroma's memorial", OPPONENT_MEMORIAL, 1, "Battlefield");
    state.battlefield.push(OPPONENT_MEMORIAL);
  }
  customize?.(state);
  await page.getByRole("textbox").fill(JSON.stringify(withVileBile
    ? { ...state, un_actions: { enabled_players: [0, 1] } }
    : state));
  // A mouse left on Load would rest on whichever card appears there.
  await page.mouse.move(0, 0);
  await page.getByRole("button", { name: language === "de" ? "Laden" : "Load", exact: true }).press("Enter");
  await expect(page.getByTestId("player-area-0")).toBeVisible();
}

const card = (page: Page, id: number): Locator => page.locator(`[data-permanent-card="${id}"]`);
const keywordTrigger = (page: Page, id: number): Locator => card(page, id).locator("[data-keyword-badge]").first();
const statusTrigger = (page: Page, id: number): Locator => card(page, id).locator("[data-status-badge]").first();
const markerPanel = (page: Page, kind: "Keywords" | "Statuses", name: string, role: "dialog" | "tooltip" = "dialog"): Locator =>
  page.getByRole(role, { name: `${kind} of ${name}`, exact: true });

async function expectShrunkSeat(pane: Locator) {
  await expect.poll(() => pane.evaluate((area) => {
    const live = area.querySelector<HTMLElement>(":scope > .flex-col");
    if (!live || area.querySelector("[data-seat-hold]")) return false;
    const { width } = live.getBoundingClientRect();
    return width > 0 && width < live.offsetWidth - 1;
  }), { message: "the live seat must paint smaller than its layout, without a still picture" }).toBe(true);
}

async function expectMountainUnderSerra(page: Page) {
  await expect.poll(() => card(page, MOUNTAIN_FAN).evaluate((mountain, id) => {
    const face = document.querySelector(`[data-permanent-card="${id}"]`)?.getBoundingClientRect();
    const land = mountain.getBoundingClientRect();
    return !!face && land.top + land.height / 2 > face.bottom
      && Math.min(land.right, face.right) - Math.max(land.left, face.left) > 0.5;
  }, SERRA), { message: "the first Mountain must sit below and horizontally overlap Serra's face" }).toBe(true);
}

test("the sword on a counted, attacked Siege takes a mouse click as a spell target", { tag: "@smoke" }, async ({ page }) => {
  const [siege, otherSiege, attacker, bolt, mountain] = [330, 331, 332, 333, 334];
  await page.setViewportSize({ width: 1920, height: 1080 });
  await loadBoard(page, 2, {
    customize: (state) => {
      // Seat 1 protects both of seat 0's Sieges. Seat 0 has declared one attack and has priority.
      for (const id of [siege, otherSiege]) {
        state.objects[id] = boardObject("invasion of kamigawa", id, 0, "Battlefield", {
          chosen_attributes: [{ type: "Player", value: 1 }], counters: { defense: 4 },
        });
      }
      Object.assign(state.objects[bearOf(1)], { tapped: true, counters: { stun: 2 } });
      state.objects[attacker] = boardObject("grizzly bears", attacker, 0, "Battlefield", { tapped: true });
      state.objects[mountain] = boardObject("mountain", mountain, 0, "Battlefield", { tapped: true });
      state.objects[bolt] = boardObject("lightning bolt", bolt, 0, "Hand", { entered_battlefield_turn: null });
      state.battlefield.push(siege, otherSiege, attacker, mountain);
      Object.assign(state.players[0], {
        hand: [bolt],
        mana_pool: { mana: [{ color: "Red", source_id: mountain, pip_id: 1, snow: false, restrictions: [] }] },
      });
      Object.assign(state, {
        phase: "DeclareAttackers",
        combat: {
          attackers: [{ object_id: attacker, defending_player: 1, attack_target: { type: "Battle", data: siege } }],
          attacked_permanents: { [attacker]: { object_id: siege, incarnation: 0 } },
          attacked_permanent_kinds: { [attacker]: "Battle" },
          blocker_assignments: {}, blocker_to_attacker: {}, blockers_declared_by: [],
          pending_blocker_declaration_events: [], damage_assignments: {},
          first_strike_done: false, damage_step_index: null, pending_damage: [], regular_damage_done: false,
        },
      });
    },
  });

  // Expanding the fan puts the collapse count on the attacked first card.
  await page.getByRole("button", { name: "Expand Invasion of Kamigawa group" }).click();
  const target = card(page, siege);
  const untargeted = card(page, otherSiege);
  await expect(target.locator("..").getByRole("button", { name: "Collapse Invasion of Kamigawa group" })).toHaveText("×2");
  const sword = target.getByTitle("Attacked by 1 creature");
  await expect(sword).toBeVisible();
  await expect(target.getByText("defense x4", { exact: true })).toBeVisible();
  await expect(untargeted.getByText("defense x4", { exact: true })).toBeVisible();
  await page.locator(`[data-hand-card][data-object-id="${bolt}"]`).dblclick();
  await expect(target.locator("[data-card-affordance-highlight]")).toHaveClass(/ring-lime-300/);

  const point = await sword.evaluate((element) => {
    const box = element.getBoundingClientRect();
    const x = box.left + box.width / 2, y = box.top + box.height / 2;
    const hit = document.elementFromPoint(x, y);
    return { x, y, hitsSword: hit !== null && element.contains(hit), hitsCount: !!hit?.closest("[data-permanent-count]") };
  });
  expect(point).toMatchObject({ hitsSword: true, hitsCount: false });
  await page.mouse.click(point.x, point.y);
  await page.getByRole("button", { name: "Resolve", exact: true }).click();
  await expect(target.getByText("defense x1", { exact: true })).toBeVisible();
  await expect(untargeted.getByText("defense x4", { exact: true })).toBeVisible();
});

/** Device pixels of the marker with its drawing hidden and then shown, compared in the page. */
async function markerPaint(marker: Locator) {
  const drawing = marker.locator("[data-keyword-icon]");
  const shot = async (visibility: "hidden" | "visible") => {
    await drawing.evaluate((element, value) => { (element as SVGElement).style.visibility = value; }, visibility);
    return (await marker.screenshot()).toString("base64");
  };
  const shots = [await shot("hidden"), await shot("visible")];
  return marker.page().evaluate(async ([frameOnly, drawn]) => {
    const pixels = async (data: string) => {
      const image = await createImageBitmap(await (await fetch(`data:image/png;base64,${data}`)).blob());
      const context = new OffscreenCanvas(image.width, image.height).getContext("2d")!;
      context.drawImage(image, 0, 0);
      return context.getImageData(0, 0, image.width, image.height);
    };
    const before = await pixels(frameOnly), after = await pixels(drawn);
    const { width, height } = before;
    let gold = 0, goldChanged = 0, left = width, right = 0, top = height, bottom = 0;
    for (let i = 0; i < before.data.length; i += 4) {
      const changed = [0, 1, 2].some((c) => Math.abs(before.data[i + c] - after.data[i + c]) > 24);
      // #f6c453, the granted frame.
      if ([0xf6, 0xc4, 0x53].every((value, c) => Math.abs(before.data[i + c] - value) <= 24)) {
        gold += 1;
        if (changed) goldChanged += 1;
      }
      if (changed) {
        const x = (i / 4) % width, y = Math.floor(i / 4 / width);
        left = Math.min(left, x); right = Math.max(right, x); top = Math.min(top, y); bottom = Math.max(bottom, y);
      }
    }
    // What the drawing covers, as shares of the marker: a missing shield would not reach this far.
    return { gold, goldChanged, width: (right - left + 1) / width, height: (bottom - top + 1) / height };
  }, shots);
}

/** The marker sizes at the floor and at the ceiling of its clamp. */
async function markerSizes(trigger: Locator): Promise<number[]> {
  // The strip's marker is one em: 11px is the floor of its clamp; the other size is its ceiling at this scale.
  const ceiling = await trigger.evaluate((element) => {
    const root = getComputedStyle(document.documentElement);
    return 24 * (Number.parseFloat(getComputedStyle(element).getPropertyValue("--deco-scale") || root.getPropertyValue("--screen-scale")) || 1);
  });
  expect(ceiling).toBeGreaterThan(24);
  return [11, ceiling];
}

/** The marker at the floor and at the ceiling of its size clamp: no gold changes under the drawing. */
async function expectWholeInFrame(trigger: Locator, marker: Locator) {
  for (const size of await markerSizes(trigger)) {
    await test.step(`${size}px marker`, async () => {
      await trigger.evaluate((element, px) => { (element as HTMLElement).style.fontSize = `${px}px`; }, size);
      await expect.poll(async () => Math.round((await marker.boundingBox())!.width)).toBe(Math.round(size));
      const paint = await markerPaint(marker);
      expect(paint.gold).toBeGreaterThan(0);
      expect(paint.goldChanged).toBe(0);
      expect(paint.width).toBeGreaterThan(0.35);
      expect(paint.height).toBeGreaterThan(0.45);
    });
  }
}

/** How many white pixels the drawing paints, and which sit beyond the outer edge of the gold diamond. */
async function whiteDrawingPixels(marker: Locator) {
  const drawing = marker.locator("[data-keyword-icon]");
  const shot = async (visibility: "hidden" | "visible") => {
    await drawing.evaluate((element, value) => { (element as SVGElement).style.visibility = value; }, visibility);
    return (await marker.screenshot()).toString("base64");
  };
  const shots = [await shot("hidden"), await shot("visible")];
  return marker.page().evaluate(async ([frameOnly, drawn]) => {
    const pixels = async (data: string) => {
      const image = await createImageBitmap(await (await fetch(`data:image/png;base64,${data}`)).blob());
      const context = new OffscreenCanvas(image.width, image.height).getContext("2d")!;
      context.drawImage(image, 0, 0);
      return context.getImageData(0, 0, image.width, image.height);
    };
    const before = await pixels(frameOnly), after = await pixels(drawn);
    const { width, height } = before;
    const outside: [number, number][] = [];
    let white = 0;
    for (let i = 0; i < before.data.length; i += 4) {
      const changed = [0, 1, 2].some((c) => Math.abs(before.data[i + c] - after.data[i + c]) > 24);
      // The drawing is white; the gold frame and dark field are not.
      if (!changed || Math.min(after.data[i], after.data[i + 1], after.data[i + 2]) < 200) continue;
      white += 1;
      const x = (i / 4) % width, y = Math.floor(i / 4 / width);
      // The marker's 32-unit grid: a 2-unit stroke centred on |x - 16| + |y - 16| = 15
      // reaches sqrt(2) farther along both axes at its outer edge.
      const gridX = ((x + 0.5) / width) * 32, gridY = ((y + 0.5) / height) * 32;
      if (Math.abs(gridX - 16) + Math.abs(gridY - 16) > 15 + Math.SQRT2) outside.push([x, y]);
    }
    return { white, outside };
  }, shots);
}

test.describe("a granted quality shield", () => {
  test.use({ deviceScaleFactor: 4 });

  test("stays whole inside an unbroken gold frame at the smallest and largest marker", async ({ page }) => {
    const [knight, blessing, plains] = [340, 341, 342];
    await page.setViewportSize({ width: 3840, height: 2160 });
    await loadBoard(page, 2, {
      customize: (state) => {
        state.objects[knight] = boardObject("silver knight", knight, 0, "Battlefield");
        state.objects[plains] = boardObject("plains", plains, 0, "Battlefield", { tapped: true });
        state.objects[blessing] = boardObject("apostle's blessing", blessing, 0, "Hand", { entered_battlefield_turn: null });
        for (const id of [SERRA, WALL, MEMORIAL]) delete state.objects[id];
        state.battlefield = state.battlefield.filter((id) => ![SERRA, WALL, MEMORIAL].includes(id)).concat(knight, plains);
        Object.assign(state.players[0], {
          hand: [blessing],
          mana_pool: { mana: [1, 2].map((pip_id) => ({ color: "White", source_id: plains, pip_id, snow: false, restrictions: [] })) },
        });
      },
    });
    await page.locator(`[data-hand-card][data-object-id="${blessing}"]`).dblclick();
    // Silver Knight is the only legal target; the {W/P} symbol asks how to pay.
    await page.getByRole("button", { name: "Pay", exact: true }).click();
    await page.getByRole("button", { name: "Resolve", exact: true }).click();
    await page.getByRole("button", { name: /artifacts/i }).click();

    const trigger = keywordTrigger(page, knight);
    const marker = trigger.locator('[data-marker-shape="diamond"]');
    await expect(marker).toBeVisible();
    await page.mouse.move(0, 0);
    await expectWholeInFrame(trigger, marker);
  });

  test("holds for a filled colored shield too", async ({ page }) => {
    const [bears, source] = [343, 344];
    await page.setViewportSize({ width: 3840, height: 2160 });
    await loadBoard(page, 2, {
      customize: (state) => {
        state.objects[bears] = boardObject("grizzly bears", bears, 0, "Battlefield", { attachments: [source] });
        state.objects[source] = boardObject("benevolent blessing", source, 0, "Battlefield", {
          attached_to: { type: "Object", data: bears }, chosen_attributes: [{ type: "Color", value: "Black" }], timestamp: 2,
        });
        for (const id of [SERRA, WALL, MEMORIAL]) delete state.objects[id];
        state.battlefield = [bears, source, bearOf(1)];
        Object.assign(state, { next_timestamp: 3, ring_bearer: {} });
      },
    });
    // The attached Aura has its own strip inside the host, so the host's is picked by name.
    const trigger = card(page, bears).getByRole("button", { name: "Keywords of Grizzly Bears", exact: true });
    const marker = trigger.locator('[data-marker-shape="diamond"]');
    await expect(marker).toBeVisible();
    await expectWholeInFrame(trigger, marker);
  });
});

test.describe("a granted ordinary keyword", () => {
  test.use({ deviceScaleFactor: 4 });

  test("keeps the Dethrone crown inside the diamond's outer edge", async ({ page }) => {
    const [bears, marchesa] = [345, 346];
    await page.setViewportSize({ width: 3840, height: 2160 });
    await loadBoard(page, 2, {
      customize: (state) => {
        state.objects[bears] = boardObject("grizzly bears", bears, 0, "Battlefield");
        state.objects[marchesa] = boardObject("marchesa, the black rose", marchesa, 0, "Battlefield", { timestamp: 2 });
        for (const id of [SERRA, WALL, MEMORIAL]) delete state.objects[id];
        state.battlefield = [bears, marchesa, bearOf(1)];
        Object.assign(state, { next_timestamp: 3, ring_bearer: {} });
      },
    });
    const trigger = keywordTrigger(page, bears);
    const marker = trigger.locator('[data-marker-shape="diamond"]');
    await expect(marker).toBeVisible();
    await page.mouse.move(0, 0);
    // The crown already touches the gold line without an offset, so only the outer edge is checked.
    for (const size of await markerSizes(trigger)) {
      await test.step(`${size}px marker`, async () => {
        await trigger.evaluate((element, px) => { (element as HTMLElement).style.fontSize = `${px}px`; }, size);
        await expect.poll(async () => Math.round((await marker.boundingBox())!.width)).toBe(Math.round(size));
        const drawn = await whiteDrawingPixels(marker);
        // An invisible crown would leave nothing outside the diamond either.
        expect(drawn.white).toBeGreaterThan(0);
        expect(drawn.outside).toEqual([]);
      });
    }
  });
});

test("hovering Serra Angel's keywords shows only their list and the face still previews", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await loadBoard(page, 2);
  const trigger = keywordTrigger(page, SERRA);
  const tooltip = markerPanel(page, "Keywords", "Serra Angel", "tooltip");
  const preview = page.locator("[data-card-preview]");
  await trigger.hover();
  await expect(tooltip).toBeVisible();
  await expect(preview).toHaveCount(0);
  await card(page, SERRA).hover();
  await expect(preview).toBeVisible();
  await trigger.hover();
  await expect(tooltip).toBeVisible();
  await expect(preview).toHaveCount(0);
  await tooltip.hover();
  await expect(preview).toHaveCount(0);
});

// The list hangs a few pixels off its marker, with a strip of the card's face in between.
test("the pointer crosses between Serra Angel's keywords and their list without a preview in passing", async ({ page }) => {
  await page.clock.install();
  await page.setViewportSize({ width: 1920, height: 1080 });
  await loadBoard(page, 2);
  const trigger = keywordTrigger(page, SERRA);
  const tooltip = markerPanel(page, "Keywords", "Serra Angel", "tooltip");
  const preview = page.locator("[data-card-preview]");
  await trigger.hover();
  await expect(tooltip).toBeVisible();
  const from = (await trigger.boundingBox())!;
  const to = (await tooltip.boundingBox())!;
  // The marker's middle, clear of the list's rounded corner.
  const x = from.x + from.width / 2;
  const onTrigger = from.y + 3;
  const onList = to.y + to.height - 3;
  const between = (to.y + to.height + from.y) / 2;
  expect(from.y - (to.y + to.height)).toBeGreaterThan(4);
  const surfaceAt = (y: number) => page.evaluate(([px, py]) => {
    const hit = document.elementFromPoint(px, py);
    return hit?.closest("[data-marker-list]") ? "list" : hit?.closest("[data-keyword-badge]") ? "marker"
      : hit?.closest("[data-permanent-card]") ? "face" : "elsewhere";
  }, [x, y] as const);
  // A preview that opens late is closed again within a second: look early and late.
  const noPreviewFor = async (ms: number) => {
    await page.clock.runFor(Math.min(ms, 300));
    await expect(preview).toHaveCount(0);
    if (ms > 300) {
      await page.clock.runFor(ms - 300);
      await expect(preview).toHaveCount(0);
    }
  };
  // Stop the page's clock: a slow runner cannot stretch a crossing past the list's closing
  // grace, and nothing can open after an assertion has looked. Plain mouse moves from here
  // on, as they do not wait for the page's frames.
  await page.clock.pauseAt(await page.evaluate(() => Date.now() + 10_000));
  await page.clock.runFor(2000);
  await expect(tooltip).toBeVisible();
  await expect(preview).toHaveCount(0);

  expect([await surfaceAt(onTrigger), await surfaceAt(between), await surfaceAt(onList)]).toEqual(["marker", "face", "list"]);
  await page.mouse.move(x, onTrigger);
  await page.mouse.move(x, between);
  await noPreviewFor(60);
  await page.mouse.move(x, onList);
  await noPreviewFor(1000);
  await expect(tooltip).toBeVisible();

  await page.mouse.move(x, between);
  await noPreviewFor(60);
  await page.mouse.move(x, onTrigger);
  await noPreviewFor(1000);
  await expect(tooltip).toBeVisible();

  // Resting on the strip is hovering the card.
  await page.mouse.move(x, between);
  await page.clock.runFor(1000);
  await expect(preview).toBeVisible();
});

const SIZES = [
  { name: "desktop 1920x1080", width: 1920, height: 1080, seats: 2 },
  { name: "four seats 1440x900", width: 1440, height: 900, seats: 4 },
  { name: "iPad landscape 1024x768", width: 1024, height: 768, seats: 4 },
] as const;

for (const size of SIZES) {
  test.describe(size.name, () => {
    test.beforeEach(async ({ page }) => {
      await page.setViewportSize({ width: size.width, height: size.height });
      await loadBoard(page, size.seats);
    });

    test("a card with printed and granted keywords shows two markers and the rest as +N, in engine order", async ({ page }) => {
      const trigger = keywordTrigger(page, SERRA);
      await expect(trigger).toBeVisible();
      // Seven keywords on one card: Flying and Vigilance printed, five granted.
      await expect(trigger.locator("[data-marker-shape]")).toHaveCount(2);
      await expect(trigger.locator("[data-marker-shape]").first()).toHaveAttribute("data-marker-shape", "circle");
      await expect(trigger).toContainText("+5");
      const box = (await trigger.boundingBox())!;
      const face = (await card(page, SERRA).boundingBox())!;
      // Straddles the left edge, stays within three cells of the face's height.
      expect(box.x).toBeLessThan(face.x);
      expect(box.x + box.width).toBeGreaterThan(face.x);
      expect(box.y).toBeGreaterThanOrEqual(face.y);
      expect(box.y + box.height).toBeLessThanOrEqual(face.y + face.height);
      expect(box.width).toBeGreaterThanOrEqual(10.5);
    });

    test("hover lists every keyword as printed or granted, with the granting source", async ({ page }) => {
      const trigger = keywordTrigger(page, SERRA);
      await trigger.hover();
      const tooltip = markerPanel(page, "Keywords", "Serra Angel", "tooltip");
      await expect(tooltip).toBeVisible();
      const rows = tooltip.getByRole("listitem");
      await expect(rows).toHaveCount(7);
      await expect(rows.nth(0)).toContainText("Flying");
      await expect(rows.nth(0)).toContainText("Printed");
      await expect(rows.nth(1)).toContainText("Vigilance");
      await expect(rows.nth(1)).toContainText("Printed");
      await expect(rows.nth(2)).toContainText("First Strike");
      await expect(rows.nth(2)).toContainText("Granted");
      await expect(rows.nth(2)).toContainText("Akroma's Memorial");
      // Two different protection qualities stay two rows with their own text.
      await expect(rows.nth(5)).toContainText("from black");
      await expect(rows.nth(6)).toContainText("from red");
      const panel = (await tooltip.boundingBox())!;
      expect(panel.x).toBeGreaterThanOrEqual(0);
      expect(panel.y).toBeGreaterThanOrEqual(0);
      expect(panel.x + panel.width).toBeLessThanOrEqual(size.width);
      expect(panel.y + panel.height).toBeLessThanOrEqual(size.height);
    });

    test("a mixed strip draws a granted diamond, names its source, and the panel pins, then closes with Escape", async ({ page }) => {
      const trigger = keywordTrigger(page, WALL);
      await expect(trigger.locator("[data-marker-shape]").first()).toHaveAttribute("data-marker-shape", "circle");
      await expect(trigger.locator("[data-marker-shape]").nth(1)).toHaveAttribute("data-marker-shape", "diamond");
      await trigger.click();
      const dialog = markerPanel(page, "Keywords", "Wall of Omens");
      await expect(dialog).toBeVisible();
      await expect(dialog).toBeFocused();
      await expect(dialog.getByRole("listitem").first()).toContainText("Defender");
      await expect(dialog.getByRole("listitem").first()).toContainText("Printed");
      await expect(dialog.getByRole("listitem").nth(1)).toContainText("Granted");
      await expect(dialog.getByRole("listitem").nth(1)).toContainText("Akroma's Memorial");
      await page.keyboard.press("Escape");
      await expect(dialog).toHaveCount(0);
      await expect(trigger).toBeFocused();
    });

    test("an opponent's goaded creature shows its status pill and lists who goaded it", async ({ page }) => {
      const trigger = statusTrigger(page, bearOf(1));
      await expect(trigger).toBeVisible();
      await expect(trigger).toContainText("Goaded");
      await trigger.click();
      const dialog = markerPanel(page, "Statuses", "Grizzly Bears");
      // Seat 0 is the viewer: named "You", not by its engine id.
      await expect(dialog).toContainText("Goaded by You");
      await expect(dialog).not.toContainText("players 0");
      const pill = (await trigger.locator("[data-permanent-status=goaded]").boundingBox())!;
      const face = (await card(page, bearOf(1)).boundingBox())!;
      expect(pill.y).toBeGreaterThanOrEqual(face.y - 0.5);
      expect(pill.y + pill.height).toBeLessThanOrEqual(face.y + face.height + 0.5);
    });

    test("the Ring-bearer appears as one status pill", async ({ page }) => {
      await expect(statusTrigger(page, SERRA)).toContainText("Ring-bearer");
      // One element on the card names the Ring at all: the pill. The old corner
      // badge (text "Ring", title = its tooltip) would make it two.
      await expect(card(page, SERRA).getByText(/ring/i)).toHaveCount(1);
      await expect(card(page, SERRA).locator("[title]").filter({ hasText: /ring/i })).toHaveCount(0);
    });

    // Real hit-testing, not bounding boxes: a row that clips a pill, a card or
    // sibling painted over a marker, or a trigger switched to pointer-events:none
    // all show up as another element answering at the pill's own points.
    test("every marker and pill answers a pointer at its centre and edges, not the row or a neighbour", async ({ page }) => {
      const pairs = [
        { trigger: keywordTrigger(page, SERRA), attribute: "data-keyword-badge" },
        { trigger: keywordTrigger(page, WALL), attribute: "data-keyword-badge" },
        { trigger: statusTrigger(page, SERRA), attribute: "data-status-badge" },
        { trigger: statusTrigger(page, bearOf(1)), attribute: "data-status-badge" },
      ];
      for (const { trigger, attribute } of pairs) {
        await expect(trigger).toBeVisible();
        const answers = await trigger.evaluate((element, attr) => {
          const box = element.getBoundingClientRect();
          const inset = 2;
          const cx = box.left + box.width / 2;
          const cy = box.top + box.height / 2;
          // Centre and the middle of each edge: pills are rounded, so their corners are not theirs.
          const points = [
            [cx, cy], [box.left + inset, cy], [box.right - inset, cy], [cx, box.top + inset], [cx, box.bottom - inset],
          ];
          return points.map(([x, y]) => document.elementFromPoint(x, y)?.closest(`[${attr}]`) === element);
        }, attribute);
        expect(answers).toEqual([true, true, true, true, true]);
      }
    });
  });
}

test("crossing a keyword list over Vile Bile's face does not touch it again", async ({ page }) => {
  type TouchObservation = { touchMessages: number };
  await page.addInitScript(() => {
    const observed = window as unknown as TouchObservation;
    observed.touchMessages = 0;
    type PostArguments = [message: unknown, options?: Transferable[] | StructuredSerializeOptions];
    const send = Worker.prototype.postMessage as (...args: PostArguments) => void;
    Worker.prototype.postMessage = function (this: Worker, ...args: PostArguments) {
      send.apply(this, args);
      if (JSON.stringify(args[0])?.includes('"TouchObject"')) observed.touchMessages++;
    };
  });
  const touchCount = () => page.evaluate(() => {
    const observed = window as unknown as TouchObservation;
    return observed.touchMessages;
  });
  await page.setViewportSize({ width: 1366, height: 768 });
  await loadBoard(page, 2, { withVileBile: true });

  const bile = card(page, bearOf(1));
  await expect(bile).toHaveAttribute("data-un-touch-object-id", String(bearOf(1)));
  const trigger = keywordTrigger(page, bearOf(1));
  await expect(trigger).toBeVisible();
  const [face, badge] = await Promise.all([bile.boundingBox(), trigger.boundingBox()]);
  if (!face || !badge) throw new Error("Vile Bile or its marker has no bounding box");
  const marker = {
    x: (Math.max(face.x, badge.x) + Math.min(face.x + face.width, badge.x + badge.width)) / 2,
    y: (Math.max(face.y, badge.y) + Math.min(face.y + face.height, badge.y + badge.height)) / 2,
  };
  expect(await trigger.evaluate((el, { x, y }) => el.contains(document.elementFromPoint(x, y)), marker)).toBe(true);
  expect(await touchCount()).toBe(0);
  await page.mouse.move(marker.x, marker.y);
  const panel = markerPanel(page, "Keywords", "Vile Bile", "tooltip");
  await expect(panel).toBeVisible();
  await expect(page.locator("[data-stack-entry]").first()).toBeVisible();
  expect(
    await trigger.evaluate((el, { x, y }) => el.contains(document.elementFromPoint(x, y)), marker),
    "The marker point must still hit the trigger after the stack panel opens",
  ).toBe(true);

  const list = await panel.boundingBox();
  if (!list) throw new Error("Keyword list has no bounding box");
  const left = Math.max(face.x, list.x);
  const right = Math.min(face.x + face.width, list.x + list.width);
  const top = Math.max(face.y, list.y);
  const bottom = Math.min(face.y + face.height, list.y + list.height);
  expect(right).toBeGreaterThan(left);
  expect(bottom).toBeGreaterThan(top);
  const onList = { x: (left + right) / 2, y: (top + bottom) / 2 };
  expect(await panel.evaluate((el, { x, y }) => el.contains(document.elementFromPoint(x, y)), onList)).toBe(true);
  await page.mouse.move(onList.x, onList.y);
  await page.mouse.move(marker.x, marker.y);
  expect(await touchCount()).toBe(1);

  const empty = await page.getByTestId("player-area-1").evaluate((seat, y) => {
    const box = seat.getBoundingClientRect();
    for (let x = box.left + 12; x < box.right - 12; x += 12) {
      const hit = document.elementFromPoint(x, y);
      if (hit && seat.contains(hit) && !hit.closest("[data-permanent-card]")) return { x, y };
    }
    return null;
  }, face.y + face.height / 2);
  if (!empty) throw new Error("No empty board point next to Vile Bile");
  await page.mouse.move(empty.x, empty.y);
  await page.mouse.move(marker.x, marker.y);
  await expect.poll(touchCount).toBe(2);
  const bileTriggers = page.locator('[data-stack-entry]:not([data-stack-departing])[aria-label^="Vile Bile,"]');
  await expect.poll(() => bileTriggers.evaluateAll((entries) => entries.reduce(
    (count, entry) => count + (entry.getAttribute("data-grouped-ids")?.split(" ").length ?? 1), 0,
  ))).toBe(2);
  // Two rendered triggers can still precede a queued third touch.
  await page.waitForTimeout(200);
  expect(await touchCount()).toBe(2);
});

for (const pointer of ["mouse", "finger"] as const) {
  test.describe(pointer, () => {
    test.use({ hasTouch: pointer === "finger" });

    test("expanding Vile Bile's fan by its count does not touch a card", async ({ page }) => {
      type TouchObservation = { touchTargets: number[]; lastPointerOver: string | null };
      await page.addInitScript(() => {
        const observed = window as unknown as TouchObservation;
        observed.touchTargets = [];
        observed.lastPointerOver = null;
        window.addEventListener("pointerover", ({ target }) => {
          const card = target instanceof Element ? target.closest("[data-permanent-card]") : null;
          observed.lastPointerOver = card?.getAttribute("data-un-touch-object-id") ?? null;
        }, { capture: true });
        type PostArguments = [message: unknown, options?: Transferable[] | StructuredSerializeOptions];
        const send = Worker.prototype.postMessage as (...args: PostArguments) => void;
        Worker.prototype.postMessage = function (this: Worker, ...args: PostArguments) {
          send.apply(this, args);
          const message = args[0] as { type?: string; request?: LocalMutationRequest } | null;
          const command = message?.type === "mutateLocal" ? message.request?.command : undefined;
          if (command?.kind === "action" && command.action.type === "UnAction") {
            const action = command.action.data.action;
            if (action.type === "TouchObject") observed.touchTargets.push(action.data.target.object_id);
          }
        };
      });
      const touchTargets = () => page.evaluate(() => (window as unknown as TouchObservation).touchTargets);
      const bileIds = [330, 331] as const;
      // At smaller viewports the stack's rules-text bubble can cover the point
      // where the mouse rests.
      await page.setViewportSize({ width: 1920, height: 1080 });
      await loadBoard(page, 2, {
        withVileBile: true,
        customize: (state) => {
          for (const id of bileIds) {
            state.objects[id] = boardObject("vile bile", id, 0, "Battlefield", granted([]));
            state.battlefield.push(id);
          }
        },
      });

      const [anchor, front] = bileIds.map(id => card(page, id));
      for (const id of bileIds) await expect(card(page, id)).toHaveAttribute("data-un-touch-object-id", String(id));
      const count = page.getByRole("button", { name: "Expand Vile Bile group", exact: true });
      await expect(count).toHaveAttribute("data-permanent-count", "fan");
      await expect(count).toHaveText("×2");
      const [badge, firstFace] = await Promise.all([count.boundingBox(), anchor.boundingBox()]);
      if (!badge || !firstFace) throw new Error("Vile Bile's count or anchored face has no bounding box");
      const point = { x: badge.x + badge.width / 2, y: badge.y + badge.height / 2 };
      expect(point.x).toBeGreaterThan(firstFace.x);
      expect(point.x).toBeLessThan(firstFace.x + firstFace.width);
      expect(point.y).toBeGreaterThan(firstFace.y);
      expect(point.y).toBeLessThan(firstFace.y + firstFace.height);
      expect(await count.evaluate((el, { x, y }) => el.contains(document.elementFromPoint(x, y)), point)).toBe(true);
      const faceObstructions = '[data-permanent-count], [data-keyword-badge], [data-status-badge], [data-marker-list], [data-testid="stack-panel"]';

      if (pointer === "mouse") {
        const outside = { x: 1, y: point.y };
        expect(outside.x).toBeLessThan(firstFace.x);
        expect(await page.evaluate(({ x, y }) =>
          document.elementFromPoint(x, y)?.closest("[data-permanent-card], [data-staggered-group]") == null, outside)).toBe(true);
        await page.mouse.move(outside.x, outside.y);
        // One event from outside the fan to the badge; no intermediate face hit.
        await page.mouse.move(point.x, point.y, { steps: 1 });
        expect(await touchTargets()).toEqual([]);
        await page.mouse.down();
        expect(await touchTargets()).toEqual([]);
        await page.mouse.up();
      } else {
        expect(await touchTargets()).toEqual([]);
        await page.touchscreen.tap(point.x, point.y);
      }
      await expect(page.getByRole("button", { name: "Collapse Vile Bile group", exact: true })).toBeVisible();
      if (pointer === "mouse") {
        // Expanding the fan slides the first face under the still mouse: the browser reports it, and nothing is touched.
        await expect.poll(() => page.evaluate(() => (window as unknown as TouchObservation).lastPointerOver)).toBe(String(bileIds[0]));
        // A touch would reach the engine's worker shortly after the browser's report.
        await page.waitForTimeout(200);
        expect(await touchTargets()).toEqual([]);
        const moved = await anchor.evaluate((el, { point, faceObstructions }) => {
          const isOnFace = (x: number, y: number) => {
            const hit = document.elementFromPoint(x, y);
            return hit?.closest("[data-permanent-card]") === el && !hit.closest(faceObstructions);
          };
          if (!isOnFace(point.x, point.y)) return null;
          for (const step of [2, 4, 8]) {
            for (const [dx, dy] of [[step, 0], [-step, 0], [0, step], [0, -step]]) {
              if (isOnFace(point.x + dx, point.y + dy)) return { x: point.x + dx, y: point.y + dy };
            }
          }
          return null;
        }, { point, faceObstructions });
        if (!moved) throw new Error("The opened fan's first face is not under the still mouse and beside it");
        // Moving the mouse on that face does touch it.
        await page.mouse.move(moved.x, moved.y);
        await expect.poll(touchTargets).toEqual([bileIds[0]]);
        await expect(page.getByTestId("stack-panel")).toBeVisible();
      } else {
        expect(await touchTargets()).toEqual([]);
      }

      const facePoint = await front.evaluate(async (el, faceObstructions) => {
        const nextRect = () => {
          const { promise, resolve } = Promise.withResolvers<DOMRect>();
          requestAnimationFrame(() => resolve(el.getBoundingClientRect()));
          return promise;
        };
        const deadline = performance.now() + 5000;
        let previous = await nextRect();
        while (performance.now() < deadline) {
          const rect = await nextRect();
          const { x, y, width, height } = rect;
          if (x === previous.x && y === previous.y && width === previous.width && height === previous.height) {
            for (const row of [0.5, 0.25, 0.75]) {
              for (const column of [0.5, 0.25, 0.75]) {
                const point = { x: Math.round(x + width * column), y: Math.round(y + height * row) };
                const hit = document.elementFromPoint(point.x, point.y);
                if (hit?.closest("[data-permanent-card]") === el && !hit.closest(faceObstructions)) return point;
              }
            }
          }
          previous = rect;
        }
        throw new Error("No unobstructed point on the settled second Vile Bile face");
      }, faceObstructions);
      if (pointer === "mouse") await page.mouse.move(facePoint.x, facePoint.y);
      else await page.touchscreen.tap(facePoint.x, facePoint.y);
      await expect.poll(touchTargets).toEqual(pointer === "mouse" ? [...bileIds] : [bileIds[1]]);
    });
  });
}

test("Escape passes through hovered markers but is consumed by pinned or keyboard-focused markers", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await loadBoard(page, 2);
  const trigger = keywordTrigger(page, WALL);
  const dialog = markerPanel(page, "Keywords", "Wall of Omens");
  const tooltip = markerPanel(page, "Keywords", "Wall of Omens", "tooltip");
  const escapes = await page.evaluateHandle(() => {
    const observed = { count: 0 };
    window.addEventListener("keydown", (event) => {
      if (event.key === "Escape") observed.count++;
    });
    return observed;
  });
  const escapeCount = () => escapes.evaluate(({ count }) => count);
  const rehover = async () => {
    await page.mouse.move(0, 0);
    await trigger.hover();
    await expect(tooltip).toBeVisible();
  };

  await test.step("mouse unpin leaves hover-only Escape to the game", async () => {
    await trigger.click();
    await expect(dialog).toBeFocused();
    await trigger.click();
    await expect(dialog).toHaveCount(0);
    await expect(trigger).toBeFocused();
    await rehover();
    await page.keyboard.press("Escape");
    await expect(tooltip).toHaveCount(0);
    expect(await escapeCount()).toBe(1);
  });

  await test.step("pinned Escape restores mouse focus without claiming the next hover Escape", async () => {
    const before = await escapeCount();
    await trigger.click();
    await expect(dialog).toBeFocused();
    await page.keyboard.down("Escape");
    await expect(dialog).toHaveCount(0);
    await expect(tooltip).toHaveCount(0);
    await expect(trigger).toBeFocused();
    expect(await escapeCount()).toBe(before);
    await page.keyboard.up("Escape");
    await rehover();
    await page.keyboard.press("Escape");
    await expect(tooltip).toHaveCount(0);
    expect(await escapeCount()).toBe(before + 1);
  });

  await test.step("keyboard focus owns Escape through repeats, but not past keyup", async () => {
    const before = await escapeCount();
    await page.mouse.move(0, 0);
    await page.keyboard.press("Shift+Tab");
    await expect(trigger).not.toBeFocused();
    await page.keyboard.press("Tab");
    await expect(trigger).toBeFocused();
    await expect(tooltip).toBeVisible();
    await page.keyboard.down("Escape");
    await expect(tooltip).toHaveCount(0);
    await page.keyboard.down("Escape");
    expect(await escapeCount()).toBe(before);
    await page.keyboard.up("Escape");
    await page.keyboard.press("Escape");
    expect(await escapeCount()).toBe(before + 1);
  });
});

test("a reconnect closes the pinned marker panel and gates pointer and keyboard input", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  const state = boardState(2, false, false);
  const { promise: back, resolve: resume } = Promise.withResolvers<void>();
  const { sockets } = await openOnlineFixture(page, {
    ...state,
    // Playwright supplies these WebSocket frames without going through WASM.
    derived: {
      ...buildKeywordViews({
        [SERRA]: (state.objects[SERRA].keywords as Keyword[]).map((keyword, index): KeywordView => ({
          keyword,
          origin: index < 2 ? { kind: "printed" } : { kind: "granted", source_name: "Akroma's Memorial" },
        })),
      }),
      battlefield_statuses: {
        [SERRA]: [{ kind: "ring_bearer" }],
        [bearOf(1)]: [{ kind: "goaded", players: [0] }],
      },
    },
  }, { database, playerCount: 2, resume: back });
  const keyword = keywordTrigger(page, SERRA);
  const status = statusTrigger(page, bearOf(1));
  const panel = page.getByRole("dialog", { name: /^(?:Keywords|Statuses) of .+$/ });
  await expect(keyword).toBeVisible();
  await expect(status).toBeVisible();
  const centres = async () => {
    const result: Record<string, boolean> = {};
    for (const [name, trigger, attribute] of [
      ["keywords", keywordTrigger(page, SERRA), "data-keyword-badge"],
      ["statuses", statusTrigger(page, bearOf(1)), "data-status-badge"],
    ] as const) {
      result[name] = await trigger.evaluate((element, attr) => {
        const box = element.getBoundingClientRect();
        return Boolean(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2)?.closest(`[${attr}]`));
      }, attribute);
    }
    return result;
  };
  await expect.poll(centres).toEqual({ keywords: true, statuses: true });
  await keyword.press("Enter");
  await expect(panel).toBeVisible();
  await expect(panel).toBeFocused();
  await expect(panel.getByText("Flying", { exact: true })).toBeVisible();

  await sockets[0].close();
  const reconnecting = page.getByText(/^Reconnecting… \(attempt/);
  await expect(reconnecting).toBeVisible();
  await expect(panel).toHaveCount(0);
  await expect.poll(centres).toEqual({ keywords: false, statuses: false });
  for (const trigger of [keyword, status]) {
    await expect(trigger).toBeDisabled();
    await trigger.press("Enter");
    await trigger.press("Space");
    await expect(trigger).not.toBeFocused();
    await expect(trigger).toHaveAttribute("aria-expanded", "false");
    await expect(panel).toHaveCount(0);
  }

  resume();
  await expect(reconnecting).toBeHidden();
  await expect.poll(centres).toEqual({ keywords: true, statuses: true });
  await expect(panel).toHaveCount(0);
  for (const trigger of [keyword, status]) {
    await expect(trigger).toBeEnabled();
    await trigger.press("Enter");
    await expect(panel).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(panel).toHaveCount(0);
  }
});

test("a tapped card keeps its markers on the card and inside the viewport", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await loadBoard(page, 2, { tapRotation: "classic", tapSerra: true });
  const trigger = keywordTrigger(page, SERRA);
  const tappedCard = card(page, SERRA);
  await expect(tappedCard).toHaveAttribute("data-tap-angle", "90");
  await expect(trigger).toBeVisible();
  // The column is a child of the turned card, so it turns with it: the left-edge
  // column lies along a long edge of the landscape face as a row, straddling that
  // edge, and never leaves the face's span.
  await expect(async () => {
    const [box, face] = await Promise.all([trigger.boundingBox(), tappedCard.boundingBox()]);
    if (!box || !face) throw new Error("Marker trigger or card face has no bounding box");
    // Space the samples; the equality check, not the delay, decides readiness.
    await page.waitForTimeout(100);
    expect(await Promise.all([trigger.boundingBox(), tappedCard.boundingBox()])).toEqual([box, face]);
    expect(face.width).toBeGreaterThan(face.height);
    expect(box.width).toBeGreaterThan(box.height);
    expect(box.x).toBeGreaterThanOrEqual(face.x);
    expect(box.x + box.width).toBeLessThanOrEqual(face.x + face.width);
    const straddlesTop = box.y < face.y && box.y + box.height > face.y;
    const straddlesBottom = box.y < face.y + face.height && box.y + box.height > face.y + face.height;
    expect(straddlesTop !== straddlesBottom).toBe(true);
    expect(box.y).toBeGreaterThanOrEqual(0);
  }).toPass({ timeout: 5000 });
  await trigger.hover();
  await expect(markerPanel(page, "Keywords", "Serra Angel", "tooltip")).toBeVisible();
});

for (const [width, height] of [[1024, 768], [1920, 1080]] as const) {
  for (const display of ["art_crop", "full_card"] as const) {
    for (const tapRotation of [undefined, "mtga", "classic"] as const) {
      test(`${width}x${height} ${display}: the ${tapRotation ?? "upright"} gold pile count clears the keyword strip`, async ({ page }) => {
        await page.setViewportSize({ width, height });
        await loadBoard(page, 2, { display, tapRotation, tapSerra: tapRotation !== undefined, counted: true });
        const face = card(page, SERRA_PILE);
        const count = face.locator("..").getByRole("button", { name: "Expand Serra Angel group" });
        const strip = keywordTrigger(page, SERRA_PILE);
        const print = face.getByTestId("card-art-fallback");
        await expect(count).toHaveText("×5");
        await expect(count).toHaveCSS("color", "rgb(246, 196, 83)");
        await expect(strip.locator("[data-keyword-overflow]:visible")).toHaveText(/^\+[5-7]$/);
        await expect(face.locator("[data-permanent-pt]")).toBeVisible();
        await expect(face.locator("[data-permanent-status=goaded]")).toBeVisible();
        if (display === "full_card") await expect(print).toContainText("Flying");
        if (tapRotation) await expect(face).toHaveAttribute("data-tap-angle", tapRotation === "classic" ? "90" : "8");

        const problems = () => count.evaluate((badge, turned) => {
          const host = badge.previousElementSibling as HTMLElement;
          const at = badge.getBoundingClientRect();
          const frame = host.getBoundingClientRect();
          const zoom = host.currentCSSZoom;
          const out: string[] = [];
          if (!turned && (Math.abs(at.left - frame.left - 4 * zoom) > 0.75 || Math.abs(at.top - frame.top - 4 * zoom) > 0.75)) {
            out.push("count does not have a 4px face inset");
          }
          if (at.left < frame.left - 0.5 || at.top < frame.top - 0.5 || at.right > frame.right + 0.5 || at.bottom > frame.bottom + 0.5) {
            out.push("count hangs past the face");
          }
          if (turned) {
            // The face's bounding box includes empty corners after a small turn.
            // Bring each badge corner back into the face's local rectangle.
            const style = getComputedStyle(host);
            const centreX = frame.left + frame.width / 2;
            const centreY = frame.top + frame.height / 2;
            const width = parseFloat(style.width) * zoom;
            const height = parseFloat(style.height) * zoom;
            const angle = Number(host.dataset.tapAngle) * Math.PI / 180;
            const cos = Math.cos(angle), sin = Math.sin(angle);
            const corners = [[at.left, at.top], [at.left, at.bottom], [at.right, at.top], [at.right, at.bottom]];
            if (corners.some(([left, top]) => {
              const x = left - centreX, y = top - centreY;
              return Math.abs(x * cos + y * sin) > width / 2 + 0.75 || Math.abs(-x * sin + y * cos) > height / 2 + 0.75;
            })) out.push("count hangs past the tilted face");
          }
          const ring = badge.currentCSSZoom;
          const overlaps = (rect: DOMRect) => Math.min(at.right + ring, rect.right) - Math.max(at.left - ring, rect.left) > 0.5
            && Math.min(at.bottom + ring, rect.bottom) - Math.max(at.top - ring, rect.top) > 0.5;
          for (const selector of ["[data-keyword-badge]", "[data-permanent-status=goaded]", "[data-permanent-pt]"]) {
            const element = host.querySelector(selector);
            if (!element) out.push(`missing ${selector}`);
            else if (selector === "[data-keyword-badge]" ? Array.from(element.children).some(child => overlaps(child.getBoundingClientRect())) : overlaps(element.getBoundingClientRect())) {
              out.push(`overlaps ${selector}`);
            }
          }
          return out;
        }, tapRotation !== undefined);
        await expect.poll(problems).toEqual([]);
      });
    }
  }
}

for (const viewport of [
  { width: 1920, height: 1080 },
  { width: 1366, height: 1024 },
  { width: 844, height: 390 },
]) {
  test.describe(`marker text at ${viewport.width}×${viewport.height}`, () => {
    const touch = viewport.width !== 1920;
    test.use({ viewport, ...(touch && { hasTouch: true, isMobile: true, deviceScaleFactor: 2 }) });

    for (const display of ["art_crop", "full_card"] as const) {
      test(`${display}: overflow ink and status text fit their painted badges`, async ({ page }) => {
        await loadBoard(page, viewport.width === 1366 ? 4 : 2, {
          display, withClass: true, counted: true, mountainFan: true,
          customize: (state) => {
            const extra: Keyword[] = ["Deathtouch", "Lifelink", "Reach", "Menace"];
            Object.assign(state.objects[WALL], {
              base_keywords: ["Defender", ...extra],
              keywords: [...granted(["Defender"]).keywords, ...extra],
              is_suspected: true, goaded_by: [1],
            });
            for (let i = 1; i < 5; i++) Object.assign(state.objects[SERRA_PILE + i], { goaded_by: [] });
          },
        });
        await page.addStyleTag({ content: `
          * { font-family: "DejaVu Sans", sans-serif !important }
          [data-permanent-card="${WALL}"] > .permanent-status-lane { width: 60px }
          [data-permanent-card="${BARBARIAN_CLASS}"] > .permanent-status-lane { max-width: 22px }
        ` });
        await page.evaluate(async () => { await document.fonts.ready; });
        await expect.poll(() => page.evaluate(({ display, countedCard, checkPaintedFloor }) => {
          const problems: string[] = [];
          const canvas = document.createElement("canvas").getContext("2d")!;
          const range = document.createRange();
          const visible = (element: Element) => {
            const box = element.getBoundingClientRect();
            return box.width > 0 && box.height > 0 && getComputedStyle(element).visibility === "visible";
          };
          const contains = (outer: DOMRect, inner: DOMRect) =>
            inner.width > 0 && inner.height > 0 && inner.left >= outer.left - 0.5 && inner.right <= outer.right + 0.5
            && inner.top >= outer.top - 0.5 && inner.bottom <= outer.bottom + 0.5;
          const fontSize = (element: Element) => parseFloat(getComputedStyle(element).fontSize) * element.currentCSSZoom;
          const measureInk = (text: Element, paintScale = 1) => {
            range.selectNodeContents(text);
            const advance = range.getBoundingClientRect();
            const style = getComputedStyle(text);
            // Keep the Range's advance width and locate its baseline with the font metrics.
            canvas.font = `${style.fontWeight} 100px ${style.fontFamily}`;
            const metrics = canvas.measureText(text.textContent ?? "");
            const baseline = advance.top + advance.height * metrics.fontBoundingBoxAscent
              / (metrics.fontBoundingBoxAscent + metrics.fontBoundingBoxDescent);
            const scale = fontSize(text) * paintScale / 100;
            return {
              advance, baseline,
              top: baseline - metrics.actualBoundingBoxAscent * scale,
              bottom: baseline + metrics.actualBoundingBoxDescent * scale,
            };
          };
          const overflows = new Set<string>();
          for (const cell of Array.from<Element>(document.querySelectorAll(".permanent-keyword-trigger > span"))) {
            const text = cell.textContent?.trim() ?? "";
            if (!/^\+\d+$/.test(text) || !visible(cell)) continue;
            overflows.add(text);
            const box = cell.getBoundingClientRect();
            if (Math.abs(box.width - box.height) > 0.5) problems.push(`${text} is not round: ${box.width}×${box.height}`);
            const ring = cell.querySelector("svg circle");
            if (!ring) {
              problems.push(`${text} has no ring`);
              continue;
            }
            const attribute = (name: string) => parseFloat(ring.getAttribute(name)!);
            const radius = Math.min(box.width, box.height) * (attribute("r") - attribute("stroke-width") / 2) / 32;
            const { advance, top, bottom } = measureInk(cell.querySelector(".permanent-badge-text")!);
            const cx = (box.left + box.right) / 2;
            const cy = (box.top + box.bottom) / 2;
            const corner = Math.hypot(Math.max(cx - advance.left, advance.right - cx), Math.max(cy - top, bottom - cy));
            if (!(corner <= radius + 0.15)) problems.push(`${text} ink corner at ${corner}px exceeds inner radius ${radius}px`);
          }
          for (const text of ["+5", "+10"]) if (!overflows.has(text)) problems.push(`missing visible ${text}`);

          let sawIII = false;
          let sawCount = false;
          for (const pill of Array.from<Element>(document.querySelectorAll(".permanent-status-pill, .permanent-status-more"))) {
            if (!visible(pill)) continue;
            const style = getComputedStyle(pill);
            const scale = parseFloat(style.getPropertyValue("--status-paint-scale")) || 1;
            const face = pill.closest("[data-permanent-card]")!;
            const more = pill.classList.contains("permanent-status-more");
            const id = `${face.getAttribute("data-permanent-card")}: ${more ? "overflow" : pill.getAttribute("data-permanent-status")}`;
            const box = pill.getBoundingClientRect();
            if (more || !pill.closest('.permanent-status-paint[data-status-fit="tight"]')) {
              const borderScale = pill.currentCSSZoom * scale;
              const left = box.left + parseFloat(style.borderLeftWidth) * borderScale;
              const right = box.right - parseFloat(style.borderRightWidth) * borderScale;
              const top = box.top + parseFloat(style.borderTopWidth) * borderScale;
              const bottom = box.bottom - parseFloat(style.borderBottomWidth) * borderScale;
              const radius = (bottom - top) / 2;
              const cy = top + radius;
              for (const text of Array.from<Element>(pill.querySelectorAll(":scope > .permanent-badge-text"))) {
                if (!visible(text)) continue;
                const { advance, top: inkTop, baseline } = measureInk(text, scale);
                // Farthest of the four corners from the capsule's centre segment.
                // Stop at the baseline so descenders don't count against the cap ink.
                const dx = Math.max(0, left + radius - advance.left, advance.right - (right - radius));
                const dy = Math.max(cy - inkTop, baseline - cy);
                const corner = Math.hypot(dx, dy);
                if (!(advance.width > 0 && corner <= radius + 0.15)) {
                  problems.push(`${id} "${text.textContent}" ink corner at ${corner}px exceeds inner radius ${radius}px`);
                }
              }
            }
            if (more) continue;
            const tooSmall = (text: Element) => (checkPaintedFloor || scale === 1) && fontSize(text) * scale < 6.45;
            const name = face.querySelector("span.font-extrabold.truncate");
            const lane = pill.closest(".permanent-status-lane")!;
            if (!contains(lane.getBoundingClientRect(), box)) problems.push(`${id} extends past its lane`);
            const label = pill.querySelector(".permanent-status-label")!;
            if (visible(label)) {
              if (display === "art_crop" && (!name || fontSize(label) > fontSize(name) + 0.05)) {
                problems.push(`${id} word exceeds the painted card name size`);
              }
              range.selectNodeContents(label);
              // A Range includes font ascent/descent, not painted height.
              // Check the unwrapped advance against both the label and the pill.
              const advance = range.getBoundingClientRect();
              const labelBox = label.getBoundingClientRect();
              if (range.getClientRects().length !== 1 || advance.width <= 0
                || advance.left < Math.max(labelBox.left, box.left) - 0.5
                || advance.right > Math.min(labelBox.right, box.right) + 0.5) problems.push(`${id} word is cut or wrapped`);
            }
            const mark = Array.from<Element>(
              pill.querySelectorAll(".permanent-status-icon, .permanent-status-level-numeral, .permanent-status-counted-numeral"),
            ).find(visible);
            if (!mark || !contains(box, mark.getBoundingClientRect())) problems.push(`${id} has no whole icon or numeral`);
            const count = pill.querySelector(".permanent-status-count");
            if (count) {
              sawCount ||= face.getAttribute("data-permanent-card") === String(countedCard);
              if (!visible(count) || !contains(box, count.getBoundingClientRect()) || tooSmall(count)
                || (mark && count.getBoundingClientRect().left < mark.getBoundingClientRect().right - 0.5)) {
                problems.push(`${id} count is not legible beside its mark`);
              }
            }
            const numeral = Array.from<Element>(
              pill.querySelectorAll(".permanent-status-level-numeral, .permanent-status-counted-numeral"),
            ).find(visible);
            if (numeral) {
              sawIII ||= numeral.textContent === "III";
              const laneStyle = getComputedStyle(lane);
              const deco = parseFloat(laneStyle.getPropertyValue("--deco-scale") || laneStyle.getPropertyValue("--screen-scale"));
              const faceSize = name ? fontSize(name) : face.getBoundingClientRect().width * 0.085;
              const cap = Math.max(6.5, Math.min(11 * deco, faceSize));
              if (tooSmall(numeral) || fontSize(numeral) * scale > cap + 0.05
                || !contains(box, numeral.getBoundingClientRect())) problems.push(`${id} ${numeral.textContent} does not fit at its text size`);
            }
          }
          if (!sawIII) problems.push("missing visible Class numeral III");
          if (!sawCount) problems.push("missing visible count on the Serra Angel pile");
          return problems;
        }, { display, countedCard: SERRA_PILE, checkPaintedFloor: viewport.width >= 1366 })).toEqual([]);
      });
    }
  });
}

async function paintedBadgeInk(page: Page, text: Locator, badgeSelector: string) {
  const { clip, middle, outerBox } = await text.evaluate((node, selector) => {
    const badge = node.closest(selector)!;
    const box = badge.getBoundingClientRect();
    // Include room to detect ink painting outside the badge.
    const x = Math.max(0, Math.floor(box.left) - 4);
    const y = Math.max(0, Math.floor(box.top) - 4);
    return {
      clip: {
        x, y,
        width: Math.min(innerWidth, Math.ceil(box.right) + 4) - x,
        height: Math.min(innerHeight, Math.ceil(box.bottom) + 4) - y,
      },
      middle: box.top + box.height / 2,
      outerBox: { left: box.left, right: box.right, top: box.top, bottom: box.bottom },
    };
  }, badgeSelector);
  const shot = async () => (await page.screenshot({ clip, animations: "disabled", scale: "device" })).toString("base64");
  const painted = await shot();
  await text.evaluate((node) => node.classList.add("marker-ink-hidden"));
  const blank = await shot().finally(() => text.evaluate((node) => node.classList.remove("marker-ink-hidden")));
  return page.evaluate(async ({ painted, blank, clip, middle, outerBox }) => {
    const pixels = async (png: string) => {
      const image = new Image();
      image.src = `data:image/png;base64,${png}`;
      await image.decode();
      const canvas = new OffscreenCanvas(image.width, image.height);
      const ctx = canvas.getContext("2d")!;
      ctx.drawImage(image, 0, 0);
      return ctx.getImageData(0, 0, image.width, image.height);
    };
    const [on, off] = await Promise.all([pixels(painted), pixels(blank)]);
    const dpr = on.width / clip.width;
    let rows = 0;
    let columns = 0;
    const inkColumns = new Uint8Array(on.width);
    let first = on.height;
    let last = -1;
    let outsideOuterBox = false;
    for (let y = 0; y < on.height; y++) {
      const rowCenter = clip.y + (y + 0.5) / dpr;
      let ink = false;
      let solid = false;
      for (let x = 0; x < on.width; x++) {
        const i = (y * on.width + x) * 4;
        const rg = Math.abs(on.data[i] - off.data[i]) + Math.abs(on.data[i + 1] - off.data[i + 1]);
        if (rg + Math.abs(on.data[i + 2] - off.data[i + 2]) > 0) {
          ink = true;
          if (!inkColumns[x]) {
            inkColumns[x] = 1;
            columns++;
          }
          const columnCenter = clip.x + (x + 0.5) / dpr;
          outsideOuterBox ||= columnCenter < outerBox.left || columnCenter > outerBox.right
            || rowCenter < outerBox.top || rowCenter > outerBox.bottom;
        }
        solid ||= rg > 120;
      }
      if (ink) rows++;
      if (solid) {
        first = Math.min(first, y);
        last = y;
      }
    }
    // Ignore faint antialias fringes for the centre, but count them for clipping.
    return { rows, columns, outsideOuterBox, centerOffset: last < 0 ? null : clip.y + (first + last + 1) / (2 * dpr) - middle };
  }, { painted, blank, clip, middle, outerBox });
}

for (const viewport of [{ width: 844, height: 390 }, { width: 1920, height: 1080 }]) {
  test.describe(`painted badge text at ${viewport.width}×${viewport.height}`, () => {
    const touch = viewport.width === 844;
    test.use({ viewport, deviceScaleFactor: 2, ...(touch && { isMobile: true, hasTouch: true }) });

    for (const display of ["art_crop", "full_card"] as const) {
      test(`${display}: the +N ring is as even as an icon's`, async ({ page }) => {
        await loadBoard(page, 2, { display, counted: true });
        // Only the rings and their discs paint: a light card behind a gap, a glyph or a digit cannot pass for the ring.
        await page.addStyleTag({ content: `
          *, *::before, *::after { animation: none !important; transition: none !important; visibility: hidden !important; opacity: 1 !important }
          html, body { background: #000 !important }
          .permanent-keyword-overflow, .permanent-keyword-overflow::before,
          :is(.permanent-keyword-overflow, [data-marker-shape]) > svg, [data-marker-frame] { visibility: visible !important }
        ` });
        const cells = page.locator(".permanent-keyword-trigger > span");
        let overflows = 0;
        let icons = 0;
        for (const cell of await cells.all()) {
          const drawing = cell.locator("[data-marker-shape] > svg");
          const box = await (await drawing.count() ? drawing : cell).boundingBox();
          if (!box) continue;
          const text = (await cell.textContent())?.trim() ?? "";
          if (/^\+\d+$/.test(text)) overflows++;
          else if (await cell.locator("[data-marker-shape=circle]").count() > 0) icons++;
          else continue;
          const clip = { x: Math.floor(box.x) - 1, y: Math.floor(box.y) - 1, width: Math.ceil(box.width) + 3, height: Math.ceil(box.height) + 3 };
          const png = (await page.screenshot({ clip, animations: "disabled", scale: "device" })).toString("base64");
          const peaks = await page.evaluate(async ({ png, clip, box }) => {
            const image = new Image();
            image.src = `data:image/png;base64,${png}`;
            await image.decode();
            const canvas = new OffscreenCanvas(image.width, image.height);
            const ctx = canvas.getContext("2d")!;
            ctx.drawImage(image, 0, 0);
            const { data } = ctx.getImageData(0, 0, image.width, image.height);
            const dpr = image.width / clip.width;
            // The brightest pixel along each of eight rays, from well inside the ring to the drawing's edge.
            return Array.from({ length: 8 }, (_, i) => {
              let peak = 0;
              for (let r = 0.38; r <= 0.5; r += 0.01) {
                const x = Math.floor((box.x + box.width * (0.5 + r * Math.cos(i * Math.PI / 4)) - clip.x) * dpr);
                const y = Math.floor((box.y + box.height * (0.5 + r * Math.sin(i * Math.PI / 4)) - clip.y) * dpr);
                peak = Math.max(peak, data[(y * image.width + x) * 4 + 2]);
              }
              return peak;
            });
          }, { png, clip, box });
          // The stroke is #cbd5e1 on #080f20; under a device pixel wide it can lose up to half its light.
          expect(Math.min(...peaks), `${text || "icon"} ring, blue at eight angles: ${peaks}`).toBeGreaterThanOrEqual(110);
        }
        expect(overflows, "+N cells on the board").toBeGreaterThan(1);
        expect(icons, "round icons on the board").toBeGreaterThan(1);
      });

      for (const [language, ringName] of [["en", "Ring-bearer"], ["de", "Ringträger"]] as const) {
        test(`${display} (${language}): ink is centred and the Ring-bearer word is not clipped`, async ({ page }) => {
          await loadBoard(page, 2, {
            display, language, withClass: true, counted: true, mountainFan: true,
            customize: (state) => {
              const partner = 390;
              const passage = 391;
              for (let i = 1; i < 5; i++) Object.assign(state.objects[SERRA_PILE + i], { goaded_by: [] });
              // Four statuses exercise the pill's own +N, not just the keyword cell.
              Object.assign(state.objects[WALL], { is_suspected: true, goaded_by: [1], paired_with: partner, pair_controller: 0 });
              state.objects[partner] = boardObject("deadeye navigator", partner, 0, "Battlefield", { paired_with: WALL, pair_controller: 0 });
              state.objects[passage] = boardObject("rogue's passage", passage, 0, "Battlefield", { tapped: true });
              state.battlefield.push(partner, passage);
              Object.assign(state, {
                transient_continuous_effects: [{
                  id: 1, source_id: passage, source_name: "Rogue's Passage", public_source_name: "Rogue's Passage",
                  controller: 0, timestamp: 1, duration: "UntilEndOfTurn", affected: { type: "SpecificObject", id: WALL },
                  affected_recipient: { object_id: WALL, incarnation: 0 },
                  modifications: [{ type: "AddStaticMode", mode: "CantBeBlocked" }],
                }],
                next_continuous_effect_id: 2, next_timestamp: 2,
              });
            },
          });
          expect(await page.evaluate(() => CSS.supports("text-box", "trim-both cap alphabetic"))).toBe(true);
          await page.addStyleTag({ content: `
            *, *::before, *::after { animation: none !important; transition: none !important }
            * { font-family: "DejaVu Sans", sans-serif !important }
            /* The desktop full-card lane needs a small shrink to keep both marks and +2. */
            [data-permanent-card="${WALL}"] > .permanent-status-lane { width: ${!touch && display === "full_card" ? 30 : 60}px }
            [data-permanent-card="${BARBARIAN_CLASS}"] > .permanent-status-lane { max-width: 22px }
            ${touch && display === "full_card" ? `
              /* The default phone lane can only show the Ring icon. Give the word room for the ink check. */
              [data-permanent-card="${SERRA}"] > .permanent-status-lane { min-width: calc(9 * max(var(--status-text-floor), 1em)) }
            ` : ""}
            .marker-ink-hidden { color: transparent !important; text-shadow: none !important }
            .marker-ink-reference { line-height: 2 !important }
            .marker-ink-reference,
            :is(.permanent-status-pill, .permanent-status-paint, .permanent-status-trigger, .permanent-status-lane):has(.marker-ink-reference) {
              overflow: visible !important;
              clip-path: none !important;
            }
          ` });
          await page.evaluate(async () => { await document.fonts.ready; });
          const ring = card(page, SERRA).locator("[data-permanent-status=ring] .permanent-status-label");
          await expect(ring).toHaveText(ringName);
          await expect(ring).toBeVisible();

          const checkCentre = async (text: Locator, badge: string, name: string) => {
            const { centerOffset } = await paintedBadgeInk(page, text, badge);
            expect(centerOffset, `${name} paints measurable ink`).not.toBeNull();
            expect(Math.abs(centerOffset!), `${name} ink offset in CSS px`).toBeLessThanOrEqual(1);
          };
          for (const [kind, selector, badge] of [
            ["gold count", ".permanent-count-badge > span, .permanent-count-badge:not(:has(> span))", ".permanent-count-badge"],
            ["keyword +N", ".permanent-keyword-overflow > span", ".permanent-keyword-overflow"],
            ["pill count", ".permanent-status-count", ".permanent-status-pill"],
            ["pill numeral", ".permanent-status-level-numeral, .permanent-status-counted-numeral", ".permanent-status-pill"],
            ["pill +N", ".permanent-status-more > span, .permanent-status-more:not(:has(> span))", ".permanent-status-more"],
          ]) {
            const texts = page.locator(selector).filter({ visible: true });
            await expect(texts.first(), kind).toBeVisible();
            for (const text of await texts.all()) await checkCentre(text, badge, `${kind} ${await text.textContent()}`);
          }

          for (const label of await page.locator(".permanent-status-label:visible").all()) {
            const word = await label.textContent();
            // Hide only the leading capital in the blank shot. The remainder
            // keeps its place, so descenders cannot move the measured centre.
            await label.evaluate((node) => {
              const range = document.createRange();
              range.setStart(node.firstChild!, 0);
              range.setEnd(node.firstChild!, 1);
              range.surroundContents(document.createElement("span"));
            });
            await checkCentre(label.locator("span"), ".permanent-status-pill", word ?? "");
            await label.evaluate((node) => {
              const capital = node.firstElementChild!;
              capital.replaceWith(...Array.from<ChildNode>(capital.childNodes));
              node.normalize();
            });
          }

          const normal = await paintedBadgeInk(page, ring, ".permanent-status-pill");
          await ring.evaluate((node) => node.classList.add("marker-ink-reference"));
          const whole = await paintedBadgeInk(page, ring, ".permanent-status-pill");
          expect(whole.rows, `${ringName} paints ink in the unclipped reference`).toBeGreaterThan(0);
          expect(normal.rows, `${ringName} retains all ink rows`).toBe(whole.rows);
          expect(normal.columns, `${ringName} retains all ink columns`).toBe(whole.columns);
          expect(normal.outsideOuterBox, `${ringName} ink stays inside the pill's outer box`).toBe(false);
        });
      }
    }
  });
}

for (const { width, height, display, seats, wide } of [
  { width: 1920, height: 1080, display: "full_card", seats: 2, wide: true },
  { width: 1024, height: 768, display: "full_card", seats: 4, wide: false },
  { width: 844, height: 390, display: "full_card", seats: 2, wide: false },
  { width: 844, height: 390, display: "art_crop", seats: 2, wide: false },
] as const) {
  test.describe(`${width}x${height} ${display}`, () => {
    if (width === 844) test.use({ hasTouch: true, isMobile: true });

    test("a Class level is fully painted in its status lane", async ({ page }) => {
      await page.setViewportSize({ width, height });
      await loadBoard(page, seats, { display, withClass: true });
      const pill = statusTrigger(page, BARBARIAN_CLASS).locator("[data-permanent-status=level]");
      const paint = pill.locator(".permanent-status-label:visible, .permanent-status-level-numeral:visible");
      await expect(paint).toHaveText(wide ? "Class level 3" : /^(Class level 3|III)$/);
      await expect(paint).toBeVisible();
      await expect.poll(() => paint.evaluate((text) => {
        const range = document.createRange();
        range.selectNodeContents(text);
        const bounds = text.getBoundingClientRect();
        const content = range.getBoundingClientRect();
        const pill = text.closest(".permanent-status-pill")!.getBoundingClientRect();
        const lane = text.closest(".permanent-status-lane")!.getBoundingClientRect();
        return range.getClientRects().length === 1 && content.width > 0
          && content.left >= bounds.left - 0.5 && content.right <= bounds.right + 0.5
          && [pill, lane].every((rect) => bounds.left >= rect.left - 0.5 && bounds.right <= rect.right + 0.5
            && bounds.top >= rect.top - 0.5 && bounds.bottom <= rect.bottom + 0.5);
      })).toBe(true);
    });
  });
}

test("a counted keyword strip drops cells only as its face gets shorter", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await loadBoard(page, 2, { display: "art_crop", counted: true });
  const face = card(page, SERRA_PILE);
  const strip = keywordTrigger(page, SERRA_PILE);
  const overflow = strip.locator("[data-keyword-overflow]:visible");
  for (const [height, glyphs, hidden] of [[68, 2, 5], [54, 1, 6], [44, 0, 7]]) {
    await face.locator("..").evaluate((slot, height) => {
      (slot as HTMLElement).style.setProperty("--art-crop-h", `${height}px`);
      (slot as HTMLElement).style.setProperty("--art-crop-w", `${height * 4 / 3}px`);
    }, height);
    await expect(strip.locator("[role=img]:visible")).toHaveCount(glyphs);
    await expect(overflow).toHaveText(`+${hidden}`);
  }
  await strip.focus();
  await strip.press("Enter");
  await expect(markerPanel(page, "Keywords", "Serra Angel").getByText("Flying", { exact: true })).toBeVisible();
});

test("a still split seat paints its counted keyword cells, status and count where the live seat did", async ({ page }) => {
  // At 1024×768 this seat fits without shrinking.
  await page.setViewportSize({ width: 1024, height: 600 });
  await loadBoard(page, 6, { counted: true });
  const pane = page.getByTestId("player-area-1");
  await expectShrunkSeat(pane);
  const strip = keywordTrigger(page, SERRA_PILE);
  await expect(strip.locator("[data-keyword-overflow]:visible")).toBeVisible();
  await expect(statusTrigger(page, SERRA_PILE).locator(".permanent-status-pill")).toBeVisible();

  // Start before the resize so even a one-frame hold is observed. Use the
  // shared DOM structure, not the lookup attributes that a still drops.
  const sampler = await pane.evaluateHandle((area) => {
    type MarkerRect = { label: string; rect: [number, number, number, number] };
    type Sample = { live: MarkerRect[]; still: MarkerRect[]; liveZoom: number };
    const content = area.querySelector<HTMLElement>(":scope > .flex-col")!;
    const paint = (root: Element) => {
      const strip = root.querySelector(".counted-keyword-strip");
      const face = strip?.parentElement;
      const nodes = [
        ...Array.from(strip?.querySelector("button")?.children ?? [], (cell) => ({
          label: cell.getAttribute("aria-label") ?? cell.textContent?.trim() ?? "", node: cell,
        })),
        { label: "Goaded pill", node: face?.querySelector(".permanent-status-pill") },
        { label: "Count", node: face?.nextElementSibling },
      ];
      return nodes.flatMap<MarkerRect>(({ label, node }) => {
        if (!node || !node.getClientRects().length) return [];
        const { x, y, width, height } = node.getBoundingClientRect();
        return [{ label, rect: [x, y, width, height] }];
      });
    };
    const { promise, resolve } = Promise.withResolvers<Sample | null>();
    let frame = 0;
    const timeout = window.setTimeout(() => {
      cancelAnimationFrame(frame);
      resolve(null);
    }, 5000);
    let livePaint = paint(content);
    const sample = () => {
      const still = area.querySelector(":scope > [data-seat-hold] > *");
      if (still) {
        window.clearTimeout(timeout);
        resolve({ live: livePaint, still: paint(still), liveZoom: Number(content.style.zoom || 1) });
      } else {
        livePaint = paint(content);
        frame = requestAnimationFrame(sample);
      }
    };
    frame = requestAnimationFrame(sample);
    return { promise };
  });
  // The pane's real ResizeObserver asks to relax after resizing; the fit
  // hook holds the picture while trying zoom 1 under it.
  await page.setViewportSize({ width: 1028, height: 600 });
  const sample = await sampler.evaluate(({ promise }) => promise);
  await sampler.dispose();
  if (!sample) throw new Error("The live fit did not create a still seat");
  expect(sample.liveZoom).toBe(1);
  const labels = sample.live.map(({ label }) => label);
  expect(labels).toEqual(expect.arrayContaining([expect.stringMatching(/^\+\d+$/), "Goaded pill", "Count"]));
  expect(labels.filter((label) => label.startsWith("+"))).toHaveLength(1);
  expect(sample.still.map(({ label }) => label)).toEqual(labels);
  for (const [index, { label, rect }] of sample.live.entries()) {
    const held = sample.still[index].rect;
    for (const [axis, value] of rect.entries()) expect(Math.abs(held[axis] - value), `${label} rectangle axis ${axis}`).toBeLessThanOrEqual(0.5);
  }
});

test("a five-token copy pile keeps its provenance label clear of the count and keyword column", async ({ browser, baseURL }) => {
  for (const viewport of [{ width: 1024, height: 768 }, { width: 844, height: 390 }]) {
    for (const display of ["full_card", "art_crop"] as const) {
      await test.step(`${viewport.width}x${viewport.height} ${display}`, async () => {
        const page = await browser.newPage({ baseURL, viewport, hasTouch: true, isMobile: true, serviceWorkers: "block" });
        try {
          await loadBoard(page, 2, { display, counted: true, tokenCopies: true });
          const face = card(page, SERRA_PILE);
          const count = face.locator("..").getByRole("button", { name: "Expand Serra Angel group" });
          const label = face.getByText("Token", { exact: true });
          const column = keywordTrigger(page, SERRA_PILE);
          await expect(count).toHaveText("×5");
          await expect(label).toBeVisible();
          await expect(column).toBeVisible();
          await expect(async () => {
            const [copy, badge, markers, bounds] = await Promise.all([label, count, column, face].map((item) => item.boundingBox()));
            if (!copy || !badge || !markers || !bounds) throw new Error("Missing token pile geometry");
            const intersects = (other: typeof copy) =>
              copy.x < other.x + other.width && other.x < copy.x + copy.width &&
              copy.y < other.y + other.height && other.y < copy.y + copy.height;
            expect(intersects(badge)).toBe(false);
            expect(intersects(markers)).toBe(false);
            expect(copy.x).toBeGreaterThanOrEqual(bounds.x - 0.5);
            expect(copy.y).toBeGreaterThanOrEqual(bounds.y - 0.5);
            expect(copy.y + copy.height).toBeLessThanOrEqual(bounds.y + bounds.height + 0.5);
          }).toPass({ timeout: 5000 });
        } finally {
          await page.close();
        }
      });
    }
  }
});

test.describe("coarse pointer", () => {
  test.use({ hasTouch: true, isMobile: true, viewport: { width: 1024, height: 768 } });

  test("phone fans and open piles keep their count hit area at the painted badge", async ({ page }) => {
    await page.setViewportSize({ width: 844, height: 390 });
    await loadBoard(page, 2, { display: "art_crop", counted: true, mountainFan: true });
    expect(await page.evaluate(() => [innerWidth, innerHeight, matchMedia("(pointer: coarse)").matches]))
      .toEqual([844, 390, true]);

    const beforeContent = (badge: Locator) => badge.evaluate((button) => getComputedStyle(button, "::before").content);
    const fan = page.getByRole("button", { name: "Expand Mountain group", exact: true });
    const pile = page.getByRole("button", { name: "Expand Serra Angel group", exact: true });
    expect(await beforeContent(fan)).toBe("none");
    expect(await beforeContent(pile)).toBe('""');
    await pile.tap();
    const collapse = page.getByRole("button", { name: "Collapse Serra Angel group", exact: true });
    expect(await beforeContent(collapse)).toBe("none");
  });

  test("tapping Serra Angel's keyword marker at 1024x768 pins its list without opening a card preview", async ({ page }) => {
    await loadBoard(page, 4);
    expect(await page.evaluate(() => [window.innerWidth, window.innerHeight])).toEqual([1024, 768]);
    // A touchscreen has no resting cursor; the earlier mouse clicks leave one over the board.
    await page.mouse.move(1024 - 2, 768 / 2);
    const preview = page.locator("[data-card-preview]");
    await expect(preview).toHaveCount(0);
    const previewWatch = await page.evaluateHandle(() => {
      let mounted = false;
      const observer = new MutationObserver((records) => {
        mounted ||= records.some(({ addedNodes }) => Array.from(addedNodes).some((node) =>
          node instanceof Element && (node.matches("[data-card-preview]") || node.querySelector("[data-card-preview]") !== null)));
      });
      observer.observe(document.body, { childList: true, subtree: true });
      return {
        async finish() {
          // Watch beyond the click so a short-lived preview cannot slip past the assertion.
          const { promise, resolve } = Promise.withResolvers<void>();
          setTimeout(resolve, 300);
          await promise;
          observer.disconnect();
          return mounted;
        },
      };
    });
    await keywordTrigger(page, SERRA).tap();
    const dialog = markerPanel(page, "Keywords", "Serra Angel");
    await expect(dialog).toBeFocused();
    await expect(dialog.getByText("Flying", { exact: true })).toBeVisible();
    expect(await previewWatch.evaluate((watch) => watch.finish())).toBe(false);
    await expect(preview).toHaveCount(0);
  });

  for (const display of ["art_crop", "full_card"] as const) {
    test(`${display}: Serra Angel's markers and the Mountain count stay separate at 1024×768`, async ({ page }) => {
      await page.setViewportSize({ width: 1024, height: 768 });
      await loadBoard(page, 2, { display, mountainFan: true });
      const column = keywordTrigger(page, SERRA);
      const status = statusTrigger(page, SERRA);
      const pill = status.locator("[data-permanent-status=ring]");
      const count = page.getByRole("button", { name: "Expand Mountain group", exact: true });
      await expect(count).toHaveText("×3");
      await expect(async () => {
        const [face, keywords, ring, badge] = await Promise.all(
          [card(page, SERRA), column, pill, count].map(locator => locator.boundingBox()),
        );
        if (!face || !keywords || !ring || !badge) throw new Error("Missing Serra or Mountain marker geometry");
        const bottom = face.y + face.height;
        expect(keywords.x).toBeLessThan(face.x);
        expect(keywords.x + keywords.width).toBeGreaterThan(face.x);
        expect(keywords.y).toBeGreaterThanOrEqual(face.y - 0.5);
        expect(keywords.y + keywords.height).toBeLessThanOrEqual(bottom + 0.5);
        expect(ring.x).toBeGreaterThanOrEqual(face.x - 0.5);
        expect(ring.x + ring.width).toBeLessThanOrEqual(face.x + face.width + 0.5);
        expect(ring.y).toBeGreaterThanOrEqual(face.y - 0.5);
        expect(ring.y + ring.height).toBeLessThanOrEqual(bottom + (display === "art_crop" ? 4 : 0) + 0.5);
        for (const [a, b] of [[keywords, ring], [keywords, badge], [ring, badge]]) {
          expect(Math.min(a.x + a.width, b.x + b.width) - Math.max(a.x, b.x) > 0.5
            && Math.min(a.y + a.height, b.y + b.height) - Math.max(a.y, b.y) > 0.5).toBe(false);
        }
        for (const control of [column, status, count]) {
          await expect(control).toBeVisible();
          expect(await control.evaluate((element) => {
            const { x, y, width, height } = element.getBoundingClientRect();
            return element.contains(document.elementFromPoint(x + width / 2, y + height / 2));
          })).toBe(true);
        }
      }).toPass({ timeout: 5000 });
    });
  }

  for (const display of ["art_crop", "full_card"] as const) {
    test(`${display}: Serra Angel's on-card status leaves the tapped Mountain fan count tappable`, async ({ page }) => {
      // At 1024×768, only art crop puts the Mountain count in Serra's old below-card hit area. A settled full-card
      // board leaves the fan beside Serra: asking for the overlap there passed only while the board was still moving.
      await page.setViewportSize({ width: 1024, height: 768 });
      await loadBoard(page, 2, { display, mountainFan: true });
      if (display === "art_crop") await expectMountainUnderSerra(page);
      expect(await page.evaluate(() => matchMedia("(pointer: coarse)").matches)).toBe(true);
      const pill = statusTrigger(page, SERRA).locator("[data-permanent-status=ring]");
      const fan = card(page, MOUNTAIN_FAN).locator("xpath=ancestor::*[@data-staggered-group]");
      const count = fan.getByRole("button", { name: "Expand Mountain group" });
      await expect(pill.locator(".permanent-status-icon:visible, .permanent-status-label:visible").first()).toBeVisible();
      await expect(fan.locator('[data-permanent-card][data-tap-angle="8"]')).toHaveCount(3);
      await expect(count).toHaveText("×3");
      await expect.poll(() => pill.evaluate((element, mode) => {
        const ownCard = element.closest("[data-permanent-card]")!;
        const face = ownCard.getBoundingClientRect();
        const at = element.getBoundingClientRect();
        const tolerance = 0.5;
        return {
          limitedOverhang: at.left >= face.left - tolerance && at.right <= face.right + tolerance
            && at.top >= face.top - tolerance && at.bottom <= face.bottom + (mode === "art_crop" ? 4 : 0) + tolerance,
          crossesAnotherCard: Array.from(document.querySelectorAll("[data-permanent-card]")).some((card) => {
            if (card === ownCard) return false;
            const other = card.getBoundingClientRect();
            return Math.min(at.right, other.right) - Math.max(at.left, other.left) > tolerance
              && Math.min(at.bottom, other.bottom) - Math.max(at.top, other.top) > tolerance;
          }),
        };
      }, display)).toEqual({ limitedOverhang: true, crossesAnotherCard: false });
      await expect.poll(() => count.evaluate((button, { id, mode }) => {
        const box = button.getBoundingClientRect();
        const x = box.left + box.width / 2;
        const y = box.top + box.height / 2;
        const countWins = button.contains(document.elementFromPoint(x, y));
        // With the original row spacing restored, only art crop puts this
        // fixture's count centre in the old below-card slop. Both modes still
        // check the pill's bounds, who wins the hit, and both actual taps.
        if (mode === "full_card") return { countWins };
        const face = document.querySelector(`[data-permanent-card="${id}"]`)!.getBoundingClientRect();
        return {
          withinOldSlop: x > face.left && x < face.right && y >= face.bottom + 4 && y < face.bottom + 44,
          countWins,
        };
      }, { id: SERRA, mode: display })).toEqual(display === "art_crop"
        ? { withinOldSlop: true, countWins: true }
        : { countWins: true });
      const at = (await count.boundingBox())!;
      await page.touchscreen.tap(at.x + at.width / 2, at.y + at.height / 2);
      await expect(page.getByRole("button", { name: "Collapse Mountain group" })).toBeVisible();
      const body = (await pill.boundingBox())!;
      await page.touchscreen.tap(body.x + body.width / 2, body.y + body.height / 2);
      await expect(markerPanel(page, "Statuses", "Serra Angel").getByText("Ring-bearer", { exact: true })).toBeVisible();
    });
  }

  test("the Mountain count does not take taps from the face directly above it", async ({ page }) => {
    // At 1024×660 the Mountain count isn't directly under Serra.
    await page.setViewportSize({ width: 1024, height: 768 });
    await loadBoard(page, 2, { display: "art_crop", mountainFan: true });
    await expectMountainUnderSerra(page);
    expect(await page.evaluate(() => matchMedia("(pointer: coarse)").matches)).toBe(true);
    const upper = card(page, SERRA);
    const count = card(page, MOUNTAIN_FAN).locator("xpath=ancestor::*[@data-staggered-group]")
      .getByRole("button", { name: "Expand Mountain group" });
    await expect(upper).toBeVisible();
    await expect(count).toHaveText("×3");

    const probe = await count.evaluate((badge, id) => {
      const face = document.querySelector(`[data-permanent-card="${id}"]`)!.getBoundingClientRect();
      const box = badge.getBoundingClientRect();
      // Before the fix the unbounded 44px box ended at the badge's bottom-right.
      const oldLeft = box.right - Math.max(44, box.width);
      const oldTop = box.bottom - 44;
      const x = Math.round((Math.max(face.left, oldLeft) + Math.min(face.right, box.right)) / 2);
      const y = Math.round((Math.max(face.top, oldTop) + Math.min(face.bottom, box.top)) / 2);
      return {
        x, y,
        inOldBox: x > oldLeft && x < box.right && y > oldTop && y < box.top,
        inUpperFace: x > face.left && x < face.right && y > face.top && y < face.bottom,
        hitCard: document.elementFromPoint(x, y)?.closest("[data-permanent-card]")?.getAttribute("data-permanent-card"),
      };
    }, SERRA);
    expect(probe).toMatchObject({ inOldBox: true, inUpperFace: true });

    const stolen = await page.evaluate(() => {
      const faces = Array.from(document.querySelectorAll<HTMLElement>("[data-permanent-card]")).flatMap((card) => {
        const rect = card.getBoundingClientRect();
        const style = getComputedStyle(card);
        if (style.visibility !== "visible" || !rect.width || !rect.height) return [];
        // Bounding boxes include empty corners on a tilted face.
        const inverse = (style.transform === "none" ? new DOMMatrixReadOnly() : new DOMMatrixReadOnly(style.transform)).inverse();
        const halfWidth = parseFloat(style.width) * card.currentCSSZoom / 2;
        const halfHeight = parseFloat(style.height) * card.currentCSSZoom / 2;
        return [{ card, rect, inverse, halfWidth, halfHeight }];
      });
      const problems: Array<{ count: string | null; card: string | undefined; x: number; y: number }> = [];
      for (const button of Array.from(document.querySelectorAll<HTMLButtonElement>("button[data-permanent-count]"))) {
        const box = button.getBoundingClientRect();
        if (!box.width || !box.height) continue;
        const slop = getComputedStyle(button, "::before");
        const dx = Math.max(44, parseFloat(slop.width) * button.currentCSSZoom);
        const dy = Math.max(44, parseFloat(slop.height) * button.currentCSSZoom);
        const ownSlot = button.closest(".permanent-count-slot");
        const others = faces.filter(({ card }) => !ownSlot?.contains(card));
        for (let x = Math.max(0, Math.floor(box.left - dx)); x < Math.min(innerWidth, box.right + dx); x += 2) {
          for (let y = Math.max(0, Math.floor(box.top - dy)); y < Math.min(innerHeight, box.bottom + dy); y += 2) {
            if (!button.contains(document.elementFromPoint(x, y))) continue;
            for (const { card, rect, inverse, halfWidth, halfHeight } of others) {
              if (x <= rect.left || x >= rect.right || y <= rect.top || y >= rect.bottom) continue;
              const u = x - rect.left - rect.width / 2, v = y - rect.top - rect.height / 2;
              if (Math.abs(inverse.a * u + inverse.c * v) < halfWidth && Math.abs(inverse.b * u + inverse.d * v) < halfHeight) {
                problems.push({ count: button.getAttribute("aria-label"), card: card.dataset.permanentCard, x, y });
              }
            }
          }
        }
      }
      return problems;
    });

    await page.touchscreen.tap(probe.x, probe.y);
    await expect(page.getByRole("button", { name: /^Collapse .* group$/ })).toHaveCount(0);
    expect(probe.hitCard).toBe(String(SERRA));
    expect(stolen).toEqual([]);

    const box = (await count.boundingBox())!;
    await page.touchscreen.tap(box.x + box.width / 2, box.y + box.height / 2);
    await expect(page.getByRole("button", { name: "Collapse Mountain group" })).toBeVisible();
  });

  for (const viewport of [{ width: 844, height: 390 }, { width: 1024, height: 768 }]) {
    for (const display of ["art_crop", "full_card"] as const) {
      test(`${viewport.width}x${viewport.height} ${display}: keyword markers leave neighbouring faces tappable`, async ({ page }) => {
        await page.setViewportSize(viewport);
        await page.emulateMedia({ reducedMotion: "reduce" });
        const creatures = [0, 1].flatMap(seat => Array.from({ length: 8 }, (_, index) =>
          // Different +1/+1 counter totals keep the copies in individual slots.
          boardObject("serra angel", 700 + 8 * seat + index, seat, "Battlefield", {
            counters: index ? { P1P1: index } : {}, power: 4 + index, toughness: 4 + index,
          })));
        const printedRows: KeywordView[] = [
          { keyword: "Flying", origin: { kind: "printed" } },
          { keyword: "Vigilance", origin: { kind: "printed" } },
        ];
        await openOnlineFixture(page, {
          ...boardState(2, false, false),
          objects: Object.fromEntries([...creatures, ...libraries.slice(0, 2).flat()].map(object => [object.id, object])),
          battlefield: creatures.map(object => object.id),
          next_object_id: 800,
          ring_bearer: {},
          attribution: {},
          derived: buildKeywordViews(Object.fromEntries(creatures.map(({ id }) => [id, printedRows]))),
        }, { database, playerCount: 2, preferences: { battlefieldCardDisplay: display, cardSize: "medium" } });
        expect(await page.evaluate(() => [innerWidth, innerHeight, matchMedia("(pointer: coarse)").matches]))
          .toEqual([viewport.width, viewport.height, true]);
        const faces = page.locator('[data-battlefield-row="creatures"] [data-permanent-card]');
        await expect(faces).toHaveCount(16);
        await expect(faces.locator("[data-keyword-badge]")).toHaveCount(16);
        await expect.poll(() => faces.evaluateAll(cards => cards.flatMap(face => {
          const id = face.getAttribute("data-permanent-card");
          const { left, top, right, bottom } = face.getBoundingClientRect();
          if (left < 0 || top < 0 || right > innerWidth || bottom > innerHeight || right <= left || bottom <= top) {
            return [`face ${id} is not fully in the viewport`];
          }
          for (let x = left + 1; x < right; x += 4) {
            for (let y = top + 1; y < bottom; y += 4) {
              const other = document.elementFromPoint(x, y)?.closest("[data-keyword-badge]")?.closest("[data-permanent-card]");
              if (other && other !== face) return [`face ${id} hit marker of ${other.getAttribute("data-permanent-card")} at ${x},${y}`];
            }
          }
          return [];
        }))).toEqual([]);

        const marker = keywordTrigger(page, 704);
        const flying = marker.getByRole("img", { name: "Flying" });
        await expect(flying).toBeVisible();
        const body = (await flying.boundingBox())!;
        await page.touchscreen.tap(body.x + body.width / 2, body.y + body.height / 2);
        await expect(marker).toHaveAttribute("aria-expanded", "true");
        await expect(markerPanel(page, "Keywords", "Serra Angel").getByText("Flying", { exact: true })).toBeVisible();
      });
    }
  }

  test("pills still request 44px of coarse slop; keywords keep the centred slop only on their face", async ({ page }) => {
    await loadBoard(page, 4);
    const trigger = keywordTrigger(page, SERRA);
    await expect(trigger).toBeVisible();
    await expect.poll(() => page.evaluate(() => matchMedia("(pointer: coarse)").matches)).toBe(true);
    const status = statusTrigger(page, SERRA);
    await expect(status).toBeVisible();
    const hit = await status.evaluate((element) => {
      const zoom = element.currentCSSZoom;
      const slop = getComputedStyle(element, "::before");
      return { width: parseFloat(slop.minWidth) * zoom, height: parseFloat(slop.minHeight) * zoom };
    });
    expect(hit.width).toBeCloseTo(44, 1);
    expect(hit.height).toBeCloseTo(44, 1);
    const drawn = (await trigger.boundingBox())!;
    expect(drawn.width).toBeLessThan(44);
    // Probe just inside the old target on each side, then just past its right edge.
    const reached = await trigger.evaluate((element) => {
      const box = element.getBoundingClientRect();
      const cx = box.left + box.width / 2;
      const cy = box.top + box.height / 2;
      const face = element.closest("[data-permanent-card]")!.getBoundingClientRect();
      return [[cx - 21, cy], [cx + 21, cy], [cx, cy - 21], [cx, cy + 21], [cx + 23, cy]]
        .map(([x, y], index) => ({
          hits: document.elementFromPoint(x, y)?.closest("[data-keyword-badge]") === element,
          expected: index !== 4 && x > face.left && x < face.right && y > face.top && y < face.bottom,
        }));
    });
    expect(reached[0].expected).toBe(false);
    expect(reached[1].expected).toBe(true);
    expect(reached.map(({ hits }) => hits)).toEqual(reached.map(({ expected }) => expected));
    // And the Close button of the pinned list is a 44px target too.
    await trigger.tap();
    const close = markerPanel(page, "Keywords", "Serra Angel").getByRole("button", { name: "Close" });
    await expect(close).toBeVisible();
    const closeBox = (await close.boundingBox())!;
    expect(closeBox.width).toBeGreaterThanOrEqual(44);
    expect(closeBox.height).toBeGreaterThanOrEqual(44);
  });

  test("the on-face count extends its coarse target inward and leaves the keyword strip tappable", async ({ page }) => {
    await loadBoard(page, 4, { display: "art_crop", counted: true });
    const face = card(page, SERRA_PILE);
    const count = face.locator("..").getByRole("button", { name: "Expand Serra Angel group" });
    const strip = keywordTrigger(page, SERRA_PILE);
    await expect(count).toBeVisible();
    await expect(strip.locator("[data-keyword-overflow]:visible")).toBeVisible();
    const hit = await count.evaluate((button) => {
      const slop = getComputedStyle(button, "::before");
      const width = parseFloat(slop.width) * button.currentCSSZoom;
      const height = parseFloat(slop.height) * button.currentCSSZoom;
      const box = button.getBoundingClientRect();
      const extension = { x: box.right + 1, y: box.top + box.height / 2 };
      const face = button.previousElementSibling!.getBoundingClientRect();
      return { width, height, extension, faceWidth: face.width, faceHeight: face.height,
        badgeWidth: box.width, badgeHeight: box.height,
        countWins: button.contains(document.elementFromPoint(extension.x, extension.y)),
      };
    });
    expect(hit.width).toBeCloseTo(Math.max(hit.badgeWidth, Math.min(44, hit.faceWidth - 4)), 0);
    expect(hit.height).toBeCloseTo(Math.max(hit.badgeHeight, Math.min(44, hit.faceHeight - 4)), 0);
    await expect(strip).toBeVisible();
    expect(hit.countWins).toBe(true);
    expect(await strip.evaluate((trigger) => {
      const box = trigger.getBoundingClientRect();
      return trigger.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2));
    })).toBe(true);
    await strip.tap();
    const details = markerPanel(page, "Keywords", "Serra Angel");
    await expect(details.getByText("Vigilance", { exact: true })).toBeVisible();
    await details.getByRole("button", { name: "Close" }).tap();
    await page.touchscreen.tap(hit.extension.x, hit.extension.y);
    await expect(page.getByRole("button", { name: "Collapse Serra Angel group" })).toBeVisible();
  });

  test("the folded row uses one tappable count; the drawer keeps the group's own count", async ({ page }) => {
    await page.setViewportSize({ width: 1366, height: 1024 });
    await loadBoard(page, 4, { display: "art_crop", crowded: true });
    const area = page.getByTestId("player-area-1");
    const total = area.locator("[data-permanent-count]");
    const strip = area.locator("[data-keyword-badge]");
    const status = area.locator("[data-permanent-status=goaded]");
    await expect(total).toHaveCount(1);
    await expect(total).toHaveText("×89");
    await expect(total).toHaveCSS("color", "rgb(246, 196, 83)");
    await expect(strip).toBeVisible();
    await expect(status).toBeVisible();
    const stripBox = (await strip.boundingBox())!;
    const totalBox = (await total.boundingBox())!;
    expect(totalBox.y + totalBox.height).toBeLessThanOrEqual(stripBox.y + 0.5);
    expect(stripBox.x + stripBox.width).toBeLessThanOrEqual((await status.boundingBox())!.x + 0.5);
    await total.tap();
    const drawer = page.getByRole("dialog", { name: "Creatures (89)" });
    await expect(drawer).toBeVisible();
    await expect(drawer.getByRole("button", { name: "Expand Serra Angel group" })).toHaveText("×5");
  });
});

for (const viewport of [{ width: 1366, height: 768 }, { width: 844, height: 390 }]) {
  test(`a keyboard-opened drawer marker list stays in the modal and paints above it at ${viewport.width}×${viewport.height}`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await loadBoard(page, 4, { display: "art_crop", crowded: true });
    const launcher = page.getByTestId("player-area-1").getByRole("button", { name: "Open creatures drawer (89 creatures)" });
    const drawer = page.getByRole("dialog", { name: "Creatures (89)" });
    const name = "Keywords of Serra Angel";
    const trigger = drawer.getByRole("button", { name, exact: true });
    const list = drawer.getByRole("dialog", { name, exact: true });
    const close = list.getByRole("button", { name: "Close", exact: true });

    // Enter on a focused board button passes the turn instead of activating it.
    await launcher.click();
    await expect(drawer).toHaveAttribute("aria-modal", "true");
    await trigger.focus();
    await page.keyboard.press("Enter");
    await expect(list).toBeFocused();
    await expect(list.getByRole("list").getByText("Flying", { exact: true })).toBeVisible();
    await expect.poll(() => list.evaluate(element => {
      const { left, top, right, bottom, width, height } = element.getBoundingClientRect();
      const inset = 8;
      const points = [
        [left + width / 2, top + height / 2],
        [left + inset, top + inset], [right - inset, top + inset],
        [left + inset, bottom - inset], [right - inset, bottom - inset],
      ];
      return {
        inWindow: width > 2 * inset && height > 2 * inset
          && left >= 0 && top >= 0 && right <= innerWidth && bottom <= innerHeight,
        extendsPastDrawer: right > element.closest('[aria-modal="true"]')!.getBoundingClientRect().right,
        topmost: points.every(([x, y]) => element.contains(document.elementFromPoint(x, y))),
      };
    })).toEqual({ inWindow: true, extendsPastDrawer: true, topmost: true });

    await page.keyboard.press("Tab");
    await expect(close).toBeFocused();
    await page.keyboard.press("Tab");
    await expect(trigger).toBeFocused();
    await expect(list).toHaveCount(0);

    await page.keyboard.press("Enter");
    await expect(list).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(list).toHaveCount(0);
    await expect(trigger).toBeFocused();
    await expect(drawer).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(drawer).toHaveCount(0);
  });
}

test("a mixed pile and fan paint the whole affected count on desktop and landscape phone", async ({ page }) => {
  const fanId = 330;
  await page.setViewportSize({ width: 1366, height: 768 });
  await loadBoard(page, 2, {
    display: "art_crop",
    counted: true,
    customize: (state) => {
      for (let i = 0; i < 5; i++) {
        Object.assign(state.objects[SERRA_PILE + i], { goaded_by: i === 2 ? [0] : [] });
      }
      for (let i = 0; i < 3; i++) {
        const id = fanId + i;
        state.objects[id] = boardObject("grizzly bears", id, 0, "Battlefield", { goaded_by: i === 0 ? [1] : [] });
        state.battlefield.push(id);
      }
    },
  });

  for (const [width, height] of [[1366, 768], [844, 390]]) {
    await page.setViewportSize({ width, height });
    await expect(page.getByRole("button", { name: "Expand Serra Angel group", exact: true })).toHaveText("×5");
    await expect(page.getByRole("button", { name: "Expand Grizzly Bears group", exact: true })).toHaveText("×3");
    for (const [id, name, total] of [[SERRA_PILE, "Serra Angel", 5], [fanId + 2, "Grizzly Bears", 3]] as const) {
      const trigger = statusTrigger(page, id);
      await expect(trigger).toHaveAccessibleName(`Statuses of ${name}: Goaded, 1 of ${total}`);
      const count = trigger.locator(".permanent-status-count");
      await expect(count).toHaveText("×1");
      await expect(count).toBeVisible();
      await expect.poll(() => count.evaluate((text) => {
        const bounds = text.getBoundingClientRect();
        const pill = text.closest(".permanent-status-pill")!.getBoundingClientRect();
        const lane = text.closest(".permanent-status-lane")!.getBoundingClientRect();
        return bounds.width > 0 && bounds.height > 0 && [pill, lane].every((rect) =>
          bounds.left >= rect.left - 0.5 && bounds.right <= rect.right + 0.5
          && bounds.top >= rect.top - 0.5 && bounds.bottom <= rect.bottom + 0.5);
      }), { message: `${name} ×1 fits at ${width}×${height}` }).toBe(true);
    }
  }
});

for (const { seats, total, affected, unblockable } of [
  { seats: 2, total: 5, affected: 1, unblockable: false },
  { seats: 2, total: 5, affected: 1, unblockable: true },
  { seats: 4, total: 5, affected: 1, unblockable: true },
  { seats: 4, total: 13, affected: 12, unblockable: true },
] as const) {
  test(`landscape phone, ${seats} seats: a pile of ${total} fits ${unblockable ? "every" : "its lone"} status icon and count`, async ({ page }) => {
    await page.setViewportSize({ width: 844, height: 390 });
    const firstBear = 400;
    const hasPair = affected > 1;
    const passage = 391;
    await loadBoard(page, seats, {
      display: "full_card",
      customize: (state) => {
        delete state.objects[bearOf(1)];
        state.battlefield = state.battlefield.filter(id => id !== bearOf(1));
        const grants = [];
        for (let index = 0; index < total; index++) {
          const id = firstBear + index;
          const marked = index > 0 && index <= affected;
          state.objects[id] = boardObject("grizzly bears", id, 1, "Battlefield", {
            base_characteristics_initialized: true, base_controller: 1,
            ...(marked && { goaded_by: [0] }),
            ...(hasPair && index === 1 && { paired_with: 390, pair_controller: 1 }),
          });
          state.battlefield.push(id);
          if (marked && unblockable) {
            grants.push({
              id: index, source_id: passage, source_name: "Rogue's Passage", public_source_name: "Rogue's Passage", controller: 0,
              timestamp: index + 1, duration: "UntilEndOfTurn",
              affected: { type: "SpecificObject", id },
              affected_recipient: { object_id: id, incarnation: 0 },
              modifications: [{ type: "AddStaticMode", mode: "CantBeBlocked" }],
            });
          }
        }
        if (hasPair) {
          state.objects[390] = boardObject("deadeye navigator", 390, 1, "Battlefield", { paired_with: firstBear + 1, pair_controller: 1 });
          state.battlefield.push(390);
        }
        if (unblockable) {
          state.objects[passage] = boardObject("rogue's passage", passage, 0, "Battlefield", { tapped: true });
          state.battlefield.push(passage);
          Object.assign(state, { transient_continuous_effects: grants, next_continuous_effect_id: affected + 1, next_timestamp: affected + 2 });
        }
      },
    });
    const area = page.getByTestId("player-area-1");
    await expect(area.getByRole("button", { name: "Expand Grizzly Bears group", exact: true })).toHaveText(`×${total}`);
    const trigger = statusTrigger(page, firstBear);
    const keys = ["goaded", ...(unblockable ? ["unblockable"] : []), ...(hasPair ? ["paired"] : [])];
    await expect(trigger.locator(".permanent-status-pill")).toHaveCount(keys.length);
    for (const key of keys) {
      const pill = trigger.locator(`[data-permanent-status="${key}"]`);
      await expect(pill.locator(".permanent-status-icon")).toBeVisible();
      await expect(pill.locator(".permanent-status-count")).toHaveText(`×${key === "paired" ? 1 : affected}`);
    }
    await expect.poll(() => trigger.locator(".permanent-status-pill").evaluateAll(pills => {
      const contains = (box: DOMRect, inner: DOMRect) =>
        inner.width > 0 && inner.height > 0
        && inner.left >= box.left - 0.5 && inner.right <= box.right + 0.5
        && inner.top >= box.top - 0.5 && inner.bottom <= box.bottom + 0.5;
      const widths = [];
      const clipped = [];
      for (const pill of pills) {
        const box = pill.getBoundingClientRect();
        const lane = pill.closest(".permanent-status-lane")!.getBoundingClientRect();
        const face = pill.closest("[data-permanent-card]")!.getBoundingClientRect();
        const icon = pill.querySelector(".permanent-status-icon")!.getBoundingClientRect();
        const count = pill.querySelector(".permanent-status-count")!.getBoundingClientRect();
        if (!contains(lane, box) || !contains(face, box) || !contains(box, icon) || !contains(box, count)) {
          clipped.push(pill.getAttribute("data-permanent-status"));
        }
        widths.push(icon.width);
      }
      return { clipped, sameIconSize: Math.max(...widths) - Math.min(...widths) <= 0.5 };
    })).toEqual({ clipped: [], sameIconSize: true });
    if (unblockable) {
      await trigger.click();
      const panel = markerPanel(page, "Statuses", "Grizzly Bears");
      await expect(panel.getByText(/ — \(from Rogue's Passage\)$/).first()).toBeVisible();
      if (hasPair) await expect(panel.getByText(/ — Deadeye Navigator$/)).toBeVisible();
    }
  });
}

for (const { width, height, display } of [
  { width: 1024, height: 768, display: "art_crop" },
  { width: 844, height: 390, display: "full_card" },
] as const) {
  test(`a hidden Ring-bearer does not hide whole-row Goaded on a folded row at ${width}×${height} (${display})`, async ({ page }) => {
    const hiddenRing = 483;
    await page.setViewportSize({ width, height });
    await loadBoard(page, 4, {
      display, crowded: true,
      customize: state => { Object.assign(state, { ring_bearer: { 0: SERRA, 1: hiddenRing } }); },
    });
    const area = page.getByTestId("player-area-1");
    await expect(area.locator("[data-permanent-count]")).toHaveText("×89");
    await expect(card(page, hiddenRing)).toHaveCount(0);
    const goaded = area.locator("[data-permanent-status=goaded]");
    await expect(goaded).toBeVisible();
    await expect(goaded.locator(".permanent-status-count")).toHaveCount(0);
    const ring = area.locator("[data-permanent-status=ring]");
    await expect(ring.locator(".permanent-status-count")).toHaveText("×1");
    await expect(ring.locator(".permanent-status-icon")).toBeVisible();
    await expect(ring.locator(".permanent-status-label")).toBeHidden();
  });

  test(`a counted Class keeps its level and count on a folded row at ${width}×${height} (${display})`, async ({ page }) => {
    const classId = 390;
    const opalescenceId = 391;
    await page.setViewportSize({ width, height });
    await loadBoard(page, 4, {
      display, crowded: true,
      customize: (state) => {
        for (const object of Object.values(state.objects)) Object.assign(object, { goaded_by: [] });
        // Give the Class's creature row room for card faces by moving Opalescence's support row.
        state.objects[opalescenceId] = boardObject("opalescence", opalescenceId, 2, "Battlefield");
        state.objects[classId] = boardObject("barbarian class", classId, 1, "Battlefield", {
          class_level: 3, base_characteristics_initialized: true, base_controller: 1,
        });
        state.battlefield.unshift(classId, opalescenceId);
      },
    });
    const area = page.getByTestId("player-area-1");
    const classFace = area.locator(`[data-battlefield-row="creatures"] [data-permanent-card="${classId}"]`);
    const pt = classFace.locator("[data-permanent-pt]");
    await expect(pt).toBeVisible();
    await expect(pt).toHaveText("1/1");
    await expect(area.locator("[data-permanent-count]")).toHaveText("×90");
    const pill = statusTrigger(page, classId).locator("[data-permanent-status=level]");
    const paint = pill.locator(".permanent-status-label:visible, .permanent-status-counted-numeral:visible, .permanent-status-count:visible");
    await expect(paint).toHaveText([/^(Class level 3|III)$/, "×1"]);
    await expect.poll(() => paint.evaluateAll((texts, display) => {
      if (texts.length !== 2) return false;
      const element = texts[0].closest(".permanent-status-pill")!;
      const box = element.getBoundingClientRect();
      const lane = element.closest(".permanent-status-lane")!.getBoundingClientRect();
      if (display === "art_crop") {
        const name = element.closest("[data-permanent-card]")?.querySelector("span.font-extrabold.truncate");
        const fontSize = (node: Element) => parseFloat(getComputedStyle(node).fontSize) * node.currentCSSZoom;
        // Exercise the name-derived size, not a pill pinned to its floor.
        if (!name || fontSize(name) <= 6.5) return false;
        const scale = parseFloat(getComputedStyle(element).getPropertyValue("--status-paint-scale")) || 1;
        if (texts.some(text => Math.abs(fontSize(text) * scale - fontSize(name)) > 0.1)) return false;
      }
      const contains = (outer: DOMRect, inner: DOMRect) =>
        inner.width > 0 && inner.height > 0
        && inner.left >= outer.left - 0.5 && inner.right <= outer.right + 0.5
        && inner.top >= outer.top - 0.5 && inner.bottom <= outer.bottom + 0.5;
      return contains(lane, box) && texts.every((text) => contains(box, text.getBoundingClientRect()));
    }, display), { message: "the Class text fits and, at art crop, matches the painted name size above the floor" }).toBe(true);
  });
}

for (const [squeezed, room] of [["no width", "max-width: 0"], ["no height", "max-height: 0"], ["3px", "max-width: 3px"]]) {
  test(`a status keeps its press target right after its lane had ${squeezed}`, async ({ page }) => {
    await page.setViewportSize({ width: 1366, height: 1024 });
    await loadBoard(page, 2, { counted: true, withClass: true });
    await expect(statusTrigger(page, SERRA)).toBeVisible();
    const lost = await page.evaluate(async ({ room, empty }) => {
      const frames = () => new Promise<void>((done) => requestAnimationFrame(() => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
      const triggers = Array.from<HTMLElement>(document.querySelectorAll<HTMLElement>(".permanent-status-trigger"));
      const centre = (element: Element) => {
        const { left, right, top, bottom } = element.getBoundingClientRect();
        return [(left + right) / 2, (top + bottom) / 2] as const;
      };
      // The board may still be placing its statuses: start from two equal looks.
      let before = triggers.map(centre);
      for (let last = ""; last !== String(before);) {
        last = String(before);
        await new Promise((done) => setTimeout(done, 250));
        await frames();
        before = triggers.map(centre);
      }
      const board = document.querySelector("[data-game-board-column]")!;
      board.setAttribute("data-seat-held", "");
      const squeeze = document.head.appendChild(document.createElement("style"));
      squeeze.textContent = `.permanent-status-lane { ${room} }`;
      await frames();
      squeeze.remove();
      board.removeAttribute("data-seat-held");
      // No frame has run since: a seat's refit replays a held press at such a moment.
      // After an empty lane the status is where it was. A narrow one was fitted, so only the target's size is back.
      return triggers.filter((trigger, i) => empty
        ? !trigger.contains(document.elementFromPoint(...before[i]))
        : trigger.offsetWidth < 10 || trigger.offsetHeight < 10)
        .map((trigger) => trigger.getAttribute("aria-label"));
    }, { room, empty: squeezed !== "3px" });
    expect(lost).toEqual([]);
  });
}

test("a status on a tilted card comes back from an inset that took its lane's room", async ({ page }) => {
  await page.setViewportSize({ width: 1366, height: 1024 });
  await loadBoard(page, 2, { tapSerra: true });
  const status = statusTrigger(page, SERRA);
  await expect(card(page, SERRA)).toHaveAttribute("data-tap-angle", "8");
  await expect(status).toBeVisible();
  const look = () => status.evaluate((trigger) => {
    const { left, right, top, bottom } = trigger.getBoundingClientRect();
    const [x, y] = [(left + right) / 2, (top + bottom) / 2];
    return `${trigger.contains(document.elementFromPoint(x, y))} ${Math.round(x)},${Math.round(y)}`;
  });
  await expect.poll(async () => {
    const before = await look();
    await page.waitForTimeout(250);
    return before.startsWith("true") && before === await look();
  }).toBe(true);
  const settled = await look();
  // A card that shrank keeps the inset of its old size until the next look.
  await status.evaluate((trigger) => trigger.closest<HTMLElement>(".permanent-status-lane")!
    .style.setProperty("--status-measured-bottom", "500px"));
  await card(page, SERRA).evaluate((face) => { face.style.setProperty("--test-nudge", "1"); });
  await expect.poll(look).toBe(settled);
});

for (const [control, copySelector, panel] of [
  ["keyword marker", ".counted-keyword-strip button", "Keywords"],
  ["status pill", ".permanent-status-pill", "Statuses"],
] as const) {
  test(`a still split seat retires promptly when a ${control} press ends`, async ({ page }) => {
    // Since #12132 the page leaves the seats more room, so at 600 nothing shrinks. At 520 and 540 the seat shrinks, but the
    // press is dropped although its control is under the pointer (see the PR's known limits). The fix for that sizes the
    // seat itself and takes this fixed height away.
    const height = 500;
    await page.setViewportSize({ width: 1280, height });
    await loadBoard(page, 6, { counted: true });
    const pane = page.getByTestId("player-area-1");
    await expectShrunkSeat(pane);

    const probe = await pane.evaluateHandle((area) => {
      type PressSample = { target: EventTarget | null; at: number; pointerId: number };
      const events = new AbortController();
      const requestFrame = window.requestAnimationFrame;
      const cancelFrame = window.cancelAnimationFrame;
      const heldFrames = new Map<number, FrameRequestCallback | number>();
      let nextHeldId = -1;

      // Keep the still picture under the mouse until the trusted press lands.
      const holdFrame: typeof requestFrame = (callback) => {
        if (!area.querySelector(":scope > [data-seat-hold]")) return requestFrame.call(window, callback);
        const id = nextHeldId--;
        heldFrames.set(id, callback);
        return id;
      };
      const forgetFrame = (id: number) => {
        heldFrames.delete(id);
        if (heldFrames.size === 0 && window.requestAnimationFrame === requestFrame) {
          window.cancelAnimationFrame = cancelFrame;
        }
      };
      window.requestAnimationFrame = holdFrame;
      window.cancelAnimationFrame = (id) => {
        const held = heldFrames.get(id);
        if (id >= 0) cancelFrame.call(window, id);
        else if (typeof held === "number") cancelFrame.call(window, held);
        forgetFrame(id);
      };
      const resumeFrames = () => {
        window.requestAnimationFrame = requestFrame;
        if (heldFrames.size === 0) window.cancelAnimationFrame = cancelFrame;
        for (const [id, callback] of heldFrames) {
          if (typeof callback === "number") continue;
          heldFrames.set(id, requestFrame.call(window, (time) => {
            forgetFrame(id);
            callback(time);
          }));
        }
      };

      let frame = 0;
      const state = {
        picture: null as Element | null,
        down: null as PressSample | null,
        up: null as PressSample | null,
        removedAt: null as number | null,
        stop() {
          cancelFrame.call(window, frame);
          events.abort();
          resumeFrames();
        },
      };
      const sample = () => {
        state.picture ??= area.querySelector("[data-seat-hold]");
        if (state.picture && !state.picture.isConnected) {
          state.removedAt = performance.now();
        } else {
          frame = requestFrame.call(window, sample);
        }
      };
      frame = requestFrame.call(window, sample);
      const options = { capture: true, signal: events.signal };
      window.addEventListener("pointerdown", (event) => {
        if (!event.isTrusted || state.down) return;
        state.down = { target: event.target, at: performance.now(), pointerId: event.pointerId };
        resumeFrames();
      }, options);
      window.addEventListener("pointerup", (event) => {
        if (!event.isTrusted || state.down?.pointerId !== event.pointerId) return;
        state.up ??= { target: event.target, at: performance.now(), pointerId: event.pointerId };
      }, options);
      return state;
    });
    try {
      await page.setViewportSize({ width: 1284, height });
      const point = await page.waitForFunction(({ state, selector }) => {
        if (!state.picture?.isConnected) return null;
        const target = state.picture.querySelector(selector);
        const box = target?.getBoundingClientRect();
        return box && box.width > 0 && box.height > 0
          ? { x: box.x + box.width / 2, y: box.y + box.height / 2 }
          : null;
      }, { state: probe, selector: copySelector }, { polling: 16, timeout: 5000 });
      const center = await point.jsonValue();
      await point.dispose();
      if (!center) throw new Error(`Missing ${control} geometry`);
      await page.mouse.move(center.x, center.y);
      await page.mouse.down();
      await (await page.waitForFunction(({ down }) => down !== null && performance.now() - down.at >= 150,
        probe, { polling: "raf", timeout: 1500 })).dispose();
      const inPlace = await pane.evaluate((area, { selector, x, y }) => {
        const box = area.querySelector(`:scope > .flex-col ${selector}`)?.getBoundingClientRect();
        return !!box && box.left <= x && x <= box.right && box.top <= y && y <= box.bottom;
      }, { selector: copySelector, ...center });
      expect(inPlace, `the same ${control} must be under the pointer once the seat is put back`).toBe(true);
      await page.mouse.up();

      const press = await probe.evaluate(({ picture, down, up }) => ({
        hit: down?.target instanceof Element && picture?.contains(down.target) === true,
        downAt: down?.at,
        upAt: up?.at,
      }));
      expect(press.hit, "trusted pointerdown must hit the first still picture").toBe(true);
      if (press.downAt === undefined || press.upAt === undefined) throw new Error("Missing trusted press timestamps");
      const removal = await page.waitForFunction(({ removedAt }) => removedAt, probe, { polling: "raf", timeout: 5000 });
      const removedAt = await removal.jsonValue();
      await removal.dispose();
      if (removedAt === null) throw new Error("The first still picture did not leave");
      expect(removedAt).toBeGreaterThanOrEqual(press.upAt);
      expect(removedAt - press.upAt).toBeLessThan(1500);
      await expect(page.getByRole("dialog", { name: new RegExp(`^${panel} of `) }), "the press opens its list").toBeVisible();
    } finally {
      await probe.evaluate(({ stop }) => stop());
      await probe.dispose();
    }
  });
}

test("a pinned dungeon closes on keyword, fan count, and opener presses", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await loadBoard(page, 2, {
    mountainFan: true,
    customize: (state) => {
      state.dungeon_progress = { 1: { current_dungeon: "LostMineOfPhandelver", current_room: 1, completed: [] } };
    },
  });
  const opener = page.getByRole("button", { name: /Lost Mine of Phandelver/ });
  const dungeon = page.getByRole("dialog", { name: /Lost Mine of Phandelver/ });

  await opener.click();
  await expect(dungeon).toBeVisible();
  await keywordTrigger(page, SERRA).click();
  await expect(dungeon).toHaveCount(0);
  await expect(markerPanel(page, "Keywords", "Serra Angel")).toBeVisible();

  // The keyword panel lies over the dungeon chip, so it is closed before the chip is pressed again.
  await markerPanel(page, "Keywords", "Serra Angel").getByRole("button", { name: "Close" }).click();
  await expect(markerPanel(page, "Keywords", "Serra Angel")).toHaveCount(0);
  await opener.click();
  await expect(dungeon).toBeVisible();
  await page.getByRole("button", { name: /^Expand Mountain/ }).click();
  await expect(dungeon).toHaveCount(0);

  await opener.click();
  await expect(dungeon).toBeVisible();
  await opener.click();
  // Hover also opens the panel; leave the chip before checking the pin.
  await page.mouse.move(0, 0);
  await expect(dungeon).toHaveCount(0);
});

test("the board and preview keep each protection's own origin", async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  const [target, source, secondSource] = [370, 371, 372];
  const check = async (name: string, protections: { color: string; source?: string }[]) => {
    await card(page, target).getByRole("button", { name: `Keywords of ${name}`, exact: true }).click();
    const panel = markerPanel(page, "Keywords", name);
    for (const { color, source } of protections) {
      const row = panel.getByRole("listitem").filter({ hasText: `Protection from ${color}` });
      await expect(row.locator("[data-marker-shape]")).toHaveAttribute("data-marker-shape", source ? "diamond" : "circle");
      await expect(row).toHaveText(`Protection from ${color}${source ? `Granted(from ${source})` : "Printed"}`);
    }
    await page.keyboard.press("Escape");
    await expect(panel).toHaveCount(0);
    await card(page, target).hover();
    const preview = page.locator("[data-card-preview]");
    for (const { color, source } of protections) {
      const row = preview.getByText(`Protection from ${color}`, { exact: true }).locator("../..");
      if (source) await expect(row.getByText(`(from ${source})`, { exact: true })).toBeVisible();
      else {
        await expect(row).toBeVisible();
        await expect(row).toHaveClass(/\btext-white\b/);
        await expect(row.getByText(/^\(from/)).toHaveCount(0);
      }
    }
  };

  await loadBoard(page, 2, { customize: (state) => {
    const attached_to = { type: "Object", data: target };
    state.objects[target] = boardObject("grizzly bears", target, 0, "Battlefield", { attachments: [source, secondSource] });
    state.objects[source] = boardObject("benevolent blessing", source, 0, "Battlefield", {
      attached_to, chosen_attributes: [{ type: "Color", value: "Red" }], timestamp: 2,
    });
    state.objects[secondSource] = boardObject("flickering ward", secondSource, 0, "Battlefield", {
      attached_to, chosen_attributes: [{ type: "Color", value: "Green" }], timestamp: 3,
    });
    state.battlefield = [target, source, secondSource, bearOf(1)];
    for (const id of [SERRA, WALL, MEMORIAL]) delete state.objects[id];
    Object.assign(state, { next_timestamp: 4, ring_bearer: {} });
  } });
  await check("Grizzly Bears", [{ color: "red", source: "Benevolent Blessing" }, { color: "green", source: "Flickering Ward" }]);

  await loadBoard(page, 2, { customize: (state) => {
    state.objects[target] = boardObject("black knight", target, 0, "Battlefield");
    state.objects[source] = boardObject("mother of runes", source, 0, "Battlefield", { tapped: true });
    state.battlefield = [target, source, bearOf(1)];
    for (const id of [SERRA, WALL, MEMORIAL]) delete state.objects[id];
    Object.assign(state, {
      ring_bearer: {},
      transient_continuous_effects: [{
        id: 1, source_id: source, source_name: "Mother of Runes", public_source_name: "Mother of Runes",
        controller: 0, timestamp: 2, duration: "UntilEndOfTurn",
        affected: { type: "SpecificObject", id: target },
        affected_recipient: { object_id: target, incarnation: 0 },
        modifications: [{ type: "AddKeyword", keyword: { Protection: { Color: "Red" } } }],
      }],
      next_continuous_effect_id: 2, next_timestamp: 3,
    });
  } });
  await check("Black Knight", [{ color: "white" }, { color: "red", source: "Mother of Runes" }]);
});
