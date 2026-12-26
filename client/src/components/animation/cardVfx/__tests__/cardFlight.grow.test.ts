import { Scene, Texture } from "three";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import type { ObjectId } from "../../../../adapter/types.ts";
import { BOARD_LAND_MS, BOARD_LAND_PRESS_MS, type BoardFlightTiming } from "../../../../animation/boardMotion.ts";
import { GROW_LATE_LOOK_MS, GROW_READY_MAX_MS, TEXT_GONE_AT } from "../../../../animation/growMotion.ts";
import { CARD_ASPECT } from "../../../../constants/ui.ts";
import { useGameStore } from "../../../../stores/gameStore.ts";
import { buildObjectMap, gameObjectFactory } from "../../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../../test/factories/gameStateFactory.ts";
import type { Aim, CardPose } from "../cardAnchors.ts";
import {
  type CardFlightParams,
  createCardFlight,
  type FlightFlip,
  type FlightRelease,
  type CardFlight,
  restingState,
} from "../cardFlight.ts";
import type { CardFlightRoute } from "../cardFlightSpecs.ts";
import type { EffectHost } from "../cardVfxScene.ts";
import type { GrowPaint, GrowTile } from "../growTile.ts";

const growMock = vi.hoisted(() => ({
  create: vi.fn<(id: ObjectId, face: HTMLImageElement) => GrowTile | null>(),
}));

vi.mock("../growTile.ts", () => ({
  createGrowTile: growMock.create,
}));

vi.mock("../../../../services/scryfall.ts", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../../../services/scryfall.ts")>()),
  resolveOracleIdSync: (name: string) => name.toLowerCase(),
  residentCardLayoutSync: (oracleId: string) => oracleId === "hexdrinker" ? "leveler" : "normal",
}));

const X = 7;
const LANDING_CARD = gameObjectFactory.withId(X).onBattlefield();
const CARD_H = 88;
const CARD_W = CARD_H * CARD_ASPECT;
const FROM: CardPose = { x: 100, y: 700, w: CARD_W, h: CARD_H, angleDeg: 0 };
const TO: CardPose = { x: 300, y: 200, w: CARD_W, h: CARD_H, angleDeg: 0 };
const ORIGIN = new DOMRect(0, 0, 1000, 800);
const RESOLVE: CardFlightRoute = { from: "Stack", to: "Battlefield", ownerId: 0 };
const CAST: CardFlightRoute = { from: "Hand", to: "Stack", ownerId: 0 };
const PRESS_DONE_MS = BOARD_LAND_MS + BOARD_LAND_PRESS_MS;

type PollResult = "wait" | "grow" | "today";
type PaintResult = "drawn" | "card" | "stale";

function makeGrowTile(initial: PollResult = "grow") {
  let pollResult: PollResult = initial;
  let paintResult: PaintResult = "card";
  const paints: GrowPaint[] = [];
  const poll = vi.fn<() => PollResult>(() => pollResult);
  const paint = vi.fn<(pose: GrowPaint) => PaintResult>((pose) => {
    paints.push(pose);
    return paintResult;
  });
  const finish = vi.fn(() => true);
  const dispose = vi.fn<() => void>();
  const tile = {
    poll,
    startTravel: () => pollResult === "grow",
    paint,
    preparePaint: (pose: GrowPaint) => () => paint(pose),
    finish,
    dispose,
  };
  return {
    tile,
    poll,
    paint,
    finish,
    dispose,
    paints,
    setPoll(next: PollResult) {
      pollResult = next;
    },
    setPaintResult(next: PaintResult) {
      paintResult = next;
    },
  };
}

function setupGrow(initial: PollResult = "grow") {
  const fake = makeGrowTile(initial);
  growMock.create.mockReturnValue(fake.tile);
  return fake;
}

function boardFor(mode: "resolve-permanent" | "cast"): NonNullable<CardFlightParams["board"]> {
  return { mode, complete: vi.fn<() => void>(), signal: new AbortController().signal };
}

interface FlyOptions {
  front?: Texture | null;
  flip?: FlightFlip;
  board?: NonNullable<CardFlightParams["board"]>;
  route?: CardFlightRoute;
  origin?: DOMRect;
  onContextLost?: () => void;
  aim?: () => Aim;
  startBack?: CardFlightParams["startBack"];
}

function flyGrow(options: FlyOptions = {}) {
  const faceImage = document.createElement("img");
  const front = options.front === undefined ? new Texture(faceImage) : options.front;
  const origin = options.origin ?? ORIGIN;
  const effectHost: EffectHost = {
    scene: new Scene(),
    backTexture: new Texture(),
    placeholderTexture: new Texture(),
    canvasOrigin: () => origin,
  };
  const releases: FlightRelease[] = [];
  const target: Aim = {
    kind: "own",
    el: document.createElement("div"),
    pose: TO,
    opacity: 1,
    faceImagesSettled: true,
  };
  const flight: CardFlight = createCardFlight(effectHost, {
    objectId: X,
    route: options.route ?? RESOLVE,
    from: restingState(FROM, options.flip ?? "none"),
    front,
    back: effectHost.backTexture,
    startBack: options.startBack,
    flip: options.flip ?? "none",
    pace: 1,
    delayMs: 0,
    wash: null,
    rest: null,
    tier: "reduced",
    aim: options.aim ?? (() => target),
    committed: () => false,
    board: options.board ?? boardFor("resolve-permanent"),
    ...(options.onContextLost && { onContextLost: options.onContextLost }),
    onRelease: (reason) => releases.push(reason),
  });
  return {
    flight,
    host: effectHost,
    releases,
    faceImage,
    frame: (ms: number) => flight.update(ms),
  };
}

beforeEach(() => {
  growMock.create.mockReset();
  useGameStore.setState({
    gameState: buildGameState({ objects: buildObjectMap(LANDING_CARD.creature().build()) }),
  });
});

afterEach(() => {
  document.body.replaceChildren();
  useGameStore.getState().reset();
});

it.each<[string, () => FlyOptions]>([
  ["a cast flight", () => ({ route: CAST, front: new Texture(document.createElement("img")), board: boardFor("cast") })],
  ["a null front", () => ({ front: null })],
  ["a texture whose image is not an HTMLImageElement", () => ({ front: new Texture(document.createElement("canvas")) })],
])("does not create a grow tile for %s", (_name, makeOptions) => {
  const harness = flyGrow(makeOptions());
  harness.frame(0);
  harness.frame(16);
  expect(growMock.create).not.toHaveBeenCalled();
});

it("waits on wait and leaves once the grow tile says grow", () => {
  const fake = setupGrow("wait");
  const harness = flyGrow();
  expect(harness.frame(0)).toBe(true);
  expect(growMock.create).toHaveBeenCalledWith(X, harness.faceImage);
  expect(fake.paints).toHaveLength(0);
  expect(harness.releases).toEqual([]);

  const waitMs = GROW_READY_MAX_MS / 2;
  harness.frame(waitMs);
  expect(fake.paints).toHaveLength(0);
  fake.setPoll("grow");
  harness.frame(waitMs + 16);
  expect(fake.paints).toHaveLength(1);
  expect(fake.paints[0].t).toBe(0);
  harness.frame(waitMs + 32);
  expect(fake.paints).toHaveLength(2);
  expect(fake.paints[1].x).toBeGreaterThan(fake.paints[0].x);
  expect(fake.finish).not.toHaveBeenCalled();
});

it.each([2, 3, 4])("flies %i staggered WebGL arrivals on main's path and release clock", (count) => {
  setupGrow("wait");
  const due = 1000;
  const flights = Array.from({ length: count }, (_, index) => {
    const timing: BoardFlightTiming = { leaveAtMs: due + index * 16, skipGrow: true };
    return { ...flyGrow({ board: { ...boardFor("resolve-permanent"), timing }, route: { ...RESOLVE, from: "Hand" } }), timing };
  });
  for (const { frame } of flights) frame(due - 1);
  for (const { frame, timing, flight, host, releases } of flights) {
    const due = timing.leaveAtMs;
    frame(due - 1);
    expect(timing.startedAtMs).toBeUndefined();
    expect(flight.currentState().x).toBe(FROM.x);
    frame(due);
    expect(timing.startedAtMs).toBe(due);
    frame(due + BOARD_LAND_MS / 4);
    expect(flight.currentState().x).toBeCloseTo(FROM.x + (TO.x - FROM.x) * 0.25 ** 1.6, 6);
    frame(due + BOARD_LAND_MS);
    expect(flight.currentState().x).toBeCloseTo(TO.x, 6);
    frame(due + BOARD_LAND_MS + 30);
    const mesh = host.scene.getObjectByName("card-flight")!;
    expect(mesh.scale.x).toBeCloseTo(CARD_W * 1.025, 6);
    expect(mesh.scale.y).toBeCloseTo(CARD_H * 0.96, 6);
    frame(due + PRESS_DONE_MS - 1);
    expect(releases).toEqual([]);
    frame(due + PRESS_DONE_MS);
    expect(releases).toEqual(["land"]);
  }
  expect(growMock.create).not.toHaveBeenCalled();
});

it("hands the first grow deadline to Classic on context loss while resting", () => {
  const fake = setupGrow("wait");
  const due = 1000;
  const timing: BoardFlightTiming = { leaveAtMs: due };
  const onContextLost = vi.fn(() => timing.growWaitUntilMs);
  const harness = flyGrow({ board: { ...boardFor("resolve-permanent"), timing }, onContextLost });
  harness.frame(due);
  harness.frame(due + GROW_READY_MAX_MS - 16);
  harness.flight.contextLost();
  expect(onContextLost).toHaveReturnedWith(due + GROW_READY_MAX_MS);
  expect(timing.startedAtMs).toBeUndefined();
  expect(fake.paint).not.toHaveBeenCalled();
});

it("hands Classic the takeoff time and chosen landing on early context loss", () => {
  const fake = setupGrow("grow");
  const due = 1000;
  const timing: BoardFlightTiming = { leaveAtMs: due };
  const onContextLost = vi.fn(() => ({ ...timing }));
  const { flight, frame, releases } = flyGrow({ board: { ...boardFor("resolve-permanent"), timing }, onContextLost });
  frame(due);
  frame(due + 70);
  expect(flight.currentState().x).toBeCloseTo(FROM.x + (TO.x - FROM.x) * 0.25 ** 1.6, 6);
  flight.contextLost();
  expect(onContextLost).toHaveReturnedWith({
    leaveAtMs: due,
    startedAtMs: due,
    landing: { power: 1.6, pressX: 1.025, pressY: 0.96, specks: 70, dust: true },
  });
  expect(releases).toEqual([]);
  expect(fake.finish).not.toHaveBeenCalled();
});

it("leaves after GROW_READY_MAX_MS, disposes the grow tile and flies visible as before", () => {
  const fake = setupGrow("wait");
  const timeout = flyGrow();
  timeout.frame(0);
  expect(timeout.frame(GROW_READY_MAX_MS - 1)).toBe(true);
  expect(fake.dispose).not.toHaveBeenCalled();
  expect(fake.paints).toHaveLength(0);

  expect(timeout.frame(GROW_READY_MAX_MS)).toBe(true);
  expect(fake.dispose).toHaveBeenCalledTimes(1);
  expect(fake.paints).toHaveLength(0);
  expect(timeout.host.scene.getObjectByName("card-flight")?.visible).toBe(true);

  const control = flyGrow({ front: new Texture(document.createElement("canvas")) });
  control.frame(0);
  timeout.frame(GROW_READY_MAX_MS + 150);
  control.frame(150);
  const timed = timeout.flight.currentState();
  const baseline = control.flight.currentState();
  expect(timed.x).toBeCloseTo(baseline.x, 6);
  expect(timed.y).toBeCloseTo(baseline.y, 6);
  expect(timed.w).toBeCloseTo(baseline.w, 6);
  expect(timed.h).toBeCloseTo(baseline.h, 6);
  expect(timed.angleDeg).toBeCloseTo(baseline.angleDeg, 6);
  expect(timed.z).toBeCloseTo(baseline.z, 6);
  expect(timeout.host.scene.getObjectByName("card-flight")?.visible).toBe(true);
  expect(control.host.scene.getObjectByName("card-flight")?.visible).toBe(true);

  expect(timeout.frame(GROW_READY_MAX_MS + PRESS_DONE_MS - 1)).toBe(true);
  expect(timeout.frame(GROW_READY_MAX_MS + PRESS_DONE_MS)).toBe(false);
  expect(timeout.releases).toEqual(["land"]);
  expect(fake.finish).not.toHaveBeenCalled();
  expect(growMock.create).toHaveBeenCalledTimes(1);
});

it("counts the grow tile's wait from the first frame that looks, not from a missed leave time", () => {
  const fake = setupGrow("wait");
  const harness = flyGrow({ board: { ...boardFor("resolve-permanent"), timing: { leaveAtMs: 1000 } } });
  const late = 1000 + GROW_READY_MAX_MS + 30;
  harness.frame(0);
  harness.frame(late);
  expect(fake.dispose).not.toHaveBeenCalled();
  fake.setPoll("grow");
  harness.frame(late + 16);
  expect(fake.paints).toHaveLength(1);
  expect(fake.dispose).not.toHaveBeenCalled();
});

it("waits only GROW_LATE_LOOK_MS more after a late first look", () => {
  const fake = setupGrow("wait");
  const harness = flyGrow({ board: { ...boardFor("resolve-permanent"), timing: { leaveAtMs: 1000 } } });
  const late = 1000 + GROW_READY_MAX_MS + 30;
  harness.frame(0);
  harness.frame(late);
  harness.frame(late + GROW_LATE_LOOK_MS - 1);
  expect(fake.dispose).not.toHaveBeenCalled();
  harness.frame(late + GROW_LATE_LOOK_MS);
  expect(fake.dispose).toHaveBeenCalledTimes(1);
  expect(fake.paints).toHaveLength(0);
});

it("leaves at once when the grow tile says today", () => {
  const fake = setupGrow("today");
  const harness = flyGrow();
  expect(harness.frame(0)).toBe(true);
  expect(harness.releases).toEqual([]);
  expect(fake.dispose).toHaveBeenCalledTimes(1);
  expect(fake.paints).toHaveLength(0);
  expect(fake.finish).not.toHaveBeenCalled();
  expect(harness.host.scene.getObjectByName("card-flight")?.visible).toBe(true);
  expect(harness.frame(PRESS_DONE_MS)).toBe(false);
  expect(harness.releases).toEqual(["land"]);
});

it("leaves at once when there is no grow tile", () => {
  growMock.create.mockReturnValue(null);
  const harness = flyGrow();
  expect(harness.frame(0)).toBe(true);
  expect(harness.releases).toEqual([]);
  expect(growMock.create).toHaveBeenCalledTimes(1);
  expect(harness.host.scene.getObjectByName("card-flight")?.visible).toBe(true);
  expect(harness.frame(PRESS_DONE_MS)).toBe(false);
  expect(harness.releases).toEqual(["land"]);
});

it("paints in viewport coordinates and hides the GL card while paint claims the frame", () => {
  const fake = setupGrow("grow");
  fake.setPaintResult("drawn");
  const origin = new DOMRect(11, 23, 1000, 800);
  const harness = flyGrow({ origin });

  expect(harness.frame(0)).toBe(true);
  const first = fake.paints[0];
  const firstState = harness.flight.currentState();
  expect(first.x).toBeCloseTo(firstState.x + origin.left, 6);
  expect(first.y).toBeCloseTo(firstState.y + origin.top, 6);
  expect(harness.host.scene.getObjectByName("card-flight")?.visible).toBe(false);

  fake.setPaintResult("card");
  expect(harness.frame(16)).toBe(true);
  const second = fake.paints[1];
  const secondState = harness.flight.currentState();
  expect(second.x).toBeCloseTo(secondState.x + origin.left, 6);
  expect(second.y).toBeCloseTo(secondState.y + origin.top, 6);
  expect(harness.host.scene.getObjectByName("card-flight")?.visible).toBe(true);
});

it.each(["staggered", "sleeve-delayed"] as const)(
  "lands a %s WebGL flight whose tile is offscreen before takeoff",
  (delay) => {
    const timing: BoardFlightTiming = { leaveAtMs: delay === "staggered" ? 16 : 0 };
    const sleeve = { loading: delay === "sleeve-delayed", texture: null };
    let destination: Aim = { kind: "hold" };
    const harness = flyGrow({
      aim: () => destination,
      board: { ...boardFor("resolve-permanent"), timing },
      startBack: { seat: 0, image: sleeve },
    });

    expect(harness.frame(0)).toBe(true);
    expect(timing.startedAtMs).toBeUndefined();
    sleeve.loading = false;
    destination = { kind: "provisional", el: null, pose: TO };
    expect(harness.frame(16)).toBe(true);
    expect(timing.startedAtMs).toBe(16);
    harness.frame(16 + PRESS_DONE_MS);
    expect(harness.releases).toEqual(["land"]);
  },
);

it("ends a WebGL flight immediately when its landing disappears during the grow wait", () => {
  const fake = setupGrow("wait");
  const board = boardFor("resolve-permanent");
  let destination: Aim = { kind: "provisional", el: null, pose: TO };
  const aim = vi.fn(() => destination);
  const harness = flyGrow({ board, aim });

  expect(harness.frame(0)).toBe(true);
  expect(fake.poll).toHaveReturnedWith("wait");
  destination = { kind: "hold" };
  expect(harness.frame(GROW_READY_MAX_MS - 1)).toBe(false);
  expect(aim).toHaveBeenCalledTimes(2);
  expect(fake.paint).not.toHaveBeenCalled();
  harness.flight.dispose(false);
  expect(board.complete).toHaveBeenCalledTimes(1);
});

it("ends a full-card WebGL flight immediately when its original landing disappears", () => {
  setupGrow("today");
  const board = boardFor("resolve-permanent");
  let destination: Aim = { kind: "provisional", el: null, pose: TO };
  const harness = flyGrow({ board, aim: () => destination });

  expect(harness.frame(0)).toBe(true);
  destination = { kind: "hold" };
  expect(harness.frame(16)).toBe(false);
  harness.flight.dispose(false);
  expect(board.complete).toHaveBeenCalledTimes(1);
});

it("draws the card again and releases after the press when a painted grow tile goes stale", () => {
  const fake = setupGrow("grow");
  fake.setPaintResult("drawn");
  const harness = flyGrow();

  expect(harness.frame(0)).toBe(true);
  expect(harness.host.scene.getObjectByName("card-flight")?.visible).toBe(false);
  fake.setPaintResult("stale");
  expect(harness.frame(16)).toBe(true);
  expect(harness.host.scene.getObjectByName("card-flight")?.visible).toBe(true);
  expect(fake.dispose).toHaveBeenCalledTimes(1);
  expect(harness.frame(PRESS_DONE_MS - 1)).toBe(true);
  expect(harness.releases).toEqual([]);
  expect(harness.frame(PRESS_DONE_MS)).toBe(false);
  expect(fake.finish).not.toHaveBeenCalled();
  expect(harness.releases).toEqual(["land"]);
});

it.each([
  { label: "a leveler", card: LANDING_CARD.named("Hexdrinker").creature(2, 1) },
  { label: "a Class", card: LANDING_CARD.enchantment().params({ card_types: { subtypes: ["Class"] } }) },
  { label: "a Saga", card: LANDING_CARD.enchantment().params({ card_types: { subtypes: ["Saga"] } }) },
  { label: "a split card", card: LANDING_CARD.named("Dollmaker's Shop // Porcelain Gallery").enchantment() },
  { label: "a battle", card: LANDING_CARD.params({ card_types: { core_types: ["Battle"] } }) },
  { label: "a planeswalker", card: LANDING_CARD.planeswalker() },
  { label: "a token", card: LANDING_CARD.creature().params({ is_token: true, display_source: "Token" }) },
  { label: "a face-down card", card: LANDING_CARD.creature().params({ face_down: true }) },
])("matches main's WebGL takeoff and release for $label", ({ card }) => {
  useGameStore.setState({
    gameState: buildGameState({ objects: buildObjectMap(card.build()) }),
  });
  setupGrow("wait");
  const due = 1000;
  const timing: BoardFlightTiming = { leaveAtMs: due };
  const harness = flyGrow({ board: { ...boardFor("resolve-permanent"), timing } });
  expect(harness.faceImage.naturalWidth).toBe(0);
  harness.frame(due - 1);
  expect(timing.startedAtMs).toBeUndefined();
  expect(harness.frame(due)).toBe(true);
  expect(timing.startedAtMs).toBe(due);
  expect(timing.growWaitUntilMs).toBeUndefined();
  expect(growMock.create).not.toHaveBeenCalled();
  expect(harness.frame(due + PRESS_DONE_MS - 1)).toBe(true);
  expect(harness.releases).toEqual([]);
  expect(harness.frame(due + PRESS_DONE_MS)).toBe(false);
  expect(harness.releases).toEqual(["land"]);
});

it("hands the grow tile the arriving face of a hidden-hand card while the back turns away", () => {
  const fake = setupGrow("grow");
  const arrival = document.createElement("img");
  arrival.src = "https://cards.scryfall.io/normal/front/8/f/8f7a1b2c-3d4e-4f50-9a6b-7c8d9e0f1a2b.jpg?1783905591";
  // A hidden hand leaves showing the back (`startFace: null`): the GL layer
  // loads the end face as the front texture and flies a toFront turn.
  const harness = flyGrow({ front: new Texture(arrival), flip: "toFront" });

  expect(harness.frame(0)).toBe(true);
  expect(growMock.create).toHaveBeenCalledWith(X, arrival);
  expect(fake.paints[0].flip).toBeGreaterThan(Math.PI / 2);
  // Half way the front shows; the picture is now facing the viewer.
  expect(harness.frame(BOARD_LAND_MS * 0.5)).toBe(true);
  expect(fake.paints.at(-1)?.flip).toBeLessThan(Math.PI / 2);
});

it("does not check grow readiness after WebGL takeoff while the back still shows", () => {
  const fake = setupGrow("grow");
  const harness = flyGrow({ flip: "toFront" });
  expect(harness.frame(0)).toBe(true);
  expect(fake.paints[0].flip).toBeGreaterThan(Math.PI / 2);

  // A change would make the tile wait if the resting readiness check ran again.
  fake.poll.mockClear();
  fake.setPoll("wait");
  expect(harness.frame(BOARD_LAND_MS * 0.5)).toBe(true);
  expect(fake.paints.at(-1)?.flip).toBeLessThan(Math.PI / 2);
  expect(fake.poll).not.toHaveBeenCalled();
});

it("calls finish when the flight releases after the press", () => {
  const fake = setupGrow("grow");
  fake.setPaintResult("drawn");
  const harness = flyGrow();
  expect(harness.frame(0)).toBe(true);
  expect(harness.frame(PRESS_DONE_MS - 1)).toBe(true);
  expect(fake.finish).not.toHaveBeenCalled();
  expect(harness.frame(PRESS_DONE_MS)).toBe(false);
  expect(fake.finish).toHaveBeenCalledTimes(1);
  expect(harness.releases).toEqual(["land"]);
});

it("dispose disposes the grow tile", () => {
  const fake = setupGrow("wait");
  const harness = flyGrow();
  expect(harness.frame(0)).toBe(true);
  harness.flight.dispose(true);
  expect(fake.dispose).toHaveBeenCalledTimes(1);
});

it("hands to Classic on context loss before the grow picture fades the text", () => {
  const fake = setupGrow("grow");
  fake.setPaintResult("drawn");
  const onContextLost = vi.fn();
  const harness = flyGrow({ onContextLost });
  expect(harness.frame(0)).toBe(true);
  expect(harness.frame(BOARD_LAND_MS * TEXT_GONE_AT * 0.5)).toBe(true);
  expect(fake.paints.at(-1)?.t).toBeLessThan(TEXT_GONE_AT);

  harness.flight.contextLost();

  expect(onContextLost).toHaveBeenCalledTimes(1);
  expect(fake.finish).not.toHaveBeenCalled();
  expect(harness.releases).toEqual([]);
});

it("finishes the landing on context loss once the grow picture has faded the text", () => {
  const fake = setupGrow("grow");
  fake.setPaintResult("drawn");
  const onContextLost = vi.fn();
  const harness = flyGrow({ onContextLost });
  expect(harness.frame(0)).toBe(true);
  expect(harness.frame(BOARD_LAND_MS * (TEXT_GONE_AT + 0.01))).toBe(true);
  expect(fake.paints.at(-1)?.t).toBeGreaterThan(TEXT_GONE_AT);

  harness.flight.contextLost();

  expect(onContextLost).not.toHaveBeenCalled();
  expect(fake.finish).toHaveBeenCalledTimes(1);
  expect(harness.releases).toEqual(["land"]);
});
