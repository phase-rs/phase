/**
 * The activation copy of a REAL face-down permanent with a granted ability, fed
 * the controller's and the opponent's projections from the built engine.
 * CR 708.2a gives the default face-down characteristics. The client displays a
 * public marker or card back.
 * CR 708.5: its controller may look at it, so their projection carries the
 * concealed card, and the flight must not use it.
 *
 * - Public marker: Whisperwood Elemental's end step trigger manifests.
 * - Plain back: Cyber Conversion turns a creature face down. Ixidron cannot be
 *   used: the parser lowers its "As this creature enters, turn all other
 *   nontoken creatures face down" to `Unimplemented`. Cyber Conversion resolves
 *   through the same engine `TurnFaceDown` resolver, which stamps the
 *   `TurnedFaceDown` cause that has no printed marker.
 *
 * Viridian Longbow grants the activated ability in both cases. Card records are
 * the committed integration fixtures. Sandbox `Debug` actions only put cards in
 * play or hand and add mana; the manifest, face-down, equip and activation are
 * ordinary engine actions, and no state or event is edited by the test.
 *
 * Run (from the repo root, after building the engines):
 *   ./scripts/build-wasm.sh wasm-dev
 *   cd client && pnpm exec vitest run --config vitest.integration.config.ts \
 *     --coverage.enabled=false src/animation/choreography/__tests__/activationCopyFaceDown.integration.test.ts
 */
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";

import init, { clear_game_state } from "@wasm/engine";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";

import type { DebugAction, GameAction, GameObject, GameState, ObjectId, PlayerId, SubmitResult, ViewerTransitionSnapshot, Zone } from "../../../adapter/types.ts";
import { WasmAdapter } from "../../../adapter/wasm-adapter.ts";
import { faceDownMarkerRef } from "../../../components/card/faceDownMarker.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { FORMAT_DEFAULTS } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { normalizeEvents } from "../../eventNormalizer.ts";
import type { BoardArcRequest, ChoreographyContext } from "../../presenters/types.ts";
import { presentActivationCopy } from "../activationCopy.ts";

const CONTROLLER = 0;
const OPPONENT = 1;
/** Every card in the controller's deck, so whatever is manifested is known. */
const SECRET = "Grizzly Bears";

interface FixtureCard { scryfall_oracle_id: string }
const cards: Record<string, FixtureCard> = {};

async function fixtureCard(key: string): Promise<FixtureCard> {
  const path = resolve(__dirname, `../../../../../crates/engine/tests/fixtures/integration_cards/${key[0]}.jsonl`);
  for (const line of (await readFile(path, "utf8")).split("\n")) {
    if (line.length === 0) continue;
    const record = JSON.parse(line) as { key: string; card: FixtureCard };
    if (record.key === key) return record.card;
  }
  throw new Error(`no fixture record for ${key}`);
}

beforeAll(async () => {
  const bytes = await readFile(resolve(__dirname, "../../../wasm/engine_wasm_bg.wasm"));
  await init({ module_or_path: await WebAssembly.compile(bytes) });
  for (const key of ["whisperwood elemental", "viridian longbow", "cyber conversion", "grizzly bears", "forest"]) {
    cards[key] = await fixtureCard(key);
  }
}, 60_000);

let adapter: WasmAdapter | undefined;

afterEach(() => {
  adapter?.dispose();
  adapter = undefined;
  clear_game_state();
  document.body.replaceChildren();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const state = (): Promise<GameState> => adapter!.getState();
const submit = (action: GameAction, actor: PlayerId = CONTROLLER): Promise<SubmitResult> => adapter!.submitAction(action, actor);
const debug = (data: DebugAction) => submit({ type: "Debug", data });

async function startGame(): Promise<void> {
  vi.stubGlobal("Worker", class {
    constructor() { throw new Error("force the production main-thread fallback"); }
  });
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL) =>
    String(input) === "/card-data.json"
      ? new Response(JSON.stringify(cards))
      : new Response(null, { status: 404 })));
  adapter = new WasmAdapter();
  await adapter.initialize();
  const deck = (name: string) => ({ main_deck: Array<string>(40).fill(name), sideboard: [], commander: [] });
  await adapter.initializeGame(
    { player: deck(SECRET), opponent: deck("Forest") },
    FORMAT_DEFAULTS.Freeform, 2, undefined, CONTROLLER,
  );
  await advanceToMain(0);
}

/** Passes through the real turn structure until the controller has an empty-stack
 *  first main phase in a turn later than `after`. */
async function advanceToMain(after: number): Promise<number> {
  for (let i = 0; i < 300; i++) {
    const game = await state();
    const waiting = game.waiting_for;
    if (waiting.type === "Priority") {
      if (waiting.data.player === CONTROLLER && game.active_player === CONTROLLER
        && game.phase === "PreCombatMain" && game.stack.length === 0 && game.turn_number > after) {
        return game.turn_number;
      }
      await submit({ type: "PassPriority" }, waiting.data.player);
    } else if (waiting.type === "MulliganDecision") {
      await submit({ type: "MulliganDecision", data: { choice: { type: "Keep" } } }, waiting.data.pending[0].player);
    } else if (waiting.type === "DeclareAttackers") {
      await submit({ type: "DeclareAttackers", data: { attacks: [] } }, waiting.data.player);
    } else if (waiting.type === "DeclareBlockers") {
      await submit({ type: "DeclareBlockers", data: { assignments: [] } }, waiting.data.player);
    } else if (waiting.type === "DiscardToHandSize") {
      await submit({ type: "SelectCards", data: { cards: waiting.data.cards.slice(0, waiting.data.count) } }, waiting.data.player);
    } else {
      throw new Error(`unexpected prompt while passing turns: ${waiting.type}`);
    }
  }
  throw new Error("never reached the controller's main phase");
}

async function resolveStack(): Promise<void> {
  for (let i = 0; i < 20; i++) {
    const game = await state();
    if (game.stack.length === 0) return;
    if (game.waiting_for.type !== "Priority") throw new Error(`unexpected prompt while resolving: ${game.waiting_for.type}`);
    await submit({ type: "PassPriority" }, game.waiting_for.data.player);
  }
  throw new Error("the stack did not drain");
}

/** Sandbox staging: a new card of the controller's, with no entry effects. */
async function createCard(name: string, zone: Zone): Promise<ObjectId> {
  const before = new Set(Object.keys((await state()).objects));
  await debug({
    type: "CreateCard",
    data: { card_name: name, owner: CONTROLLER, zone, run_etb: false, nonlegendary: false, creation_kind: "Card", count: 1 },
  });
  const made = Object.values((await state()).objects).find((object) => !before.has(String(object.id)) && object.zone === zone);
  if (!made) throw new Error(`${name} was not created in ${zone}`);
  return made.id;
}

const addMana = (mana: Extract<DebugAction, { type: "AddMana" }>["data"]["mana"]) =>
  debug({ type: "AddMana", data: { player_id: CONTROLLER, mana } });

/** Activate Viridian Longbow's own Equip {3} ability on `host` at sorcery speed. */
async function equip(longbow: ObjectId, host: ObjectId): Promise<void> {
  await addMana(["Colorless", "Colorless", "Colorless"]);
  const abilityIndex = (await state()).objects[longbow].abilities.findIndex((ability) => ability.effect?.type === "Attach");
  await submit({ type: "ActivateAbility", data: { source_id: longbow, ability_index: abilityIndex } });
  // A single legal creature may be taken without asking.
  if ((await state()).waiting_for.type === "TargetSelection") {
    await submit({ type: "ChooseTarget", data: { target: { Object: host } } });
  }
  await resolveStack();
  expect((await state()).objects[longbow].attached_to).toEqual({ type: "Object", data: host });
}

interface Activation {
  pre: GameState[];
  post: ViewerTransitionSnapshot[];
  entryId: ObjectId;
}

/** Activates the granted ping at the opponent and keeps both seats' projections
 *  on either side of the submission that announced it. */
async function activatePing(source: ObjectId): Promise<Activation> {
  const own = (await adapter!.getViewerSnapshot(CONTROLLER)).state.objects[source];
  const abilityIndex = own.abilities.findIndex((ability) => ability.effect?.type === "DealDamage");
  expect(abilityIndex, "Longbow grants its ability to the face-down creature").toBeGreaterThanOrEqual(0);
  await submit({ type: "ActivateAbility", data: { source_id: source, ability_index: abilityIndex } });
  expect((await state()).waiting_for.type).toBe("TargetSelection");
  const seats = [CONTROLLER, OPPONENT];
  const pre: GameState[] = [];
  for (const seat of seats) pre.push((await adapter!.getViewerSnapshot(seat)).state);
  const { events } = await submit({ type: "ChooseTarget", data: { target: { Player: OPPONENT } } });
  const post: ViewerTransitionSnapshot[] = [];
  for (const seat of seats) post.push(await adapter!.getViewerTransitionSnapshot(seat, events, []));
  const announced = events.find((event) => event.type === "AbilityActivated" && event.data.source_id === source);
  if (announced?.type !== "AbilityActivated" || announced.data.stack_entry === undefined) {
    throw new Error("the activation announced no stack entry");
  }
  return { pre, post, entryId: announced.data.stack_entry };
}

type Flight = [snapshot: unknown, mode: string, pace: number, board: BoardArcRequest];

/** Runs one seat's transition through the presentation path and returns every
 *  flight it asked for. */
function present(source: ObjectId, pre: GameState, post: ViewerTransitionSnapshot): Flight[] {
  document.body.replaceChildren();
  const permanent = document.createElement("div");
  permanent.setAttribute("data-permanent-card", String(source));
  permanent.getBoundingClientRect = () => new DOMRect(300, 500, 90, 64);
  Object.defineProperty(permanent, "offsetWidth", { value: 90 });
  Object.defineProperty(permanent, "offsetHeight", { value: 64 });
  document.body.append(permanent);

  usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop" });
  useGameStore.setState({ gameState: pre });
  useAnimationStore.getState().setAnimationNewState(post.state);
  const flights: Flight[] = [];
  const context = {
    stepEffects: [], snapshotSeq: 5, pace: 1, vfxQuality: "full", reduceMotion: false,
    classic: { spawnCastArc: (...flight: Flight) => flights.push(flight) },
  } as unknown as ChoreographyContext;
  for (const effect of normalizeEvents(post.events).flatMap((step) => step.effects)) {
    presentActivationCopy(effect, context);
  }
  for (const [, , , board] of flights) board.onSettled?.();
  useAnimationStore.getState().clearQueue();
  return flights;
}

/** Both seats see the entry and get one flight, and neither flight carries the
 *  concealed card. */
function expectConcealedFlights(
  source: ObjectId, { pre, post, entryId }: Activation, cause: NonNullable<GameObject["face_down_cause"]>,
): Flight[] {
  const identity = [SECRET, cards["grizzly bears"].scryfall_oracle_id].map((value) => value.toLowerCase());
  // Without these two the leak check below could pass on projections that never
  // held the identity: the controller's does, the opponent's does not.
  const known = JSON.stringify(post[CONTROLLER].state.objects[source]).toLowerCase();
  for (const value of identity) expect(known, "the controller may look at the card").toContain(value);
  expect(post[CONTROLLER].state.objects[source].display_visible_to_viewer).toBe(true);
  const hidden = JSON.stringify(post[OPPONENT].state.objects[source]).toLowerCase();
  for (const value of identity) expect(hidden, "the opponent is not told the card").not.toContain(value);

  return [CONTROLLER, OPPONENT].map((seat) => {
    for (const game of [pre[seat], post[seat].state]) {
      expect(game.objects[source]).toMatchObject({ zone: "Battlefield", face_down: true, face_down_cause: cause });
    }
    expect(post[seat].state.stack.find(({ id }) => id === entryId)).toMatchObject({
      source_id: source, kind: { type: "ActivatedAbility" },
    });
    const flights = present(source, pre[seat], post[seat]);
    expect(flights, `seat ${seat} gets one flight`).toHaveLength(1);
    const [, mode, , board] = flights[0];
    expect(mode).toBe("activation-copy");
    expect(board.objectId).toBe(entryId);
    const request = JSON.stringify(flights[0]).toLowerCase();
    for (const value of identity) expect(request, `seat ${seat}'s flight`).not.toContain(value);
    return flights[0];
  });
}

describe("activation copy of a face-down permanent's granted ability", () => {
  it("flies the public Manifest marker for both seats", async () => {
    await startGame();
    await createCard("Whisperwood Elemental", "Battlefield");
    const longbow = await createCard("Viridian Longbow", "Battlefield");
    // The end step trigger manifests, and the next turn ends summoning sickness.
    await advanceToMain((await state()).turn_number);
    const manifested = Object.values((await state()).objects)
      .filter((object) => object.zone === "Battlefield" && object.face_down);
    expect(manifested).toHaveLength(1);
    const source = manifested[0].id;
    await equip(longbow, source);

    const flights = expectConcealedFlights(source, await activatePing(source), "Manifest");

    const marker = faceDownMarkerRef(true, "Manifest");
    expect(marker).not.toBeNull();
    for (const [snapshot, , , board] of flights) {
      const face = { cardName: "", faceDownMarker: true, tokenImageRef: marker };
      expect(snapshot).toMatchObject(face);
      expect(board.endFace).toMatchObject(face);
    }
  }, 120_000);

  it("flies a plain card back for both seats where no marker is printed", async () => {
    await startGame();
    const source = await createCard(SECRET, "Battlefield");
    const conversion = await createCard("Cyber Conversion", "Hand");
    await addMana(["Blue", "Blue"]);
    await submit({
      type: "CastSpell",
      data: { object_id: conversion, card_id: (await state()).objects[conversion].card_id, targets: [] },
    });
    // A single legal target may be taken without asking.
    if ((await state()).waiting_for.type === "TargetSelection") {
      await submit({ type: "ChooseTarget", data: { target: { Object: source } } });
    }
    await resolveStack();
    expect((await state()).objects[source].face_down).toBe(true);
    const longbow = await createCard("Viridian Longbow", "Battlefield");
    await advanceToMain((await state()).turn_number);
    await equip(longbow, source);

    const flights = expectConcealedFlights(source, await activatePing(source), "TurnedFaceDown");

    for (const [snapshot, , , board] of flights) {
      expect(snapshot).toBeNull();
      expect(board.endFace).toBeNull();
    }
  }, 120_000);
});
