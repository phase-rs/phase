// The page callbacks below run in the browser; the Node project this file is
// type-checked in has no DOM types of its own.
/// <reference lib="dom" />
import { readdirSync, readFileSync } from "node:fs";
import { expect, type Page } from "@playwright/test";

// A two-player game built from the engine's own card fixtures and loaded into the
// real client, for the arrival spec. Object IDs are fixed so a spec can name them.

export type Json = Record<string, unknown>;
const read = (path: string): unknown => JSON.parse(readFileSync(new URL(path, import.meta.url), "utf8"));
const native = (read("../../fixtures/adapter-contract/state_update.json") as { data: { state: Json & { players: Json[] } } }).data.state;
const objectDefaults = read("../../fixtures/adapter-contract/game_object.json") as Json;

const cardsDir = new URL("../../crates/engine/tests/fixtures/integration_cards/", import.meta.url);
function fixtureCard(key: string): Json {
  for (const file of readdirSync(cardsDir)) {
    if (!file.endsWith(".jsonl")) continue;
    const line = readFileSync(new URL(file, cardsDir), "utf8").split("\n").find((l) => l.startsWith(`{"key":${JSON.stringify(key)},`));
    if (line) return (JSON.parse(line) as { card: Json }).card;
  }
  throw new Error(`no fixture card ${key}`);
}
/** The first permanent's ID, and the first hand card's. */
export const FIRST_PERMANENT = 100;
export const FIRST_HAND_CARD = 50;
const FIRST_NEW_OBJECT = 900;
const CARDS = ["mountain", "giant killer", "bomat courier", "censor"] as const;
type CardKey = (typeof CARDS)[number];
const cards = Object.fromEntries(CARDS.map((key) => [key, fixtureCard(key)])) as Record<CardKey, Json>;
const number = (value: unknown) => (value !== null && typeof value === "object" ? (value as { value: number }).value : value);

/** A two-player game with these cards in play and in hand, and mana already in the first player's pool. */
export function gameState({ board, hand = [], mana, ...rest }: {
  board: [CardKey, number][]; hand?: CardKey[]; mana: { color: string; count: number };
} & Json): Json {
  const object = (key: CardKey, id: number, owner: number, zone: string): Json => {
    const card = cards[key];
    const power = number(card.power) ?? null;
    const toughness = number(card.toughness) ?? null;
    const color = card.color_identity ?? [];
    return {
      ...objectDefaults, id, card_id: id, owner, controller: owner, zone, name: card.name, base_name: card.name,
      card_types: card.card_type, base_card_types: card.card_type, mana_cost: card.mana_cost, base_mana_cost: card.mana_cost,
      power, base_power: power, toughness, base_toughness: toughness, loyalty: null, base_loyalty: null,
      color, base_color: color, keywords: card.keywords ?? [], base_keywords: card.keywords ?? [],
      abilities: card.abilities ?? [], base_abilities: card.abilities ?? [],
      trigger_definitions: card.triggers ?? [], base_trigger_definitions: card.triggers ?? [],
      static_definitions: card.static_abilities ?? [], base_static_definitions: card.static_abilities ?? [],
      replacement_definitions: card.replacements ?? [], base_replacement_definitions: card.replacements ?? [],
      counters: {}, timestamp: 1, entered_battlefield_turn: 0,
    };
  };
  const library = (owner: number) => Array.from({ length: 6 }, (_, i) => object("mountain", 300 + owner * 10 + i, owner, "Library"));
  const inPlay = board.map(([key, owner], i) => object(key, FIRST_PERMANENT + i, owner, "Battlefield"));
  const inHand = hand.map((key, i) => object(key, FIRST_HAND_CARD + i, 0, "Hand"));
  const objects = [...inPlay, ...inHand, ...library(0), ...library(1)];
  return {
    ...native, rng_seed: 1, turn_number: 3, active_player: 0, phase: "PreCombatMain",
    players: [0, 1].map((id) => ({
      ...native.players[0], id, hand: id === 0 ? inHand.map((o) => o.id) : [], graveyard: [],
      library: objects.filter((o) => o.zone === "Library" && o.owner === id).map((o) => o.id),
      mana_pool: {
        mana: id === 0
          ? Array.from({ length: mana.count }, (_, i) => ({ color: mana.color, source_id: 0, pip_id: i + 1, snow: false, restrictions: [] }))
          : [],
      },
    })),
    next_pip_id: 100, seat_order: [0, 1], objects: Object.fromEntries(objects.map((o) => [o.id, o])),
    battlefield: inPlay.map((o) => o.id), stack: [], exile: [], command_zone: [], next_object_id: FIRST_NEW_OBJECT,
    priority_player: 0, priority_passes: [], waiting_for: { type: "Priority", data: { player: 0 } },
    ...rest,
  };
}

export async function openGame(page: Page, state: Json, preferences: Json) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: cards }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
  await page.addInitScript((preferences) => {
    if (localStorage.getItem("phase-preferences") !== null) return;
    localStorage.setItem("phase-preferences", JSON.stringify({
      version: 42,
      state: {
        language: "en", priorityPassingMode: "FullControl", dismissedFlowHelpNudge: true,
        dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
        multiplayerSplitLayoutNudgeDismissed: true, masterVolume: 0, sfxVolume: 0, musicVolume: 0,
        boardBackground: "none", nativeEngineEnabled: false, animationSpeedMultiplier: 1,
        battlefieldCardDisplay: "art_crop", logPanelLastChoice: "closed", ...preferences,
      },
    }));
  }, preferences);
  await page.goto("/");
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  await page.getByRole("textbox").fill(JSON.stringify(state));
  await page.getByRole("button", { name: "Load", exact: true }).click();
}
