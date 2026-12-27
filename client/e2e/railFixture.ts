/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, type Page } from "@playwright/test";
import type { GameObject, GameState, LegalActionsResult } from "../src/adapter/types.ts";
import { gameObjectFactory } from "../src/test/factories/gameObjectFactory.ts";
import { buildCommanderFormatConfig, gameStateFactory, playerFactory } from "../src/test/factories/gameStateFactory.ts";
import { openOnlineFixture } from "./onlineGameFixture";

export const desktop = { width: 1920, height: 1080 };
export const viewer = "[data-testid='player-area-0']";
export const railSelector = "[data-flex-zone='actionRail']";
export const creatureRow = `${viewer} [data-debug-label='Creatures']`;
const railPreferences = {
  language: "en", masterVolume: 0, sfxVolume: 0, musicVolume: 0, logPanelLastChoice: "open",
  battlefieldCardDisplay: "art_crop", priorityPassingMode: "FullControl",
  dismissedFlowHelpNudge: false, dismissedSandboxToolsNudge: false, dismissedReportCardNudge: false,
};

const bear = gameObjectFactory.creature().named("Grizzly Bears").withCost(["Green"], 1).colored("Green")
  .params({ card_types: { subtypes: ["Bear"] } });
const island = gameObjectFactory.land().named("Island")
  .params({ card_types: { supertypes: ["Basic"], subtypes: ["Island"] } });
const commander = gameObjectFactory.commander().named("Isamaru, Hound of Konda").withCost(["White"]).colored("White")
  .params({ card_types: { subtypes: ["Dog"] } }).withId(1090)
  .build({ power: 2, toughness: 2, base_power: 2, base_toughness: 2 });
const aura = gameObjectFactory.enchantment().named("Holy Strength").withCost(["White"]).colored("White")
  .params({ card_types: { subtypes: ["Aura"] } });
// Keep the original cold-load board shape; assertions only look at the creature band.
const artifacts = ["Sol Ring", "Arcane Signet", "Mind Stone", "Fellwar Stone", "Thought Vessel", "Prismatic Lens", "Commander's Sphere"]
  .map((name, i) => gameObjectFactory.artifact().withId(1080 + i).named(name)
    .withCost([], i === 0 ? 1 : i === 6 ? 3 : 2).build({ counters: { charge: i + 1 } }));
const database = Object.fromEntries([bear.build(), island.build(), commander, aura.build(), ...artifacts].map((card) => [
  card.name.toLowerCase(), {
    name: card.name, mana_cost: card.mana_cost, card_type: card.card_types,
    power: card.power == null ? null : { type: "Fixed", value: card.power },
    toughness: card.toughness == null ? null : { type: "Fixed", value: card.toughness },
    loyalty: null, defense: null, oracle_text: null,
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
]));

function counterBear(id: number, count: number, owner = 0) {
  return bear.withId(id).ownedBy(owner).build({ power: 2 + count, toughness: 2 + count, counters: { P1P1: count } });
}

// Four tokens share one slot. Distinct current P/T keeps the other Bears separate.
export function crowdedBoard(creatures: number): GameState {
  const hand = Array.from({ length: 5 }, (_, i) => (i % 2 ? bear : island).withId(5000 + i).inHand().build());
  const own = Array.from({ length: creatures - 4 }, (_, i) => counterBear(1050 + i, i + 1));
  const tokens = Array.from({ length: 4 }, (_, i) => bear.withId(3000 + i).build({ is_token: true }));
  const lands = [0, 1].flatMap((owner) => Array.from({ length: owner ? 3 : 11 }, (_, i) =>
    island.withId(1000 + owner * 100 + i).ownedBy(owner).build({ counters: !owner && i < 5 ? {} : { charge: i + 1 } })));
  return gameStateFactory.commander().onTurn(5).activePlayer(0).priority(0)
    .withPlayers(playerFactory.withId(0).withLife(40).withHand(...hand.map((card) => card.id)).build(),
      playerFactory.withId(1).withLife(40).build())
    .withObjects(...lands, ...own, ...artifacts, ...tokens, counterBear(1150, 1, 1), counterBear(1151, 2, 1), ...hand, commander)
    .build({ command_zone: [commander.id], next_object_id: 9000, priority_passing_modes: { 0: "FullControl" } });
}

export function addBear(state: GameState, count: number): GameState {
  const id = state.next_object_id;
  return { ...state, next_object_id: id + 1, battlefield: [...state.battlefield, id], objects: { ...state.objects, [id]: counterBear(id, count) } };
}

export function withManyLinkedExiles(state: GameState, host: number, count: number): GameState {
  const exiled = Array.from({ length: count }, (_, i) => bear.withId(state.next_object_id + i).ownedBy(1).inExile().build());
  const ids = exiled.map((card) => card.id);
  return {
    ...state, next_object_id: state.next_object_id + count, exile: [...state.exile, ...ids],
    objects: { ...state.objects, ...Object.fromEntries(exiled.map((card) => [card.id, card])) },
    exile_links: ids.map((exiled_id) => ({ exiled_id, source_id: host, kind: "TrackedBySource" })),
    derived: { ...state.derived, linked_exile_ids: { [host]: ids } },
  };
}

export async function openRailBoard(page: Page, state: GameState, preferences: Record<string, unknown> = {},
  viewerInteraction?: LegalActionsResult["viewerInteraction"]) {
  const fixture = await openOnlineFixture(page, { ...state }, {
    database, playerCount: state.players.length, preferences: { ...railPreferences, animationSpeedMultiplier: 1, ...preferences },
    viewerInteraction,
  });
  await waitForRailBoard(page);
  return fixture;
}

export async function openRailAttachmentBoard(page: Page, host: number, count: number) {
  const state = crowdedBoard(8);
  const cards = Array.from({ length: count }, (_, i) => aura.withId(state.next_object_id + i)
    .build({ attached_to: { type: "Object", data: host } }));
  const ids = cards.map((card) => card.id);
  await openRailBoard(page, {
    ...state, next_object_id: state.next_object_id + count, battlefield: [...state.battlefield, ...ids],
    objects: { ...state.objects, ...Object.fromEntries(cards.map((card) => [card.id, card])),
      [host]: { ...state.objects[host], attachments: ids } },
  }, { dismissedFlowHelpNudge: true }, {
    waitingForKind: { code: "choose", terminal: false, simultaneous: null },
    authorizedSubmitters: [0], canSubmit: true, autoPassRecommended: false, opportunities: [], attachmentFans: {},
    availability: { type: "inputRequired" },
    attachmentViews: { [host]: { hostId: host, cards: ids.map((objectId) => ({ objectId, submission: null })) } },
  });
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
  // Local WASM restore needs the Rust-only fields not read by the online board.
  const contract = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/state_update.json", import.meta.url), "utf8")) as { data: { state: Partial<GameState> } };
  const objectDefaults = JSON.parse(readFileSync(new URL("../../fixtures/adapter-contract/game_object.json", import.meta.url), "utf8")) as Partial<GameObject>;
  const objects = Object.fromEntries(Object.values(state.objects).map((card) => [card.id, {
    ...objectDefaults, ...card, base_name: card.name, base_card_types: card.card_types, base_mana_cost: card.mana_cost,
  }]));
  await page.getByRole("textbox").fill(JSON.stringify({
    ...contract.data.state, ...state, objects,
    format_config: buildCommanderFormatConfig({ sideboard_policy: { type: "Forbidden" } }),
  }));
  await page.mouse.move(1, 1);
  await page.getByRole("button", { name: "Load", exact: true }).press("Enter");
  await waitForRailBoard(page);
}