/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, type Page } from "@playwright/test";
import type { GameObject, GameState } from "../src/adapter/types.ts";
import { gameObjectFactory } from "../src/test/factories/gameObjectFactory.ts";
import { gameStateFactory, playerFactory } from "../src/test/factories/gameStateFactory.ts";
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
const artifacts = ["Sol Ring", "Arcane Signet", "Mind Stone", "Fellwar Stone", "Thought Vessel", "Prismatic Lens", "Commander's Sphere"];
const commanderName = "Isamaru, Hound of Konda";

function island(id: number, owner: number, counter = 0) {
  return gameObjectFactory.land().withId(id).ownedBy(owner).named("Island")
    .params({ card_types: { supertypes: ["Basic"], subtypes: ["Island"] }, counters: counter ? { charge: counter } : {} });
}

function bear(id: number, owner: number, counter = 0) {
  return gameObjectFactory.creature().withId(id).ownedBy(owner).named("Grizzly Bears")
    .withCost(["Green"], 1).colored("Green").params({ card_types: { subtypes: ["Bear"] },
      power: 2 + counter, toughness: 2 + counter, counters: counter ? { P1P1: counter } : {} });
}

function artifact(id: number, name: string, counter: number) {
  const cost = name === "Sol Ring" ? 1 : name === "Commander's Sphere" ? 3 : 2;
  return gameObjectFactory.artifact().withId(id).named(name).withCost([], cost)
    .params({ counters: { charge: counter } }).build();
}

const database = Object.fromEntries([
  ...artifacts.map((name) => artifact(1, name, 0)), island(1, 0).build(), bear(1, 0).build(),
  gameObjectFactory.commander().creature().withCost(["White"]).colored("White").named(commanderName)
    .params({ card_types: { subtypes: ["Dog"] } }).build(),
].map((card) => [card.name.toLowerCase(), {
  name: card.name, mana_cost: card.mana_cost, card_type: card.card_types,
  power: card.power == null ? null : { type: "Fixed", value: card.power },
  toughness: card.toughness == null ? null : { type: "Fixed", value: card.toughness },
  loyalty: null, defense: null, oracle_text: null,
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
}]));

// Four tokens form a staggered pile. Counters keep the other Bears in distinct slots.
export function crowdedBoard(creatures: number, playerCount = 2, support = artifacts.length): GameState {
  const seats = Array.from({ length: playerCount }, (_, id) => id);
  const objects = seats.flatMap((owner) => {
    const offset = owner * 100;
    return [
      ...Array.from({ length: owner ? 3 : 11 }, (_, i) => island(1000 + offset + i, owner, !owner && i < 5 ? 0 : i + 1).build()),
      ...Array.from({ length: owner ? 2 : creatures - 4 }, (_, i) => bear(1050 + offset + i, owner, i + 1).build()),
      ...(owner ? [] : [
        ...artifacts.slice(0, support).map((name, i) => artifact(1080 + i, name, i + 1)),
        ...Array.from({ length: 4 }, (_, i) => bear(3000 + i, owner).params({ is_token: true }).build()),
      ]),
    ];
  });
  const commander = gameObjectFactory.commander().creature().named(commanderName).withId(1090)
    .withCost(["White"]).colored("White").params({ card_types: { subtypes: ["Dog"] } }).build();
  const hand = Array.from({ length: 5 }, (_, i) => (i % 2 ? bear(5000 + i, 0) : island(5000 + i, 0)).inHand().build());
  return gameStateFactory.commander().onTurn(5).activePlayer(0)
    .withPlayers(...seats.map((id) => playerFactory.withId(id).withLife(40).withHand(...(id ? [] : hand.map((card) => card.id))).build()))
    .withObjects(...objects, ...hand, commander).priority(0)
    .build({ command_zone: [commander.id], next_object_id: 9000, priority_passing_modes: { 0: "FullControl" } });
}

export function addBear(state: GameState, count: number): GameState {
  const id = state.next_object_id;
  return { ...state, next_object_id: id + 1, battlefield: [...state.battlefield, id],
    objects: { ...state.objects, [id]: bear(id, 0, count).build() } };
}

export function addLinkedSupport(state: GameState, count: number): GameState {
  const id = state.next_object_id;
  const exiled = bear(id + 1, 1).inExile().build();
  const arrivals = Array.from({ length: count }, (_, i) =>
    artifact(i === 0 ? id : id + 1 + i, "Commander's Sphere", 11 + i));
  return {
    ...state, next_object_id: id + 1 + count, battlefield: [...state.battlefield, ...arrivals.map((card) => card.id)],
    objects: { ...state.objects, [exiled.id]: exiled, ...Object.fromEntries(arrivals.map((card) => [card.id, card])) },
    exile: [...state.exile, exiled.id],
    exile_links: [{ exiled_id: exiled.id, source_id: id, kind: { UntilSourceLeaves: { return_zone: "Battlefield" } } }],
    derived: { ...state.derived, linked_exile_ids: { [id]: [exiled.id] } },
  };
}

export async function openRailBoard(page: Page, state: GameState, preferences: Record<string, unknown> = {}) {
  const fixture = await openOnlineFixture(page, { ...state }, {
    database, playerCount: state.players.length, preferences: { ...railPreferences, animationSpeedMultiplier: 1, ...preferences },
  });
  await waitForRailBoard(page);
  return fixture;
}

async function waitForRailBoard(page: Page) {
  await expect(page.locator(`${creatureRow} [data-permanent-card]`).first()).toBeVisible();
  await expect(page.locator(railSelector)).toBeVisible();
  await expect(page.locator("[data-log-open]")).toBeAttached();
}

export async function loadRailBoard(page: Page, state: GameState) {
  await page.route("**/card-data.json", (route) => route.fulfill({ json: database }));
  await page.route("**/scryfall-data.json", (route) => route.fulfill({ json: {} }));
  await page.route("**/scryfall-sets.json", (route) => route.fulfill({ json: {} }));
  await page.route("https://api.scryfall.com/**", (route) => route.fulfill({ json: { object: "list", total_cards: 0, has_more: false, data: [] } }));
  await page.addInitScript((preferences) => localStorage.setItem("phase-preferences", JSON.stringify({ version: 42, state: preferences })), {
    nativeEngineEnabled: false, ...railPreferences,
  });
  await page.goto("/", { waitUntil: "domcontentloaded" });
  await page.getByRole("button", { name: "Load Game State", exact: true }).click();
  // Local restore consumes Rust-only fields that the streamed board doesn't
  // read. Layer the serde defaults under the typed state, not into its builder.
  const contract = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8")) as { data: { state: Partial<GameState> } };
  const objectDefaults = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/game_object.json", import.meta.url), "utf8")) as Partial<GameObject>;
  const objects = Object.fromEntries(Object.values(state.objects).map((card) => [card.id, {
    ...objectDefaults, ...card, base_name: card.name, base_card_types: card.card_types, base_mana_cost: card.mana_cost,
  }]));
  await page.getByRole("textbox").fill(JSON.stringify({ ...contract.data.state, ...state, objects }));
  await page.mouse.move(1, 1);
  await page.getByRole("button", { name: "Load", exact: true }).press("Enter");
  await waitForRailBoard(page);
}