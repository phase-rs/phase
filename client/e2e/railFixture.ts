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
const commander = gameObjectFactory.commander().creature(2, 2).named("Isamaru, Hound of Konda").withCost(["White"]).colored("White")
  .params({ card_types: { subtypes: ["Dog"] } }).withId(1090).build();
const aura = gameObjectFactory.enchantment().named("Holy Strength").withCost(["White"]).colored("White")
  .params({ card_types: { subtypes: ["Aura"] } });
const equipment = gameObjectFactory.artifact().named("Bonesplitter").withCost([], 1)
  .params({ card_types: { subtypes: ["Equipment"] } });
// Keep the original cold-load board shape; assertions only look at the creature band.
const artifacts = ["Sol Ring", "Arcane Signet", "Mind Stone", "Fellwar Stone", "Thought Vessel", "Prismatic Lens", "Commander's Sphere"]
  .map((name, i) => gameObjectFactory.artifact().withId(1080 + i).named(name)
    .withCost([], i === 0 ? 1 : i === 6 ? 3 : 2).withCounters({ charge: i + 1 }).build());
const database = Object.fromEntries([bear.build(), island.build(), commander, aura.build(), equipment.build(), ...artifacts].map((card) => [
  card.name.toLowerCase(), {
    name: card.name, mana_cost: card.mana_cost, card_type: card.card_types,
    power: card.power == null ? null : { type: "Fixed", value: card.power },
    toughness: card.toughness == null ? null : { type: "Fixed", value: card.toughness },
    loyalty: null, defense: null, oracle_text: null,
    abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
  },
]));

function counterBear(id: number, count: number) {
  return bear.withId(id).withCurrentStats(2 + count, 2 + count).withCounters({ P1P1: count });
}

const firstExtraId = 5005;

function railBoardFactory(own: GameObject[], extra: GameObject[] = []) {
  const hand = Array.from({ length: 5 }, (_, i) => (i % 2 ? bear : island).withId(5000 + i).inHand().build());
  const lands = [0, 1].flatMap((owner) => Array.from({ length: owner ? 3 : 11 }, (_, i) =>
    island.withId(1000 + owner * 100 + i).ownedBy(owner).withCounters(!owner && i < 5 ? {} : { charge: i + 1 }).build()));
  return gameStateFactory.commander().onTurn(5).activePlayer(0).priority(0)
    .withPlayers(playerFactory.withId(0).withLife(40).withHand(...hand.map((card) => card.id)).build(),
      playerFactory.withId(1).withLife(40).build())
    .withObjects(...lands, ...own, ...artifacts, counterBear(1150, 1).ownedBy(1).build(),
      counterBear(1151, 2).ownedBy(1).build(), ...hand, commander, ...extra)
    .withCommandZone(commander.id).params({ priority_passing_modes: { 0: "FullControl" } });
}

// Four tokens share one slot. Distinct current P/T keeps the other Bears separate.
function crowdedCreatures(creatures: number, tapLast = false) {
  const own = Array.from({ length: creatures - 4 }, (_, i) => {
    const card = counterBear(i < 16 ? 1050 + i : firstExtraId + i - 16, i + 1);
    return (tapLast && i === creatures - 5 ? card.tapped() : card).build();
  });
  const tokens = Array.from({ length: 4 }, (_, i) => bear.withId(3000 + i).asToken().build());
  return [...own, ...tokens];
}

export function crowdedBoard(creatures: number, tapLast = false): GameState {
  return railBoardFactory(crowdedCreatures(creatures, tapLast)).build();
}

function staggeredCreatures(copies: number, groups: number) {
  return Array.from({ length: groups }, (_, pile) => Array.from({ length: copies }, (_, member) =>
    counterBear(1050 + pile * 4 + member, pile + 1).build())).flat();
}

export function staggeredBoard(copies: number, groups = 4): GameState {
  return railBoardFactory(staggeredCreatures(copies, groups)).build();
}

export function equippedRailBoard(host: number, count = 1, tapped = false): GameState {
  const own = staggeredCreatures(1, 6);
  if (tapped) own.find((card) => card.id === host)!.tapped = true;
  const cards = Array.from({ length: count }, (_, i) => equipment.withId(firstExtraId + i).build());
  const state = railBoardFactory(own, cards).withAttachments(host, ...cards.map((card) => card.id)).build();
  return { ...state, command_zone: [] };
}

export function smallRailBoard(host: number, count: number, creatures = 6): GameState {
  const exiled = Array.from({ length: count }, (_, i) => bear.withId(firstExtraId + i).ownedBy(1).inExile().build());
  const board = railBoardFactory(staggeredCreatures(1, creatures), exiled);
  const state = count ? board.withTrackedExiles(host, ...exiled.map((card) => card.id)).build() : board.build();
  return { ...state, command_zone: [] };
}

export function withManyLinkedExiles(creatures: number, host: number, count: number): GameState {
  const own = crowdedCreatures(creatures);
  const start = Math.max(firstExtraId - 1, ...own.map((card) => card.id)) + 1;
  const exiled = Array.from({ length: count }, (_, i) => bear.withId(start + i).ownedBy(1).inExile().build());
  return railBoardFactory(own, exiled).withTrackedExiles(host, ...exiled.map((card) => card.id)).build();
}

export async function openRailBoard(page: Page, state: GameState, preferences: Record<string, unknown> = {},
  viewerInteraction?: LegalActionsResult["viewerInteraction"]) {
  const fixture = await openOnlineFixture(page, { ...state }, {
    database, playerCount: state.players.length, preferences: { ...railPreferences, animationSpeedMultiplier: 1, ...preferences },
    viewerInteraction,
  });
  await waitForRailBoard(page, preferences.logPanelLastChoice !== "closed");
  return fixture;
}

export const smallViewport = { width: 1100, height: 720 };
export const quietRail = {
  dismissedFlowHelpNudge: true, dismissedSandboxToolsNudge: true, dismissedReportCardNudge: true,
  tapRotation: "mtga",
};

export async function prepareSmallLane(page: Page, gap: number, tapRotation = "mtga") {
  const { deliver } = await openRailBoard(page, { ...staggeredBoard(1, 1), command_zone: [] }, { ...quietRail, tapRotation });
  const row = page.locator(creatureRow);
  const rail = page.locator(railSelector);
  const panel = rail.locator("[data-action-button-panel]");
  await expect(panel).toBeVisible();
  await page.addStyleTag({ content: `${creatureRow} { flex: 0 0 100px; }` });
  const laneBottom = await row.evaluate((element) => element.getBoundingClientRect().bottom);
  const nearestControl = () => rail.locator("[data-corner-controls] :is([data-testid='turn-status-line'], button, .corner-action-panel, .corner-action-offers)")
    .evaluateAll((parts) => Math.min(...parts.map((part) => part.getBoundingClientRect())
      .filter((rect) => rect.width && rect.height).map((rect) => rect.top)));
  const bottom = await rail.evaluate((element) => parseFloat(getComputedStyle(element).bottom));
  const dockBottom = bottom + await nearestControl() - laneBottom - gap;
  await page.addStyleTag({ content: `${railSelector} { bottom: ${dockBottom}px !important; }` });
  return { deliver, row, panel, nearestControl };
}

export async function openRailAttachmentBoard(page: Page, host: number, count: number) {
  const cards = Array.from({ length: count }, (_, i) => aura.withId(firstExtraId + i).build());
  const ids = cards.map((card) => card.id);
  const state = railBoardFactory(crowdedCreatures(8), cards).withAttachments(host, ...ids).build();
  await openRailBoard(page, state, { dismissedFlowHelpNudge: true }, {
    waitingForKind: { code: "choose", terminal: false, simultaneous: null },
    authorizedSubmitters: [0], canSubmit: true, autoPassRecommended: false, opportunities: [], attachmentFans: {},
    availability: { type: "inputRequired" },
    attachmentViews: { [host]: { hostId: host, cards: ids.map((objectId) => ({ objectId, submission: null })) } },
  });
}

async function waitForRailBoard(page: Page, logOpen = true) {
  await expect(page.locator(`${creatureRow} [data-permanent-card]`).first()).toBeVisible();
  await expect(page.locator(railSelector)).toBeVisible();
  await expect(page.locator("[data-game-board-column][data-log-open]")).toHaveCount(logOpen ? 1 : 0);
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