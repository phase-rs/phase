import { Scene, Texture } from "three";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import type { ObjectId } from "../../../../adapter/types.ts";
import { BOARD_LAND_MS, BOARD_LAND_PRESS_MS, type BoardFlightTiming } from "../../../../animation/boardMotion.ts";
import { GrowDeparture } from "../../../../animation/growDeparture.ts";
import { GROW_LATE_LOOK_MS, GROW_READY_MAX_MS, TEXT_GONE_AT } from "../../../../animation/growMotion.ts";
import { CARD_ASPECT } from "../../../../constants/ui.ts";
import { useGameStore } from "../../../../stores/gameStore.ts";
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

const X = 7;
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
  const finish = vi.fn<() => void>();
  const dispose = vi.fn<() => void>();
  const tile: GrowTile = { poll, paint, preparePaint: (pose) => () => paint(pose), finish, dispose };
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

it("prepares a loaded WebGL face while it is still resting and disposes it if cancelled", () => {
  const fake = setupGrow("wait");
  const due = 1000;
  const harness = flyGrow({ board: { ...boardFor("resolve-permanent"), timing: { leaveAtMs: due } } });
  Object.defineProperty(harness.faceImage, "complete", { value: true });
  Object.defineProperty(harness.faceImage, "naturalWidth", { value: 100 });
  expect(harness.frame(due - 80)).toBe(true);
  expect(growMock.create).toHaveBeenCalledWith(X, harness.faceImage);
  expect(fake.poll).toHaveBeenCalledWith("prepare");
  expect(fake.paint).not.toHaveBeenCalled();
  expect(harness.flight.currentState()).toMatchObject({ x: FROM.x, y: FROM.y });
  harness.flight.dispose(true);
  expect(fake.dispose).toHaveBeenCalledTimes(1);
  expect(fake.finish).not.toHaveBeenCalled();
});

it.each(["deadline", "ready", "disposed"] as const)("decides four WebGL departures together (%s)", (outcome) => {
  const due = 100;
  const departure = new GrowDeparture(due);
  const flights = Array.from({ length: 4 }, (_, index) => {
    const fake = setupGrow(index === 3 ? "wait" : "grow");
    growMock.create.mockReturnValueOnce(fake.tile);
    const board = boardFor("resolve-permanent");
    const harness = flyGrow({ board: {
      ...board, timing: { leaveAtMs: due }, growMember: departure.join(board.signal),
    } });
    return { fake, harness };
  });
  const advance = (now: number, count = flights.length) => {
    for (const { harness } of flights.slice(0, count)) harness.frame(now);
  };
  advance(due);
  for (const { fake } of flights) expect(fake.paint).not.toHaveBeenCalled();

  if (outcome === "deadline") {
    advance(due + GROW_READY_MAX_MS - 1);
    for (const { fake } of flights) expect(fake.dispose).not.toHaveBeenCalled();
    advance(due + GROW_READY_MAX_MS);
    for (const { fake, harness } of flights) {
      expect(fake.dispose).toHaveBeenCalledTimes(1);
      expect(harness.host.scene.getObjectByName("card-flight")?.visible).toBe(true);
    }
    flights[3].fake.setPoll("grow");
    advance(due + GROW_READY_MAX_MS + 16);
    for (const { fake } of flights) expect(fake.paint).not.toHaveBeenCalled();
    return;
  }
  if (outcome === "disposed") flights[3].harness.flight.dispose(true);
  else flights[3].fake.setPoll("grow");
  advance(due + 16, outcome === "disposed" ? 3 : 4);
  for (const { fake } of flights.slice(0, 3)) expect(fake.paints[0]?.t).toBe(0);
  if (outcome === "disposed") {
    expect(flights[3].fake.dispose).toHaveBeenCalledTimes(1);
    expect(flights[3].fake.paint).not.toHaveBeenCalled();
  } else {
    expect(flights[3].fake.paints[0]?.t).toBe(0);
  }
});

it("includes a late WebGL member in a waiting group's picture decision", () => {
  const due = 100;
  const departure = new GrowDeparture(due);
  const join = (readiness: PollResult) => {
    const fake = setupGrow(readiness);
    growMock.create.mockReturnValueOnce(fake.tile);
    const board = boardFor("resolve-permanent");
    const harness = flyGrow({ board: {
      ...board, timing: { leaveAtMs: due }, growMember: departure.join(board.signal),
    } });
    return { fake, harness };
  };
  const first = join("grow");
  const second = join("wait");
  first.harness.frame(due);
  second.harness.frame(due);
  const late = join("wait");
  second.fake.setPoll("grow");

  const cards = [first, second, late];
  for (const { fake, harness } of cards) {
    harness.frame(due + 16);
    expect(fake.paint).not.toHaveBeenCalled();
    expect(fake.dispose).not.toHaveBeenCalled();
  }
  for (const { fake, harness } of cards) {
    harness.frame(due + GROW_READY_MAX_MS);
    expect(fake.dispose).toHaveBeenCalledTimes(1);
    expect(fake.paint).not.toHaveBeenCalled();
  }
});

it("gives a face loader that joins a waiting slot time to prepare after attaching", () => {
  const due = 100;
  const departure = new GrowDeparture(due);
  const first = departure.join(new AbortController().signal);
  first.watch(() => "grow");
  const second = departure.join(new AbortController().signal);
  second.watch(() => "wait");
  expect(first.decide(due)).toBe("wait");

  const pending = departure.join(new AbortController().signal);
  const loadedAt = due + GROW_READY_MAX_MS + 16;
  second.watch(() => "grow");
  expect(first.decide(loadedAt)).toBe("wait");
  pending.watch(() => "wait");
  expect(first.decide(loadedAt + 16)).toBe("wait");
  pending.watch(() => "grow");
  expect(first.decide(loadedAt + 80)).toBe("grow");
});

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
    flip: options.flip ?? "none",
    pace: 1,
    delayMs: 0,
    wash: null,
    rest: null,
    tier: "reduced",
    aim: () => target,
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
  const board = boardFor("resolve-permanent");
  const harness = flyGrow({ board: { ...board, growMember: new GrowDeparture(0).join(board.signal) } });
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

it("ends the flight on a stale tile without drawing the card again", () => {
  const fake = setupGrow("grow");
  fake.setPaintResult("stale");
  const harness = flyGrow();

  expect(harness.frame(0)).toBe(false);
  expect(fake.paints).toHaveLength(1);
  expect(fake.dispose).toHaveBeenCalledTimes(1);
  expect(fake.finish).not.toHaveBeenCalled();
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

it("calls finish when the flight releases after the press", () => {
  const fake = setupGrow("grow");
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

it("hands the original solo grow deadline to Classic on context loss while resting", () => {
  const fake = setupGrow("wait");
  const due = 1000;
  const timing: BoardFlightTiming = { leaveAtMs: due };
  const board = boardFor("resolve-permanent");
  const growMember = new GrowDeparture(due).join(board.signal);
  const onContextLost = vi.fn(() => timing.growWaitUntilMs);
  const harness = flyGrow({ board: { ...board, timing, growMember }, onContextLost });
  Object.defineProperty(harness.faceImage, "complete", { value: true });
  Object.defineProperty(harness.faceImage, "naturalWidth", { value: 100 });
  harness.frame(due - 16);
  expect(fake.poll).toHaveBeenCalledWith("prepare");
  expect(timing.growWaitUntilMs).toBeUndefined();

  harness.frame(due + GROW_READY_MAX_MS);
  harness.frame(due + GROW_READY_MAX_MS + 16);
  harness.flight.contextLost();

  expect(onContextLost).toHaveReturnedWith(due + GROW_READY_MAX_MS + GROW_LATE_LOOK_MS);
  expect(timing.startedAtMs).toBeUndefined();
  expect(fake.paint).not.toHaveBeenCalled();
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
