/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, type Page } from "@playwright/test";
import { openOnlineFixture } from "./onlineGameFixture";

export const desktop = { width: 1920, height: 1080 };
export const viewer = "[data-testid='player-area-0']";
export const railSelector = "[data-flex-zone='actionRail']";
export const creatureRow = `${viewer} [data-debug-label='Creatures']`;
const railPreferences = {
  language: "en", masterVolume: 0, sfxVolume: 0, musicVolume: 0, logPanelLastChoice: "open",
  battlefieldCardDisplay: "art_crop", collapseSupport: "auto", priorityPassingMode: "FullControl",
  dismissedFlowHelpNudge: false, dismissedSandboxToolsNudge: false, dismissedReportCardNudge: false,
};

function contract<T>(name: string): T {
  return JSON.parse(readFileSync(new URL(`../../fixtures/adapter-contract/${name}`, import.meta.url), "utf8")) as T;
}
const { data: { state: defaults } } = contract<{ data: { state: { players: object[] } } }>("state_update.json");
const objectDefaults = contract<Record<string, unknown>>("game_object.json");
const artifacts = ["Sol Ring", "Arcane Signet", "Mind Stone", "Fellwar Stone", "Thought Vessel", "Prismatic Lens", "Commander's Sphere"];
const commanderName = "Isamaru, Hound of Konda";
const database = Object.fromEntries([...artifacts, "Island", "Grizzly Bears", commanderName].map((name) => {
  const land = name === "Island", commander = name === commanderName, creature = name === "Grizzly Bears" || commander;
  const stat = creature ? { type: "Fixed", value: 2 } : null;
  const colors = creature ? [commander ? "White" : "Green"] : [];
  return [name.toLowerCase(), {
    name, mana_cost: land ? { type: "NoCost" } : { type: "Cost", generic: commander ? 0 : name === "Commander's Sphere" ? 3 : name === "Sol Ring" || creature ? 1 : 2, shards: colors },
    card_type: { supertypes: land ? ["Basic"] : commander ? ["Legendary"] : [], core_types: [land ? "Land" : creature ? "Creature" : "Artifact"], subtypes: land ? ["Island"] : creature ? [commander ? "Dog" : "Bear"] : [] },
    power: stat, toughness: stat, loyalty: null, defense: null, oracle_text: null,
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  }];
}));

type BoardObject = { id: number; zone: string; [key: string]: unknown };
type BoardState = {
  objects: Record<number, BoardObject>;
  battlefield: number[];
  next_object_id: number;
  turn_number: number;
  [key: string]: unknown;
};

function boardObject(id: number, owner: number, name: string, overrides: Record<string, unknown> = {}): BoardObject {
  const card = database[name.toLowerCase()];
  const stat = card.power?.value ?? null;
  const color = card.mana_cost.shards ?? [];
  return {
    ...objectDefaults, id, card_id: id, owner, controller: owner, zone: "Battlefield",
    name: card.name, base_name: card.name, card_types: card.card_type, base_card_types: card.card_type,
    mana_cost: card.mana_cost, base_mana_cost: card.mana_cost, power: stat, base_power: stat, toughness: stat, base_toughness: stat,
    loyalty: null, base_loyalty: null, color, base_color: color, keywords: [], base_keywords: [], abilities: [], base_abilities: [],
    trigger_definitions: [], base_trigger_definitions: [], static_definitions: [], base_static_definitions: [],
    replacement_definitions: [], base_replacement_definitions: [], counters: {}, timestamp: 1, entered_battlefield_turn: 0, ...overrides,
  };
}

function countedBear(id: number, owner: number, counter: number) {
  return boardObject(id, owner, "Grizzly Bears", { counters: { P1P1: counter }, power: 2 + counter, toughness: 2 + counter });
}

// Four tokens form a staggered pile. Counters keep the other Bears in distinct slots.
export function crowdedBoard(creatures: number, playerCount = 2): BoardState {
  const seats = Array.from({ length: playerCount }, (_, id) => id);
  const objects = seats.flatMap((owner) => {
    const offset = owner * 100;
    return [
      ...Array.from({ length: owner ? 3 : 11 }, (_, i) => boardObject(1000 + offset + i, owner, "Island", {
        counters: !owner && i < 5 ? {} : { charge: i + 1 },
      })),
      ...Array.from({ length: owner ? 2 : creatures - 4 }, (_, i) => countedBear(1050 + offset + i, owner, i + 1)),
      ...(owner ? [] : [
        ...artifacts.map((name, i) => boardObject(1080 + i, owner, name, { counters: { charge: i + 1 } })),
        ...Array.from({ length: 4 }, (_, i) => boardObject(3000 + i, owner, "Grizzly Bears", { is_token: true })),
      ]),
    ];
  });
  const commander = boardObject(1090, 0, commanderName, { zone: "Command", is_commander: true });
  const hand = Array.from({ length: 5 }, (_, i) => ({ ...boardObject(5000 + i, 0, i % 2 ? "Grizzly Bears" : "Island"), zone: "Hand" }));
  return {
    ...defaults, rng_seed: 1, turn_number: 5, active_player: 0, phase: "PreCombatMain", lands_played_this_turn: 0,
    players: seats.map((id) => ({ ...defaults.players[0], id, lands_played_this_turn: 0, library: [], hand: id ? [] : hand.map((card) => card.id), graveyard: [] })),
    seat_order: seats, objects: Object.fromEntries([...objects, ...hand, commander].map((card) => [card.id, card])),
    battlefield: objects.map((card) => card.id), stack: [], exile: [], command_zone: [commander.id], next_object_id: 9000,
    priority_player: 0, priority_passes: [], waiting_for: { type: "Priority", data: { player: 0 } }, priority_passing_modes: { 0: "FullControl" },
  };
}

export function addBear(state: BoardState, count: number) {
  const id = state.next_object_id;
  return { ...state, next_object_id: id + 1, battlefield: [...state.battlefield, id],
    objects: { ...state.objects, [id]: countedBear(id, 0, count) } };
}

export async function openRailBoard(page: Page, state: BoardState, playerCount = 2, preferences: Record<string, unknown> = {}) {
  const fixture = await openOnlineFixture(page, state, {
    database, playerCount, preferences: { ...railPreferences, animationSpeedMultiplier: 1, ...preferences },
  });
  await waitForRailBoard(page);
  return fixture;
}

async function waitForRailBoard(page: Page) {
  await expect(page.locator(`${creatureRow} [data-permanent-card]`).first()).toBeVisible();
  await expect(page.locator(railSelector)).toBeVisible();
  await expect(page.locator("[data-log-open]")).toBeAttached();
}

export async function loadRailBoard(page: Page, state: BoardState) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
  await page.addInitScript((preferences) => localStorage.setItem("phase-preferences", JSON.stringify({ version: 42, state: preferences })), {
    nativeEngineEnabled: false, ...railPreferences,
  });
  await page.goto("/", { waitUntil: "domcontentloaded" });
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(state));
  await page.mouse.move(1, 1);
  await page.getByRole("button", { name: "Load", exact: true }).press("Enter");
  await waitForRailBoard(page);
}