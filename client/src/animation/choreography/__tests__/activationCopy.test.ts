import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameObject, GameState, ObjectId, Zone } from "../../../adapter/types.ts";
import type { AnimationImageSnapshot } from "../../../components/animation/ResolvedAnimationImage.tsx";
import { faceDownMarkerRef } from "../../../components/card/faceDownMarker.ts";
import { isAutomaticPassHeld } from "../../../game/automaticPassHold.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildObjectMap, gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";
import { ACTIVATION_COPY_MS, boardFlightFrame, boardFlightMs } from "../../boardMotion.ts";
import { normalizeEvents } from "../../eventNormalizer.ts";
import type { BoardArcRequest, ChoreographyContext } from "../../presenters/types.ts";
import { hasActivationCopy, presentActivationCopy } from "../activationCopy.ts";

const SOURCE = 100;
const ENTRY = 70;

interface Copy { face: string | null; marker?: string | null; mode: string; pace: number; board: BoardArcRequest }
let copies: Copy[];

function context(overrides: Partial<ChoreographyContext> = {}): ChoreographyContext {
  return {
    stepEffects: [], snapshotSeq: 5, pace: 1, vfxQuality: "full", reduceMotion: false,
    classic: {
      spawnCastArc: (snapshot: AnimationImageSnapshot | null, mode: string, pace: number, board: BoardArcRequest) =>
        copies.push({ face: snapshot?.cardName ?? null, marker: snapshot?.tokenImageRef?.face_name, mode, pace, board }),
    },
    ...overrides,
  } as unknown as ChoreographyContext;
}

type Occurrence = Partial<Pick<GameObject, "face_down" | "face_down_cause" | "incarnation" | "display_source">>;
const card = (factory: typeof gameObjectFactory, zone: Zone, extra: Occurrence) =>
  factory.params({ zone, incarnation: 2, display_visible_to_viewer: true, ...extra }).build();
// Shivan Dragon: {4}{R}{R} 5/5 flying, "{R}: This creature gets +1/+0 until end of turn."
const dragon = (zone: Zone = "Battlefield", extra: Occurrence = {}) =>
  card(gameObjectFactory.withId(SOURCE).named("Shivan Dragon").creature(5, 5).withCost(["Red", "Red"], 4)
    .params({ keywords: ["Flying"], base_keywords: ["Flying"] }), zone, extra);
// Bomat Courier: {1} 1/1 haste, sacrifices itself to pay for its ability.
const courier = (zone: Zone = "Battlefield", extra: Occurrence = {}) =>
  card(gameObjectFactory.withId(SOURCE).named("Bomat Courier").creature(1, 1).withCost([], 1)
    .params({ keywords: ["Haste"], base_keywords: ["Haste"], card_types: { core_types: ["Artifact", "Creature"] } }), zone, extra);
// Censor: {1}{U} instant with cycling {U}, activated from hand.
const censor = (zone: Zone = "Hand") =>
  card(gameObjectFactory.withId(SOURCE).named("Censor").instant().withCost(["Blue"], 1), zone, {});
const entry = (id: ObjectId = ENTRY, announced: number | undefined = 2) => buildStackEntry({
  id, source_id: SOURCE, controller: 0,
  kind: { type: "ActivatedAbility", data: { source_id: SOURCE, ability: { targets: [], announced_source_incarnation: announced } } },
});
const activated = (data: Partial<Extract<GameEvent, { type: "AbilityActivated" }>["data"]> = {}): GameEvent =>
  ({ type: "AbilityActivated", data: { player_id: 0, source_id: SOURCE, kind: "Normal", stack_entry: ENTRY, ...data } });

function present(event: GameEvent, pre: GameState, post: GameState, overrides?: Partial<ChoreographyContext>): void {
  useGameStore.setState({ gameState: pre });
  useAnimationStore.getState().setAnimationNewState(post);
  for (const effect of normalizeEvents([event]).flatMap((step) => step.effects)) presentActivationCopy(effect, context(overrides));
}
const state = (objects: ReturnType<typeof dragon>[], stack: ReturnType<typeof entry>[] = []) =>
  buildGameState({ objects: buildObjectMap(...objects), stack });

function placePermanent(rect = new DOMRect(300, 500, 90, 64)): HTMLElement {
  const el = document.createElement("div");
  el.setAttribute("data-permanent-card", String(SOURCE));
  el.getBoundingClientRect = () => rect;
  Object.defineProperty(el, "offsetWidth", { value: rect.width });
  Object.defineProperty(el, "offsetHeight", { value: rect.height });
  document.body.append(el);
  return el;
}

beforeEach(() => {
  copies = [];
  useGameStore.getState().reset();
  usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop" });
  placePermanent();
});

afterEach(() => {
  for (const { board } of copies) board.onSettled?.();
  document.body.replaceChildren();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  vi.restoreAllMocks();
});

describe("activation copy", () => {
  it("leaves as the board shows the permanent and lands as the entry's printed card in 264 ms", () => {
    const post = state([dragon()], [entry()]);
    const event = activated();
    present(event, state([dragon()]), post);

    expect(copies).toHaveLength(1);
    const [{ face, mode, board }] = copies;
    expect(face).toBe("Shivan Dragon");
    expect(boardFlightMs(mode as "activation-copy")).toBe(ACTIVATION_COPY_MS);
    expect(ACTIVATION_COPY_MS).toBe(264);
    expect(board).toMatchObject({ objectId: ENTRY, from: { x: 345, y: 532, w: 90, h: 64 }, imageSize: "art_crop", arrivalImageSize: "normal" });
    expect(board.accepts(post, new Set([event]))).toBe(true);
    expect(board.accepts({ ...post }, new Set([event]))).toBe(false);
    expect(board.accepts(post, new Set())).toBe(false);
    expect(board.stillThere(state([dragon()]))).toBe(false);
  });

  it.each([
    [98, 99],
    [99, 100],
    [100, 99],
  ])("snapshot policy: applies pressure across stack depths %i → %i", (preDepth, postDepth) => {
    const lower = Array.from({ length: 100 }, (_, i) => entry(1000 + i));
    const pre = state([dragon()], lower.slice(0, preDepth));
    const post = state([dragon()], [...lower.slice(0, postDepth - 1), entry()]);
    const event = activated();
    const willCopy = Math.max(preDepth, postDepth) < 100;
    const [effect] = normalizeEvents([event]).flatMap((step) => step.effects);
    // Choreography plans from the supplied snapshots, before presentation updates its stores.
    expect(hasActivationCopy(effect, context(), pre, post)).toBe(willCopy);
    present(event, pre, post);
    expect(copies).toHaveLength(willCopy ? 1 : 0);
    if (willCopy) {
      expect(copies[0].board.stillThere(state([dragon()], [...post.stack, entry(2000)]))).toBe(false);
    }
  });

  it("is still near its source a quarter of the way through its flight", () => {
    const from = { x: 0, y: 0, w: 90, h: 64, angleDeg: 0 };
    const at = (elapsed: number) => boardFlightFrame("activation-copy", from, { ...from, x: 100 }, elapsed, ACTIVATION_COPY_MS, 0, null).x;
    expect(at(ACTIVATION_COPY_MS / 4)).toBeLessThan(20);
    expect(at(ACTIVATION_COPY_MS)).toBe(100);
  });

  it("follows a source that its own cost removes", () => {
    present(activated(), state([courier()]), state([courier("Graveyard", { incarnation: 3 })], [entry()]));
    expect(copies).toHaveLength(1);
  });

  it("holds the automatic pass until the copy settles", () => {
    present(activated(), state([dragon()]), state([dragon()], [entry()]));
    expect(isAutomaticPassHeld()).toBe(true);
    copies[0].board.onSettled?.();
    expect(isAutomaticPassHeld()).toBe(false);
  });

  it("covers its entry until the entry's picture can be painted, for at most 400 ms", async () => {
    present(activated(), state([dragon()]), state([dragon()], [entry()]));
    const { holdLanding } = copies[0].board;
    // The 400 ms run from the first time the landing is asked about.
    const now = vi.spyOn(performance, "now").mockReturnValue(1_000);
    expect(holdLanding?.(), "no entry to wait for").toBe(false);

    const row = document.createElement("div");
    row.setAttribute("data-stack-entry", String(ENTRY));
    let shown = new DOMRect(600, 100, 112, 156);
    row.getBoundingClientRect = () => shown;
    document.body.append(row);
    expect(holdLanding?.(), "settled without a picture").toBe(false);
    const tile = document.createElement("div");
    tile.setAttribute("data-stack-art-loading", "");
    row.append(tile);
    shown = new DOMRect(600, -100, 112, 156);
    expect(holdLanding?.(), "the copy lands on the panel, not on a card cut off by it").toBe(false);
    shown = new DOMRect(600, 100, 112, 156);
    expect(holdLanding?.(), "the entry is still a loading tile").toBe(true);
    now.mockReturnValue(1_399);
    expect(holdLanding?.()).toBe(true);
    now.mockReturnValue(1_400);
    expect(holdLanding?.(), "a picture that never comes").toBe(false);

    now.mockReturnValue(1_100);
    const picture = document.createElement("img");
    Object.defineProperties(picture, { complete: { value: true }, naturalWidth: { value: 488 } });
    picture.decode = () => Promise.resolve();
    tile.replaceWith(picture);
    expect(holdLanding?.(), "loaded, not yet decoded").toBe(true);
    await Promise.resolve();
    await Promise.resolve();
    expect(holdLanding?.()).toBe(false);
  });

  it("stays over its entry while the stack is still sliding it into place, for at most 400 ms", () => {
    present(activated(), state([dragon()]), state([dragon()], [entry()]));
    const { aim, holdLanding } = copies[0].board;
    const row = document.createElement("div");
    row.setAttribute("data-stack-entry", String(ENTRY));
    let left = 660;
    row.getBoundingClientRect = () => new DOMRect(left, 100, 112, 156);
    document.body.append(row);
    const now = vi.spyOn(performance, "now").mockReturnValue(1_000);
    aim();
    aim();
    expect(holdLanding?.(), "the slide has not painted its first step").toBe(true);
    left = 640;
    aim();
    expect(holdLanding?.(), "the entry is on its way").toBe(true);
    aim();
    expect(holdLanding?.(), "one still frame").toBe(true);
    aim();
    expect(holdLanding?.(), "it has stopped").toBe(false);
    left = 621;
    aim();
    now.mockReturnValue(1_400);
    expect(holdLanding?.(), "a stack that never stops").toBe(false);
  });

  it("aims at the live row, not at one that is leaving and still groups its entry", () => {
    present(activated(), state([dragon()]), state([dragon()], [entry()]));
    const { aim, holdLanding } = copies[0].board;
    const row = (left: number, attributes: Record<string, string>) => {
      const element = document.createElement("div");
      for (const [name, value] of Object.entries(attributes)) element.setAttribute(name, value);
      element.getBoundingClientRect = () => new DOMRect(left, 100, 112, 156);
      document.body.append(element);
      return element;
    };
    // The same ability twice: the older entry's row leaves while the newer copy flies.
    row(300, { "data-stack-entry": "69", "data-grouped-ids": `69 ${ENTRY}`, "data-stack-departing": "" });
    row(600, { "data-stack-entry": String(ENTRY) }).innerHTML = "<div data-stack-art-loading></div>";
    expect(aim()?.x).toBe(656);
    aim();
    aim();
    expect(holdLanding?.(), "the live row's picture is on the way").toBe(true);
  });

  it("shows only the back of a face-down source, even to the player who may look at it", () => {
    present(activated(), state([dragon("Battlefield", { face_down: true })]), state([dragon("Battlefield", { face_down: true })], [entry()]));
    expect(copies[0]).toMatchObject({ face: null, board: { endFace: null } });
  });

  it("shows the public marker the board shows for a manifested source, and never its name", () => {
    const manifested = dragon("Battlefield", { face_down: true, face_down_cause: "Manifest" });
    present(activated(), state([manifested]), state([manifested], [entry()]));
    const marker = faceDownMarkerRef(true, "Manifest")?.face_name;
    expect(marker).toBeTruthy();
    expect(copies[0].board.endFace?.faceDownMarker).toBe(true);
    expect(copies[0]).toMatchObject({ face: "", marker, board: { imageSize: "normal", arrivalImageSize: "normal" } });
  });

  it("shows a token's full picture, as the board does", () => {
    const token = dragon("Battlefield", { display_source: "Token" });
    present(activated(), state([token]), state([token], [entry()]));
    expect(copies[0].board.imageSize).toBe("normal");
    expect(copies[0].board.arrivalImageSize).toBe("normal");
  });

  it("uses the full card where the board shows full cards", () => {
    usePreferencesStore.setState({ battlefieldCardDisplay: "full_card" });
    present(activated(), state([dragon()]), state([dragon()], [entry()]));
    expect(copies[0].board.imageSize).toBe("normal");
    expect(copies[0].board.arrivalImageSize).toBe("normal");
  });

  it.each<[string, GameEvent, GameState, GameState]>([
    ["an ability activated from hand", activated(), state([censor()]), state([censor("Graveyard")], [entry()])],
    ["a mana ability", activated({ kind: "Mana", stack_entry: undefined }), state([dragon()]), state([dragon()])],
    ["an activation with no entry named", activated({ stack_entry: undefined }), state([dragon()]), state([dragon()], [entry()])],
    ["an ability that already left the stack", activated(), state([dragon()]), state([dragon()])],
    ["another occurrence of the source", activated(), state([dragon("Battlefield", { incarnation: 1 })]), state([dragon()], [entry()])],
  ])("makes no copy for %s", (_, event, pre, post) => {
    present(event, pre, post);
    expect(copies).toEqual([]);
  });

  it.each<[string, Partial<ChoreographyContext>]>([
    ["reduced motion", { reduceMotion: true }],
    ["minimal effects", { vfxQuality: "minimal" }],
    ["a stopped pace", { pace: 0 }],
  ])("makes no copy and holds no pass under %s", (_, overrides) => {
    present(activated(), state([dragon()]), state([dragon()], [entry()]), overrides);
    expect(copies).toEqual([]);
    expect(isAutomaticPassHeld()).toBe(false);
  });

  it("makes no copy and holds no pass from an open drawer, which covers the stack", () => {
    const drawer = document.createElement("div");
    drawer.setAttribute("role", "dialog");
    document.body.append(drawer);
    drawer.append(placePermanent(new DOMRect(900, 200, 90, 64)));
    present(activated(), state([dragon()]), state([dragon()], [entry()]));
    expect(copies).toEqual([]);
    expect(isAutomaticPassHeld()).toBe(false);
  });

  it("gives each of two activations in one commit its own copy", () => {
    const post = state([dragon()], [entry(), entry(ENTRY + 1)]);
    present(activated(), state([dragon()]), post);
    present(activated({ stack_entry: ENTRY + 1 }), state([dragon()]), post);
    expect(copies.map(({ board }) => board.objectId)).toEqual([ENTRY, ENTRY + 1]);
    copies[0].board.onSettled?.();
    expect(isAutomaticPassHeld()).toBe(true);
    copies[1].board.onSettled?.();
    expect(isAutomaticPassHeld()).toBe(false);
  });

  it("makes no copy for a source scrolled off the screen", () => {
    document.body.replaceChildren();
    placePermanent(new DOMRect(-400, 500, 90, 64));
    present(activated(), state([dragon()]), state([dragon()], [entry()]));
    expect(copies).toEqual([]);
  });

  it("makes no copy for a source scrolled out of its row", () => {
    document.body.replaceChildren();
    // The seats end 20 px into the card: it is in the window, mostly hidden under what clips it.
    const seats = document.createElement("div");
    seats.setAttribute("data-split-seats", "");
    seats.getBoundingClientRect = () => new DOMRect(0, 0, 1920, 520);
    seats.append(placePermanent());
    document.body.append(seats);
    present(activated(), state([dragon()]), state([dragon()], [entry()]));
    expect(copies).toEqual([]);
  });
});
