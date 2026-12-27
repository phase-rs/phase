/// <reference lib="dom" />
import { readFileSync } from "node:fs";
import { expect, type Page } from "@playwright/test";
import type { InteractionChoiceId, InteractionId, InteractionSubmission } from "../src/adapter/generated/interaction/index.ts";
import type { GameObject, GameState, ObjectCounterDisplay } from "../src/adapter/types.ts";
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
const firstArrivalId = 9000;
const casketName = "Glass Casket";
const casketText = "When this artifact enters, exile target creature an opponent controls with mana value 3 or less until this artifact leaves the battlefield.";
const auraName = "Steal Artifact";
const auraText = "Enchant artifact\nYou control enchanted artifact.";
const wildGrowthText = "Enchant land\nWhenever enchanted land is tapped for mana, its controller adds an additional {G}.";
const forest = gameObjectFactory.land().named("Forest").withSupertypes("Basic").withSubtypes("Forest");
const wildGrowth = gameObjectFactory.enchantment().named("Wild Growth").withCost(["Green"])
  .colored("Green").withSubtypes("Aura");

function island(id: number, owner: number, counter = 0) {
  const card = gameObjectFactory.land().withId(id).ownedBy(owner).named("Island").withSupertypes("Basic").withSubtypes("Island");
  return counter ? card.withCounter("charge", counter) : card;
}

function bear(id: number, owner: number, counter = 0) {
  const card = gameObjectFactory.creature().withId(id).ownedBy(owner).named("Grizzly Bears")
    .withCost(["Green"], 1).colored("Green").withSubtypes("Bear");
  return counter ? card.withCurrentPT(2 + counter, 2 + counter).withCounter("P1P1", counter) : card;
}

function artifact(id: number, name: string, counter: number) {
  const cost = name === "Sol Ring" ? 1 : name === "Commander's Sphere" ? 3 : 2;
  return gameObjectFactory.artifact().withId(id).named(name).withCost([], cost).withCounter("charge", counter).build();
}

function glassCasket(id: number, counter: number) {
  return gameObjectFactory.artifact().withId(id).named(casketName).withCost(["White"], 1).colored("White")
    .withCounter("charge", counter).build();
}

const stealArtifact = gameObjectFactory.enchantment().named(auraName).withCost(["Blue", "Blue"], 2)
  .colored("Blue").withSubtypes("Aura");
const database = Object.fromEntries([
  ...artifacts.map((name) => artifact(1, name, 0)), glassCasket(1, 0), island(1, 0).build(), bear(1, 0).build(), stealArtifact.build(),
  forest.build(), wildGrowth.build(),
  gameObjectFactory.commander().creature().withCost(["White"]).colored("White").named(commanderName)
    .withSubtypes("Dog").build(),
].map((card) => [card.name.toLowerCase(), {
  name: card.name, mana_cost: card.mana_cost, card_type: card.card_types,
  power: card.power == null ? null : { type: "Fixed", value: card.power },
  toughness: card.toughness == null ? null : { type: "Fixed", value: card.toughness },
  loyalty: null, defense: null, oracle_text: card.name === casketName ? casketText : card.name === auraName ? auraText : card.name === "Wild Growth" ? wildGrowthText : null,
  abilities: [], triggers: [], static_abilities: [], replacements: [], keywords: [],
}]));

// Four tokens form a staggered pile. Counters keep the other Bears in distinct slots.
export function crowdedBoard(creatures: number, playerCount = 2, support = artifacts.length, ownLands = 11): GameState {
  const seats = Array.from({ length: playerCount }, (_, id) => id);
  const objects = seats.flatMap((owner) => {
    const offset = owner * 100;
    return [
      ...Array.from({ length: owner ? 3 : ownLands }, (_, i) => island(1000 + offset + i, owner, !owner && i < 5 ? 0 : i + 1).build()),
      ...Array.from({ length: owner ? 2 : creatures - 4 }, (_, i) => bear(1050 + offset + i, owner, i + 1).build()),
      ...(owner ? [] : [
        ...artifacts.slice(0, support).map((name, i) => artifact(1080 + i, name, i + 1)),
        ...Array.from({ length: 4 }, (_, i) => bear(3000 + i, owner).asToken().build()),
      ]),
    ];
  });
  const commander = gameObjectFactory.commander().creature().named(commanderName).withId(1090)
    .withCost(["White"]).colored("White").withSubtypes("Dog").build();
  const hand = Array.from({ length: 5 }, (_, i) => (i % 2 ? bear(5000 + i, 0) : island(5000 + i, 0)).inHand().build());
  return gameStateFactory.commander().onTurn(5).activePlayer(0)
    .withPlayers(...seats.map((id) => playerFactory.withId(id).withLife(40).withHand(...(id ? [] : hand.map((card) => card.id))).build()))
    .withObjects(...objects, ...hand).withObjectUpdates(commander).withNextObjectId(firstArrivalId)
    .withPriorityPassingMode(0, "FullControl").priority(0).build();
}

export function addBear(state: GameState, count: number): GameState {
  return gameStateFactory.fromSnapshot(state)
    .withObjectUpdates(bear(state.next_object_id, 0, count).build()).build();
}

export function withSupportTargetChoice(state: GameState): GameState {
  const source = glassCasket(1080, 1);
  const legal = [{ Object: 1150 }, { Object: 1151 }];
  return gameStateFactory.fromSnapshot(state).withObjectUpdates(source).triggerTargetSelection({
    source_id: source.id, description: casketText,
    target_slots: [{ legal_targets: legal }],
    selection: { current_slot: 0, current_legal_targets: legal },
  }).build();
}

function chargeRows(cards: GameObject[]) {
  // Online snapshots must carry the engine's display rows: raw counters do not distinguish piles.
  return Object.fromEntries(cards.flatMap<[number, ObjectCounterDisplay]>((card) => card.counters.charge
    ? [[card.id, { pills: [{ counter: "charge", count: card.counters.charge }] }]]
    : []));
}

export function showLandCounters(state: GameState): GameState {
  return gameStateFactory.fromSnapshot(state)
    .withCounterDisplay(chargeRows(Object.values(state.objects).filter((card) => card.card_types.core_types.includes("Land"))))
    .build();
}

export function addSupport(state: GameState, count: number): GameState {
  const arrivals = Array.from({ length: count }, (_, i) => {
    const id = state.next_object_id + i;
    return artifact(id, "Commander's Sphere", 11 + id - firstArrivalId);
  });
  return gameStateFactory.fromSnapshot(state).withObjectUpdates(...arrivals)
    .withCounterDisplay(chargeRows(arrivals)).build();
}

export function tapRailCard(state: GameState, id: number): GameState {
  return gameStateFactory.fromSnapshot(state)
    .withObjectUpdates(gameObjectFactory.fromSnapshot(state.objects[id]).tapped().build()).build();
}

export function addLinkedSupport(state: GameState, count: number): GameState {
  const withArrivals = addSupport(state, count - 1);
  const casket = glassCasket(withArrivals.next_object_id, 11 + count);
  const exiled = bear(casket.id + 1, 1).inExile().build();
  return gameStateFactory.fromSnapshot(withArrivals).withObjectUpdates(casket, exiled)
    .withCounterDisplay(chargeRows([casket]))
    .withLinkedExile(casket.id, { UntilSourceLeaves: { return_zone: "Battlefield" } }, exiled.id).build();
}

export function withManyLinkedExiles(state: GameState, host: number, count: number): GameState {
  const exiled = Array.from({ length: count }, (_, i) => bear(state.next_object_id + i, 1).inExile().build());
  return gameStateFactory.fromSnapshot(state).withObjectUpdates(...exiled)
    .withLinkedExile(host, "TrackedBySource", ...exiled.map((card) => card.id)).build();
}

export async function openRailBoard(page: Page, state: GameState, preferences: Record<string, unknown> = {}) {
  const fixture = await openOnlineFixture(page, { ...state }, {
    database, playerCount: state.players.length, preferences: { ...railPreferences, animationSpeedMultiplier: 1, ...preferences },
  });
  await waitForRailBoard(page);
  return fixture;
}

export async function openRailAttachmentBoard(page: Page, hostId: number, count: number, { choice = false } = {}) {
  const state = crowdedBoard(20, 2, 6);
  const landHost = state.objects[hostId].card_types.core_types.includes("Land");
  const host = landHost ? forest.withId(hostId) : gameObjectFactory.fromSnapshot(state.objects[hostId]);
  const aura = landHost ? wildGrowth : stealArtifact;
  const attachments = Array.from({ length: count }, (_, i) => state.next_object_id + i);
  const cards = attachments.map((id) => aura.withId(id).attachedTo(hostId).build());
  const interactionId = "pick-aura" as InteractionId;
  const choiceId = "pick-first-aura" as InteractionChoiceId;
  const submission: InteractionSubmission = { interactionId, response: { type: "choose", data: { choiceId } } };
  await openOnlineFixture(page, {
    ...gameStateFactory.fromSnapshot(state).withObjectUpdates(host.withAttachments(...attachments).build(), ...cards).build(),
  }, {
    database, playerCount: state.players.length,
    preferences: { ...railPreferences, ...(landHost ? { collapseLands: "off" } : {}), collapseSupport: "off", battlefieldCardDisplay: "full_card" },
    viewerInteraction: {
      waitingForKind: { code: "choose", terminal: false, simultaneous: null },
      authorizedSubmitters: [0], canSubmit: true, autoPassRecommended: false,
      opportunities: choice ? [{
        interactionId,
        response: { type: "exactChoices", data: { choices: [{ id: choiceId, status: { type: "available" }, surfaces: [] }] } },
        surfaces: [],
        progress: { selected: 0, minimum: 1, maximum: 1, aggregate: null, confirmable: false },
      }] : [],
      attachmentFans: choice ? { [hostId]: { hostId, children: [{ objectId: attachments[0], submission }] } } : {},
      availability: { type: "inputRequired" },
      attachmentViews: {
        [hostId]: { hostId, cards: attachments.map((objectId, i) => ({ objectId, submission: choice && i === 0 ? submission : null })) },
      },
    },
  });
  await waitForRailBoard(page);
  return attachments;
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