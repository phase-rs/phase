import { type Mesh, PerspectiveCamera, Scene, type ShaderMaterial, Texture, Vector3 } from "three";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { FAN_SETTLE_MAX_MS } from "../../../../animation/cardFlightTiming.ts";
import type { LandingSpec } from "../../../../animation/landingSpec.ts";
import { useGameStore } from "../../../../stores/gameStore.ts";
import { buildGameState } from "../../../../test/factories/gameStateFactory.ts";
import { recordDrawRelease, resetDrawApproachEstimate } from "../../../../animation/drawApproach.ts";
import { CARD_ASPECT } from "../../../../constants/ui.ts";
import type { Aim, CardPose } from "../cardAnchors.ts";
import { BOARD_LAND_MS, BOARD_LAND_PRESS_MS, BOARD_LAND_PRESS_PEAK_MS, boardFlightMs, type BoardFlightWash } from "../../../../animation/boardMotion.ts";
import {
  QUIET_REMOVAL_DRAIN_MS, QUIET_REMOVAL_FLIGHT_MS, QUIET_REMOVAL_GROW,
  QUIET_REMOVAL_LEAD_MS, QUIET_REMOVAL_LIFT_MS, QUIET_REMOVAL_LIFT_PX,
} from "../../../../animation/quietRemoval.ts";
import {
  ABANDON_FADE_MS,
  ABSENT_FRAMES_AFTER_COMMIT,
  type BoardSurface,
  CARD_FLIGHT_MAX_AWAIT_MS,
  CAST_FLIGHT_MS,
  createCardFlight,
  type CardFlightParams,
  type CardVfxTier,
  flightPose,
  type FlightCurve,
  type FlightBackImage,
  type FlightRelease,
  HOLD_RISE_FRACTION,
  LAND_REVEAL_WAIT_MAX_MS,
  LAND_STATIONARY_WAIT_MAX_MS,
  LANDING_CROSSFADE_MS,
  RESOLVE_FLIGHT_MS,
  restingState,
  SETTLE_MS,
} from "../cardFlight.ts";
import type { CardFlightRoute } from "../cardFlightSpecs.ts";
import { type EffectHost, fitPixelCamera } from "../cardVfxScene.ts";

const X = 7;
const FRAME_MS = 16;
beforeEach(() => resetDrawApproachEstimate());
afterEach(() => {
  document.body.replaceChildren();
  useGameStore.getState().reset();
});

const CARD_H = 88;
const CARD_W = CARD_H * CARD_ASPECT;
const FROM: CardPose = { x: 100, y: 700, w: CARD_W, h: CARD_H, angleDeg: 5 };
const TO: CardPose = { x: 300, y: 200, w: CARD_W * 1.2, h: CARD_H * 1.2, angleDeg: 90 };

function expectPose(actual: CardPose, expected: CardPose) {
  expect(actual.x).toBeCloseTo(expected.x, 6);
  expect(actual.y).toBeCloseTo(expected.y, 6);
  expect(actual.w).toBeCloseTo(expected.w, 6);
  expect(actual.h).toBeCloseTo(expected.h, 6);
  expect(actual.angleDeg).toBeCloseTo(expected.angleDeg, 6);
}

function host(): EffectHost {
  return {
    scene: new Scene(),
    backTexture: new Texture(),
    placeholderTexture: new Texture(),
    canvasOrigin: () => new DOMRect(0, 0, 1000, 800),
  };
}

function own(pose: CardPose): Aim {
  return { kind: "own", el: document.createElement("div"), pose, opacity: 1, faceImagesSettled: true };
}

interface Harness {
  releases: FlightRelease[];
  touchdowns: LandingSpec[];
  flight: ReturnType<typeof createCardFlight>;
  host: EffectHost;
  /** Runs one frame at `ms` and returns whether the flight still runs. */
  frame(ms: number): boolean;
  alpha(): number | null;
}

function fly(
  route: CardFlightRoute,
  {
    aim,
    committed = () => false,
    pace = 1,
    delayMs = 0,
    wash = null,
    rest = null,
    startBack,
    endBack,
    front = null,
    flip = "none",
    draw,
    drain,
    board,
    tier = "full",
    onRelease,
    onTouchdown,
  }: {
    aim: () => Aim;
    committed?: () => boolean;
    pace?: number;
    delayMs?: number;
    wash?: CardFlightParams["wash"];
    rest?: BoardSurface | null;
    startBack?: FlightBackImage;
    endBack?: FlightBackImage;
    front?: Texture | null;
    flip?: CardFlightParams["flip"];
    draw?: CardFlightParams["draw"];
    drain?: CardFlightParams["drain"];
    board?: CardFlightParams["board"];
    tier?: CardVfxTier;
    onRelease?: (reason: FlightRelease) => void;
    onTouchdown?: (landing: LandingSpec) => void;
  },
): Harness {
  const releases: FlightRelease[] = [];
  const touchdowns: LandingSpec[] = [];
  const effectHost = host();
  const flight = createCardFlight(effectHost, {
    objectId: X,
    route,
    from: restingState(FROM, flip, !board),
    front,
    back: effectHost.backTexture,
    startBack,
    endBack,
    flip,
    pace,
    delayMs,
    wash,
    rest,
    tier,
    aim,
    committed,
    draw,
    drain,
    board,
    onRelease: (reason) => {
      releases.push(reason);
      onRelease?.(reason);
    },
    onTouchdown: (landing) => {
      touchdowns.push(landing);
      onTouchdown?.(landing);
    },
  });
  return {
    releases,
    touchdowns,
    flight,
    host: effectHost,
    frame: (ms) => flight.update(ms),
    alpha: () => {
      const card = effectHost.scene.getObjectByName("card-flight") as Mesh<never, ShaderMaterial> | undefined;
      return card ? (card.material.uniforms.uAlpha.value as number) : null;
    },
  };
}

function card(effectHost: EffectHost) {
  return effectHost.scene.getObjectByName("card-flight") as Mesh<never, ShaderMaterial>;
}

it("drains and lifts on the stagger, then lands on the graveyard stand-in before commit", () => {
  const delayMs = 90;
  const departure = delayMs + QUIET_REMOVAL_LEAD_MS;
  const { frame, releases, host: effectHost } = fly(
    { from: "Battlefield", to: "Graveyard", ownerId: 4 },
    {
      aim: () => ({ kind: "provisional", el: null, pose: TO }),
      delayMs: departure,
      drain: {
        delayMs, durationMs: QUIET_REMOVAL_DRAIN_MS, riseMs: QUIET_REMOVAL_LIFT_MS,
        grow: QUIET_REMOVAL_GROW, risePx: QUIET_REMOVAL_LIFT_PX,
      },
    },
  );
  const mesh = card(effectHost);
  frame(0);
  frame(delayMs - 1);
  expect(mesh.material.uniforms.uDrain.value).toBe(0);
  expect(mesh.position.y).toBe(-FROM.y);
  frame(delayMs + QUIET_REMOVAL_DRAIN_MS / 2);
  expect(mesh.material.uniforms.uDrain.value).toBeCloseTo(0.5);
  expect(mesh.position.y).toBeGreaterThan(-FROM.y);
  frame(departure);
  frame(delayMs + QUIET_REMOVAL_FLIGHT_MS);
  expect(releases).toEqual(["land"]);
  expect(mesh.position.x).toBeCloseTo(TO.x);
});

it("releases a committed board flight at landing, before dispose and any later art reveal", () => {
  // Llanowar Elves — “{T}: Add {G}.”
  const complete = vi.fn();
  const controller = new AbortController();
  const harness = fly(
    { from: "Stack", to: "Battlefield", ownerId: 0 },
    {
      aim: () => own(TO),
      board: { mode: "resolve-permanent", complete, signal: controller.signal },
      onRelease: (reason) => {
        // Mirrors CardVfxLayer's board release path.
        if (reason === "land") complete();
      },
    },
  );
  harness.frame(1000);
  harness.frame(1000 + BOARD_LAND_MS + BOARD_LAND_PRESS_MS - 1);
  expect(harness.releases).toEqual([]);
  expect(complete).not.toHaveBeenCalled();

  expect(harness.frame(1000 + BOARD_LAND_MS + BOARD_LAND_PRESS_MS)).toBe(false);
  expect(harness.releases).toEqual(["land"]);
  expect(complete).toHaveBeenCalledTimes(1);
  harness.flight.dispose(true);
  expect(complete).toHaveBeenCalledTimes(1);
});

it("WebGL closes after the turn by the first 30 Hz press frame, samples its art, keeps the six-mana press, and releases on schedule", () => {
  useGameStore.setState({ gameState: buildGameState({ derived: { mana_values: { [X]: 6 } } }) });
  const tick = 1000 / 30;
  const pace = 5 * tick / (BOARD_LAND_MS + BOARD_LAND_PRESS_PEAK_MS);
  const front = new Texture(document.createElement("img"));
  const art = { ...TO, x: TO.x - 7, y: TO.y + 4, w: 56, h: 28 };
  const board = {
    mode: "resolve-permanent" as const, signal: new AbortController().signal, complete: vi.fn(),
    artAim: (image: HTMLImageElement | null | undefined) => image === front.image ? { pose: art, imageAspect: 1.37 } : null,
  };
  const flight = fly({ from: "Hand", to: "Battlefield", ownerId: 1 }, { aim: () => own(TO), front, flip: "toFront", board, pace });
  const mesh = card(flight.host);
  const { uFrontCrop, uFrontCenter, uSize } = mesh.material.uniforms;
  flight.frame(0);
  expect(flight.flight.currentState().flip).toBe(Math.PI);
  flight.frame(tick);
  flight.frame(2 * tick);
  flight.frame(3 * tick);
  expect(flight.flight.currentState().flip).toBeGreaterThan(0);
  expect(uFrontCrop.value.toArray()).toEqual([1, 1]);
  expect(uFrontCenter.value.toArray()).toEqual([0.5, 0.5]);
  flight.frame(4 * tick);
  expect(flight.flight.currentState().flip).toBe(0);
  expect(uFrontCrop.value.x).toBeLessThan(1);
  expect(uFrontCrop.value.x).toBeGreaterThan(0.8402);
  expect(uSize.value.x).toBeGreaterThan(art.w);
  expect(flight.frame(5 * tick)).toBe(true); // First press paint, at peak pressure.
  // The 90° tile rotates the squash axes; the art centre moves with the press.
  expect(mesh.position.x).toBeCloseTo(TO.x + (art.x - TO.x) * 0.93, 5);
  expect(mesh.position.y).toBeCloseTo(-(TO.y + (art.y - TO.y) * 1.04), 5);
  expect(mesh.scale.x).toBeCloseTo(art.w * 1.04, 5);
  expect(mesh.scale.y).toBeCloseTo(art.h * 0.93, 5);
  expect(uFrontCrop.value.x).toBeCloseTo(0.8402, 5);
  expect(uFrontCrop.value.y).toBeCloseTo(0.4402 * 1.37 / (art.w / art.h), 5);
  expect(uFrontCenter.value.x).toBeCloseTo(0.5, 5);
  expect(uFrontCenter.value.y).toBeCloseTo(1 - 0.3348, 5);
  expect(flight.frame(6 * tick)).toBe(true);
  expect(uSize.value.x).toBeCloseTo(art.w, 5);
  expect(uSize.value.y).toBeCloseTo(art.h, 5);
  expect(flight.releases).toEqual([]);
  expect(flight.frame(7 * tick)).toBe(false);
  expect(flight.releases).toEqual(["land"]);
  flight.flight.dispose(false);
});

it("fades a committed resolve-spell board flight to 0.7 scale with no press, touchdown or dust, releasing once at its duration", () => {
  const complete = vi.fn();
  const harness = fly(
    { from: "Stack", to: "Graveyard", ownerId: 0 },
    {
      aim: () => own(TO),
      board: { mode: "resolve-spell", complete, signal: new AbortController().signal },
      onRelease: (reason) => {
        if (reason === "land") complete();
      },
    },
  );
  const duration = boardFlightMs("resolve-spell");
  const mesh = card(harness.host);
  harness.frame(0);
  // A quarter of the way, eased progress is 0.15625 and linear would be 0.25.
  const quarter = 0.15625;
  harness.frame(duration / 4);
  expect(mesh.material.uniforms.uAlpha.value).toBeCloseTo(1 - quarter, 6);
  expect(mesh.scale.x).toBeCloseTo((FROM.w + (TO.w - FROM.w) * quarter) * (1 - 0.3 * quarter), 4);
  expect(mesh.scale.y).toBeCloseTo((FROM.h + (TO.h - FROM.h) * quarter) * (1 - 0.3 * quarter), 4);
  harness.frame(duration / 2);
  expect(harness.touchdowns).toEqual([]);
  expect(harness.releases).toEqual([]);
  expect(mesh.material.uniforms.uAlpha.value).toBeCloseTo(0.5, 6);
  const w = FROM.w + (TO.w - FROM.w) * 0.5;
  const h = FROM.h + (TO.h - FROM.h) * 0.5;
  expect(mesh.scale.x).toBeCloseTo(w * 0.85, 4);
  expect(mesh.scale.y).toBeCloseTo(h * 0.85, 4);
  expect(harness.frame(duration - 1)).toBe(true);
  expect(harness.releases).toEqual([]);
  expect(harness.frame(duration + 1)).toBe(false);
  expect(harness.releases).toEqual(["land"]);
  expect(complete).toHaveBeenCalledTimes(1);
  expect(harness.touchdowns).toEqual([]);
});

it("flies a committed cast board flight on the smoothstep with its swell, no touchdown and one release at its duration", () => {
  const complete = vi.fn();
  const harness = fly(
    { from: "Hand", to: "Stack", ownerId: 0 },
    {
      aim: () => own(TO),
      board: { mode: "cast", complete, signal: new AbortController().signal },
      onRelease: (reason) => {
        if (reason === "land") complete();
      },
    },
  );
  const duration = boardFlightMs("cast");
  const mesh = card(harness.host);
  harness.frame(0);
  // A quarter of the way, eased progress is 0.15625 and linear would be 0.25.
  harness.frame(duration / 4);
  expect(mesh.position.x).toBeCloseTo(FROM.x + (TO.x - FROM.x) * 0.15625, 6);
  harness.frame(duration / 2);
  expect(harness.touchdowns).toEqual([]);
  expect(mesh.position.x).toBeCloseTo(FROM.x + (TO.x - FROM.x) * 0.5, 6);
  expect(mesh.scale.x).toBeCloseTo((FROM.w + (TO.w - FROM.w) * 0.5) * 1.04, 4);
  expect(mesh.scale.y).toBeCloseTo((FROM.h + (TO.h - FROM.h) * 0.5) * 1.04, 4);
  expect(mesh.material.uniforms.uAlpha.value).toBe(1);
  expect(harness.frame(duration - 1)).toBe(true);
  expect(harness.frame(duration + 1)).toBe(false);
  expect(harness.releases).toEqual(["land"]);
  expect(complete).toHaveBeenCalledTimes(1);
  expect(harness.touchdowns).toEqual([]);
});

it("calls onTouchdown once at a resolve-permanent touchdown, never for a cast, and not on an abort", () => {
  useGameStore.setState({ gameState: buildGameState({ derived: { mana_values: { [X]: 6 } } }) });
  const resolve = fly(
    { from: "Stack", to: "Battlefield", ownerId: 0 },
    {
      aim: () => own(TO),
      board: { mode: "resolve-permanent", complete: vi.fn(), signal: new AbortController().signal },
    },
  );
  resolve.frame(0);
  resolve.frame(BOARD_LAND_MS - 1);
  expect(resolve.touchdowns).toEqual([]);
  resolve.frame(BOARD_LAND_MS);
  expect(resolve.touchdowns).toEqual([{ power: 1.6, pressX: 1.04, pressY: 0.93, specks: 150, dust: true }]);
  resolve.frame(BOARD_LAND_MS + BOARD_LAND_PRESS_MS);
  expect(resolve.touchdowns).toHaveLength(1);

  const cast = fly(
    { from: "Hand", to: "Stack", ownerId: 0 },
    {
      aim: () => own(TO),
      board: { mode: "cast", complete: vi.fn(), signal: new AbortController().signal },
    },
  );
  cast.frame(0);
  cast.frame(CAST_FLIGHT_MS / 2);
  cast.frame(CAST_FLIGHT_MS + BOARD_LAND_PRESS_MS);
  expect(cast.touchdowns).toEqual([]);

  const abort = new AbortController();
  const aborted = fly(
    { from: "Stack", to: "Battlefield", ownerId: 0 },
    {
      aim: () => own(TO),
      board: { mode: "resolve-permanent", complete: vi.fn(), signal: abort.signal },
    },
  );
  aborted.frame(0);
  abort.abort();
  aborted.frame(BOARD_LAND_MS);
  expect(aborted.touchdowns).toEqual([]);
});

it("touches down once before releasing when a board flight's next frame skips the whole press", () => {
  useGameStore.setState({ gameState: buildGameState({ derived: { mana_values: { [X]: 6 } } }) });
  const order: string[] = [];
  const harness = fly(
    { from: "Stack", to: "Battlefield", ownerId: 0 },
    {
      aim: () => own(TO),
      board: { mode: "resolve-permanent", complete: vi.fn(), signal: new AbortController().signal },
      onTouchdown: () => order.push("touchdown"),
      onRelease: (reason) => order.push(reason),
    },
  );
  harness.frame(0);
  harness.frame(BOARD_LAND_MS - 1);
  expect(order).toEqual([]);

  // Past touchdown and the whole press in one jump: the touchdown must still
  // be reported before the release ends the flight.
  expect(harness.frame(BOARD_LAND_MS + BOARD_LAND_PRESS_MS + 1)).toBe(false);
  expect(harness.touchdowns).toEqual([{ power: 1.6, pressX: 1.04, pressY: 0.93, specks: 150, dust: true }]);
  expect(order).toEqual(["touchdown", "land"]);
});

it("paces a board landing's touchdown, press and release by the flight's pace", () => {
  useGameStore.setState({ gameState: buildGameState({ derived: { mana_values: { [X]: 6 } } }) });
  const complete = vi.fn();
  const harness = fly(
    { from: "Stack", to: "Battlefield", ownerId: 0 },
    {
      aim: () => own(TO),
      pace: 2,
      board: { mode: "resolve-permanent", complete, signal: new AbortController().signal },
      onRelease: (reason) => {
        if (reason === "land") complete();
      },
    },
  );
  const mesh = card(harness.host);
  harness.frame(0);
  // Half the paced 560 ms travel: no touchdown yet.
  harness.frame(BOARD_LAND_MS);
  expect(harness.touchdowns).toEqual([]);
  // Touchdown at 280 ms × 2.
  harness.frame(BOARD_LAND_MS * 2);
  expect(harness.touchdowns).toEqual([{ power: 1.6, pressX: 1.04, pressY: 0.93, specks: 150, dust: true }]);
  // Full press 30 ms × 2 after touchdown, against the 110 ms × 2 press.
  harness.frame(BOARD_LAND_MS * 2 + BOARD_LAND_PRESS_PEAK_MS * 2);
  expect(mesh.scale.x).toBeCloseTo(TO.w * 1.04, 4);
  expect(mesh.scale.y).toBeCloseTo(TO.h * 0.93, 4);
  expect(harness.touchdowns).toHaveLength(1);
  // The press runs to 560 + 110 × 2 = 780 ms.
  expect(harness.frame(BOARD_LAND_MS * 2 + BOARD_LAND_PRESS_MS * 2 - 1)).toBe(true);
  expect(harness.releases).toEqual([]);
  expect(complete).not.toHaveBeenCalled();
  expect(harness.frame(BOARD_LAND_MS * 2 + BOARD_LAND_PRESS_MS * 2)).toBe(false);
  expect(harness.releases).toEqual(["land"]);
  expect(complete).toHaveBeenCalledTimes(1);
});

it.each<CardVfxTier>(["full", "reduced"])(
  "calls board.onFirstFrame once on the first drawn frame at %s quality",
  (tier) => {
    const onFirstFrame = vi.fn();
    const complete = vi.fn();
    const controller = new AbortController();
    const harness = fly(
      { from: "Hand", to: "Stack", ownerId: 0 },
      {
        aim: () => own(TO),
        tier,
        board: { mode: "cast", complete, signal: controller.signal, onFirstFrame },
      },
    );
    expect(onFirstFrame).not.toHaveBeenCalled();
    expect(harness.host.scene.getObjectByName("card-shadow") !== undefined).toBe(tier === "full");

    expect(harness.frame(0)).toBe(true);
    expect(onFirstFrame).toHaveBeenCalledTimes(1);
    harness.frame(FRAME_MS);
    harness.frame(4 * FRAME_MS);
    expect(onFirstFrame).toHaveBeenCalledTimes(1);

    harness.flight.dispose(true);
    expect(onFirstFrame).toHaveBeenCalledTimes(1);
  },
);

it("switches sleeves at the midpoint and shares the current texture to a successor", () => {
  const slate = { seat: 0, image: { texture: new Texture(), loading: false } };
  const coral = { seat: 1, local: true as const, image: { texture: new Texture(), loading: false } };
  coral.image.texture.repeat.set(0.5, 1);
  const route: CardFlightRoute = { from: "Hand", to: "Stack", ownerId: 0 };
  const target = own(TO);
  const first = fly(route, { aim: () => target, startBack: slate, endBack: coral });
  const uniforms = (flight: Harness) => card(flight.host).material.uniforms;
  const backTexture = (flight: Harness) => uniforms(flight).uBack.value;

  first.frame(0);
  first.frame(CAST_FLIGHT_MS / 2 - 1);
  expect(backTexture(first)).toBe(slate.image.texture);
  first.frame(CAST_FLIGHT_MS / 2);
  expect(backTexture(first)).toBe(coral.image.texture);
  expect(uniforms(first).uBackCrop.value.toArray()).toEqual([0.5, 1]);
  expect(uniforms(first).uFrontCrop.value.toArray()).toEqual([0.5, 1]);
  const handedOff = first.flight.shownBack();
  expect(handedOff).toBe(coral);
  first.flight.dispose(true);

  const successor = fly(route, { aim: () => target, startBack: handedOff });
  successor.frame(0);
  expect(backTexture(successor)).toBe(coral.image.texture);
  successor.frame(CAST_FLIGHT_MS / 2);
  expect(backTexture(successor)).toBe(successor.host.backTexture);
  expect(uniforms(successor).uBackCrop.value.toArray()).toEqual([1, 1]);
  expect(uniforms(successor).uFrontCrop.value.toArray()).toEqual([1, 1]);
  successor.flight.dispose(true);
});

describe("a waiting flight", () => {
  const GRAVEYARD: CardFlightRoute = { from: "Stack", to: "Graveyard", ownerId: 0 };

  it("V14-1: a staggered card rests, drawn, on its source until its turn, then leaves", () => {
    const target = own(TO);
    const { frame, host: effectHost } = fly(GRAVEYARD, { aim: () => target, delayMs: 200 });
    frame(1000);
    frame(1150);
    const mesh = card(effectHost);
    expect(mesh.visible).toBe(true);
    expect(mesh.position.x).toBeCloseTo(FROM.x, 6);
    expect(mesh.position.y).toBeCloseTo(-FROM.y, 6);
    frame(1200);
    frame(1200 + RESOLVE_FLIGHT_MS / 2);
    expect(Math.hypot(mesh.position.x - FROM.x, mesh.position.y + FROM.y)).toBeGreaterThan(20);
  });

  it("V16-1: a card leaving a tile rests as a copy of the tile, and turns into the card as it leaves", () => {
    // A landscape art-crop tile, nothing like the card's shape.
    const tile = { pose: { x: 300, y: 400, w: 120, h: 80, angleDeg: 0 }, surface: new Texture(), radius: 6 };
    const dispose = vi.spyOn(tile.surface, "dispose");
    const { frame, host: effectHost } = fly(GRAVEYARD, { aim: () => own(TO), delayMs: 200, rest: tile });
    const rest = () => effectHost.scene.getObjectByName("card-flight-rest") as Mesh<never, ShaderMaterial> | undefined;
    frame(1000);
    frame(1150);
    expect(card(effectHost).visible).toBe(false);
    expect(rest()?.scale.toArray()).toEqual([120, 80, 1]);
    expect(rest()?.position.toArray()).toEqual([300, -400, 0]);
    expect(rest()?.material.uniforms.uRadius.value).toBe(6);
    frame(1200);
    expect(rest()).toBeUndefined();
    expect(dispose).toHaveBeenCalled();
    expect(card(effectHost).visible).toBe(true);
  });

  it("V14-2: a wash runs pale over its span from its start on the frame clock, and stays", () => {
    const wash: BoardFlightWash = { startMs: 1300, durationMs: 200, look: "water" };
    const { frame, host: effectHost } = fly(GRAVEYARD, { aim: () => own(TO), delayMs: 600, wash });
    const uniforms = card(effectHost).material.uniforms;
    frame(1000);
    frame(1290);
    expect(uniforms.uWash.value).toBe(0);
    frame(1400);
    expect(uniforms.uWash.value).toBeGreaterThan(0.3);
    expect(uniforms.uWash.value).toBeLessThan(0.7);
    frame(1700);
    expect(uniforms.uWash.value).toBe(1);
    expect(uniforms.uWashTint.value.toArray()).toEqual([0.72, 0.85, 0.94]);
  });

  it("V14-2: an unwashed flight never washes", () => {
    const { frame, host: effectHost } = fly(GRAVEYARD, { aim: () => own(TO) });
    frame(1000);
    frame(1500);
    expect(card(effectHost).material.uniforms.uWash.value).toBe(0);
  });
});

describe("flightPose", () => {
  it.each<FlightCurve>(["panel", "land"])("V3-6a: the %s profile starts on `from` and ends on `to`", (curve) => {
    const from = restingState(FROM, "none");
    expectPose(flightPose(curve, 0, from, TO, 0), from);
    expectPose(flightPose(curve, 1, from, TO, 0), TO);
    expect(flightPose(curve, 1, from, TO, 0).z).toBeCloseTo(0, 6);
  });

  it("V3-6b: the land profile is over the slot by 72% and still in the air; the panel profile is not", () => {
    const from = restingState(FROM, "none");
    for (const t of [0.72, 0.8, 0.95]) {
      const pose = flightPose("land", t, from, TO, 0);
      expect(pose.x).toBeCloseTo(TO.x, 6);
      expect(pose.y).toBeCloseTo(TO.y, 6);
    }
    expect(flightPose("land", 0.72, from, TO, 0).z).toBeGreaterThan(0);
    const panel = flightPose("panel", 0.95, from, TO, 0);
    expect(Math.hypot(panel.x - TO.x, panel.y - TO.y)).toBeGreaterThan(0.01);
  });

  it("V3-6c: a flight from a pose to itself produces no NaN", () => {
    const from = restingState(FROM, "none");
    for (const curve of ["panel", "land"] as const) {
      for (const t of [0, 0.3, 0.72, 1]) {
        const pose = flightPose(curve, t, from, FROM, 0);
        const values = [pose.x, pose.y, pose.z, pose.w, pose.h, pose.angleDeg, ...pose.quaternion.toArray()];
        expect(values.every(Number.isFinite)).toBe(true);
      }
    }
  });

  it("V3-6c: the pixel-fit camera maps a z = 0 point to its CSS pixel", () => {
    const camera = new PerspectiveCamera();
    fitPixelCamera(camera, 390, 844);
    camera.updateMatrixWorld();
    for (const [x, y] of [[0, 0], [195, 422], [390, 844], [37.5, 700.25]]) {
      const ndc = new Vector3(x, -y, 0).project(camera);
      expect(((ndc.x + 1) / 2) * 390).toBeCloseTo(x, 6);
      expect(((1 - ndc.y) / 2) * 844).toBeCloseTo(y, 6);
    }
  });
});

describe("card flight effect", () => {
  it("V3-6d (i): a new target element rebases from the current pose and lands only on the own node", () => {
    let aim: Aim = { kind: "hold" };
    const harness = fly({ from: "Stack", to: "Battlefield", ownerId: 0 }, { aim: () => aim });
    const positions: Array<{ x: number; y: number; z: number }> = [];
    const record = () => {
      const { x, y, z } = harness.flight.currentState();
      positions.push({ x, y, z });
    };
    for (let i = 0; i <= 5; i += 1) {
      harness.frame(i * FRAME_MS);
      record();
    }
    aim = own({ ...TO, w: CARD_W, h: CARD_H, angleDeg: 0 });
    harness.frame(6 * FRAME_MS);
    record();

    const step = (a: { x: number; y: number; z: number }, b: { x: number; y: number; z: number }) =>
      Math.hypot(a.x - b.x, a.y - b.y, a.z - b.z);
    const legStep = step(positions[5], positions[4]);
    expect(legStep).toBeGreaterThan(0);
    expect(step(positions[6], positions[5])).toBeLessThan(legStep);

    // The rebased leg lasts at least 60% of the flight; nothing releases before it ends.
    let ms = 6 * FRAME_MS;
    while (ms < 6 * FRAME_MS + 0.6 * RESOLVE_FLIGHT_MS - FRAME_MS) {
      ms += FRAME_MS;
      harness.frame(ms);
    }
    expect(harness.releases).toEqual([]);
    for (let i = 0; i < 60 && harness.releases.length === 0; i += 1) {
      ms += FRAME_MS;
      harness.frame(ms);
    }
    expect(harness.releases).toEqual(["land"]);
  });

  it("V3-6d (i): a leg that ends on a provisional node follows it and lands only once it becomes the own node", () => {
    const pile = document.createElement("div");
    let kind: "provisional" | "own" = "provisional";
    const slot = { ...TO, w: CARD_W, h: CARD_H };
    const harness = fly({ from: "Stack", to: "Graveyard", ownerId: 1 }, {
      aim: () =>
        kind === "own"
          ? { kind, el: pile, pose: { ...slot }, opacity: 1, faceImagesSettled: true }
          : { kind, el: pile, pose: { ...slot } },
    });
    let ms = 0;
    for (; ms <= RESOLVE_FLIGHT_MS + LAND_STATIONARY_WAIT_MAX_MS + 4 * FRAME_MS; ms += FRAME_MS) harness.frame(ms);
    expect(harness.releases).toEqual([]);
    expect(harness.flight.currentState().x).toBeCloseTo(slot.x, 6);

    // The pile now lists the object: the same node is its own node. A
    // provisional aim carries no opacity, so the first own frame has no
    // baseline and the card lands on the next one.
    kind = "own";
    harness.frame(ms);
    expect(harness.releases).toEqual([]);
    harness.frame(ms + FRAME_MS);
    expect(harness.releases).toEqual(["land"]);
  });

  it("releases a landed draw on its real slot without waiting for its face image", () => {
    const element = document.createElement("div");
    const real = { ...TO, w: 48, h: 73, x: TO.x - 20, angleDeg: -8 };
    let committed = false;
    const dispose = vi.fn();
    const harness = fly({ from: "Library", to: "Hand", ownerId: 0 }, {
      committed: () => committed,
      aim: () => committed
        ? { kind: "own", el: element, pose: real, opacity: 1, faceImagesSettled: false }
        : { kind: "provisional", el: null, pose: TO },
      draw: { cancelled: () => false, dispose },
    });
    harness.frame(0);
    expect(harness.frame(4100)).toBe(true);
    expect(harness.releases).toEqual([]);
    // The uncommitted leg approaches its provisional slot but never reaches it.
    expect(harness.flight.currentState().x).toBeCloseTo(TO.x, 0);
    expect(harness.flight.currentState().y).toBeCloseTo(TO.y, 0);

    committed = true;
    harness.frame(4116);
    // The face image never settles, and the draw still lands once it is still on its slot.
    harness.frame(4316);
    expectPose(harness.flight.currentState(), real);
    expect(harness.releases).toEqual(["land"]);
    harness.flight.dispose(false);
    expect(dispose).toHaveBeenCalledWith(false);
  });

  it("keeps a draw flight moving while the commit is pending instead of parking on the provisional slot", () => {
    const harness = fly({ from: "Library", to: "Hand", ownerId: 0 }, {
      aim: () => ({ kind: "provisional", el: null, pose: { ...TO } }),
      draw: { cancelled: () => false, dispose: vi.fn() },
    });
    const positions: Array<{ x: number; y: number }> = [];
    for (let ms = 0; ms <= 1500; ms += FRAME_MS) {
      harness.frame(ms);
      const { x, y } = harness.flight.currentState();
      positions.push({ x, y });
    }
    const deltas = positions.slice(1).map((pose, i) => Math.hypot(pose.x - positions[i].x, pose.y - positions[i].y));
    // Every 16 ms frame moves until the approach nears the uncommitted cap.
    for (const delta of deltas) expect(delta).toBeGreaterThan(0);
    // Past the slow-from point the speed is monotonically non-increasing.
    for (let i = 18; i < deltas.length; i += 1) {
      expect(deltas[i]).toBeLessThanOrEqual(deltas[i - 1] + 1e-9);
    }
    // It has approached, but never reached, the provisional slot.
    const end = positions[positions.length - 1];
    expect(Math.hypot(end.x - TO.x, end.y - TO.y)).toBeGreaterThan(0);
    expect(Math.hypot(end.x - FROM.x, end.y - FROM.y)).toBeLessThan(Math.hypot(TO.x - FROM.x, TO.y - FROM.y));
    expect(harness.releases).toEqual([]);
  });

  it("glides from the provisional slot to the own node on a late commit without restarting the leg", () => {
    const element = document.createElement("div");
    const real = { ...TO, w: 48, h: 73, x: TO.x - 20, angleDeg: -8 };
    let committed = false;
    let settled = false;
    const harness = fly({ from: "Library", to: "Hand", ownerId: 0 }, {
      committed: () => committed,
      aim: () => committed
        ? { kind: "own", el: element, pose: { ...real }, opacity: 1, faceImagesSettled: true, settled }
        : { kind: "provisional", el: null, pose: { ...TO } },
      draw: { cancelled: () => false, dispose: vi.fn() },
    });
    const position = () => {
      const { x, y } = harness.flight.currentState();
      return { x, y };
    };
    for (let ms = 0; ms <= 336; ms += FRAME_MS) harness.frame(ms);
    const beforePrevious = position();
    harness.frame(352);
    const before = position();
    committed = true;
    harness.frame(368);
    const after = position();
    const previousDelta = Math.hypot(before.x - beforePrevious.x, before.y - beforePrevious.y);
    const changeDelta = Math.hypot(after.x - before.x, after.y - before.y);
    // The leg keeps moving across the aim-key change: no restart to a standstill.
    expect(changeDelta).toBeGreaterThan(0);
    expect(changeDelta).toBeLessThanOrEqual(2 * previousDelta + 1e-9);
    for (let ms = 384; ms <= 896; ms += FRAME_MS) harness.frame(ms);
    expect(harness.releases).toEqual([]);
    expectPose(harness.flight.currentState(), real);
    settled = true;
    harness.frame(912);
    expect(harness.releases).toEqual(["land"]);
  });

  it("a draw flight holds its release while the hand fan is unsettled, then lands when it settles", () => {
    const element = document.createElement("div");
    const real = { ...TO, w: 48, h: 73, x: TO.x - 20, angleDeg: -8 };
    let committed = false;
    let settled = false;
    const harness = fly({ from: "Library", to: "Hand", ownerId: 0 }, {
      committed: () => committed,
      aim: () => committed
        ? { kind: "own", el: element, pose: real, opacity: 1, faceImagesSettled: true, settled }
        : { kind: "provisional", el: null, pose: TO },
      draw: { cancelled: () => false, dispose: vi.fn() },
    });
    harness.frame(0);
    harness.frame(4100);
    committed = true;
    harness.frame(4116);
    harness.frame(4256);
    harness.frame(4316);
    expect(harness.releases).toEqual([]);
    expectPose(harness.flight.currentState(), real);
    settled = true;
    harness.frame(4332);
    expect(harness.releases).toEqual(["land"]);
  });

  it("a draw flight releases at the fan-settle cap when the hand fan never settles", () => {
    const element = document.createElement("div");
    const real = { ...TO, w: 48, h: 73, x: TO.x - 20, angleDeg: -8 };
    let committed = false;
    const harness = fly({ from: "Library", to: "Hand", ownerId: 0 }, {
      committed: () => committed,
      aim: () => committed
        ? { kind: "own", el: element, pose: real, opacity: 1, faceImagesSettled: true, settled: false }
        : { kind: "provisional", el: null, pose: TO },
      draw: { cancelled: () => false, dispose: vi.fn() },
    });
    harness.frame(0);
    harness.frame(4100);
    committed = true;
    harness.frame(4116);
    harness.frame(4256);
    const cap = 4256 + LAND_STATIONARY_WAIT_MAX_MS + FAN_SETTLE_MAX_MS;
    harness.frame(cap - 1);
    expect(harness.releases).toEqual([]);
    harness.frame(cap);
    expect(harness.releases).toEqual(["land"]);
  });

  it("a draw flight with a learned release lag reaches t=0.5 later than a nominal one", () => {
    const route: CardFlightRoute = { from: "Library", to: "Hand", ownerId: 0 };
    const start = { seat: 0, image: { texture: new Texture(), loading: false } };
    const end = { seat: 1, image: { texture: new Texture(), loading: false } };
    const midpointMs = () => {
      const harness = fly(route, {
        aim: () => ({ kind: "provisional", el: null, pose: { ...TO } }),
        startBack: start,
        endBack: end,
        draw: { cancelled: () => false, dispose: vi.fn() },
      });
      const uniforms = card(harness.host).material.uniforms;
      for (let ms = 0; ms < 4000; ms += FRAME_MS) {
        harness.frame(ms);
        if (uniforms.uBack.value === end.image.texture) return ms;
      }
      throw new Error("draw never reached its midpoint");
    };
    const nominal = midpointMs();
    recordDrawRelease(800);
    const learned = midpointMs();
    // Nominal 340 ms; recordDrawRelease(800) stretches the leg to 816 ms.
    expect(learned).toBeGreaterThan(nominal);
  });

  it("drops the GPU face and binds the sleeve without ending the draw", () => {
    const front = new Texture();
    const disposeFace = vi.spyOn(front, "dispose");
    let withdrawn = false;
    const harness = fly({ from: "Library", to: "Hand", ownerId: 0 }, {
      aim: () => ({ kind: "provisional", el: null, pose: TO }),
      front,
      draw: { cancelled: () => false, faceWithdrawn: () => withdrawn, dispose: vi.fn() },
    });
    harness.frame(0);
    expect(card(harness.host).material.uniforms.uFront.value).toBe(front);
    withdrawn = true;
    expect(harness.frame(FRAME_MS)).toBe(true);
    expect(card(harness.host).material.uniforms.uFront.value).toBe(harness.host.backTexture);
    expect(disposeFace).toHaveBeenCalledOnce();
    harness.flight.dispose(false);
    expect(disposeFace).toHaveBeenCalledOnce();
  });

  it("V3-6d (i): a hold that reaches its end keeps hovering rather than landing", () => {
    const harness = fly({ from: "Stack", to: "Battlefield", ownerId: 0 }, { aim: () => ({ kind: "hold" }) });
    for (let ms = 0; ms <= RESOLVE_FLIGHT_MS + LAND_STATIONARY_WAIT_MAX_MS + 4 * FRAME_MS; ms += FRAME_MS) {
      expect(harness.frame(ms)).toBe(true);
    }
    expect(harness.releases).toEqual([]);
    expect(harness.flight.currentState().y).toBeCloseTo(FROM.y - FROM.h * HOLD_RISE_FRACTION, 6);
  });

  it("V3-6d (ii): after the commit, an own node missing for two frames abandons and fades out", () => {
    let committed = false;
    const pace = 1.5;
    const harness = fly({ from: "Stack", to: "Battlefield", ownerId: 0 }, { aim: () => ({ kind: "hold" }), committed: () => committed, pace });
    harness.frame(0);
    harness.frame(FRAME_MS);
    expect(harness.releases).toEqual([]);

    committed = true;
    let ms = FRAME_MS;
    for (let i = 1; i < ABSENT_FRAMES_AFTER_COMMIT; i += 1) {
      ms += FRAME_MS;
      harness.frame(ms);
    }
    expect(harness.releases).toEqual([]);
    ms += FRAME_MS;
    harness.frame(ms);
    expect(harness.releases).toEqual(["abandon"]);

    const fadeMs = ABANDON_FADE_MS * pace;
    expect(harness.frame(ms + fadeMs / 2)).toBe(true);
    expect(harness.alpha()).toBeCloseTo(0.5, 2);
    expect(harness.frame(ms + fadeMs)).toBe(false);
    expect(harness.releases).toEqual(["abandon"]);
  });

  it("V3-6d (iii): with no commit, the flight abandons at the await bound", () => {
    const pace = 0.5;
    const harness = fly({ from: "Stack", to: "Battlefield", ownerId: 0 }, { aim: () => ({ kind: "hold" }), pace });
    harness.frame(0);
    harness.frame(CARD_FLIGHT_MAX_AWAIT_MS * pace - 1);
    expect(harness.releases).toEqual([]);
    harness.frame(CARD_FLIGHT_MAX_AWAIT_MS * pace);
    expect(harness.releases).toEqual(["abandon"]);
  });

  it("V3-6d (iv): after the commit, a present own node is landed on, not abandoned", () => {
    let committed = false;
    const slot = own({ ...TO, w: CARD_W, h: CARD_H });
    const harness = fly({ from: "Stack", to: "Battlefield", ownerId: 0 }, { aim: () => slot, committed: () => committed });
    harness.frame(0);
    committed = true;
    for (let ms = FRAME_MS; ms <= RESOLVE_FLIGHT_MS + SETTLE_MS + 2 * FRAME_MS; ms += FRAME_MS) harness.frame(ms);
    expect(harness.releases).toEqual(["land"]);
  });

  it("V3-6e: a moving own node is followed, and landed on once it stops or the wait runs out", () => {
    const target = { ...TO, w: CARD_W, h: CARD_H };
    const el = document.createElement("div");
    let moving = true;
    const harness = fly({ from: "Hand", to: "Stack", ownerId: 0 }, {
      aim: () => {
        if (moving) target.x += 10;
        return { kind: "own", el, pose: { ...target }, opacity: 1, faceImagesSettled: true };
      },
    });
    let ms = 0;
    for (; ms <= CAST_FLIGHT_MS + 3 * FRAME_MS; ms += FRAME_MS) harness.frame(ms);
    expect(harness.releases).toEqual([]);
    expect(harness.flight.currentState().x).toBeCloseTo(target.x, 6);

    moving = false;
    harness.frame(ms);
    expect(harness.releases).toEqual(["land"]);

    // Still moving: the wait bound lands it anyway.
    const drifting = { ...TO, w: CARD_W, h: CARD_H };
    const pace = 2;
    const second = fly({ from: "Hand", to: "Stack", ownerId: 0 }, {
      aim: () => {
        drifting.x += 10;
        return { kind: "own", el, pose: { ...drifting }, opacity: 1, faceImagesSettled: true };
      },
      pace,
    });
    const arrival = CAST_FLIGHT_MS * pace;
    for (let t = 0; t < arrival; t += FRAME_MS) second.frame(t);
    second.frame(arrival);
    second.frame(arrival + LAND_STATIONARY_WAIT_MAX_MS * pace - 1);
    expect(second.releases).toEqual([]);
    second.frame(arrival + LAND_STATIONARY_WAIT_MAX_MS * pace);
    expect(second.releases).toEqual(["land"]);
  });

  it("V3-6f: a card-shaped slot settles opaque before release; any other shape releases at once and fades", () => {
    const cardSlot = own({ ...TO, w: CARD_W, h: CARD_H });
    const card = fly({ from: "Stack", to: "Battlefield", ownerId: 0 }, { aim: () => cardSlot });
    card.frame(0);
    card.frame(RESOLVE_FLIGHT_MS);
    expect(card.releases).toEqual([]);
    card.frame(RESOLVE_FLIGHT_MS + SETTLE_MS - 1);
    expect(card.releases).toEqual([]);
    card.frame(RESOLVE_FLIGHT_MS + SETTLE_MS);
    expect(card.releases).toEqual(["land"]);
    expect(card.alpha()).toBe(1);
    expect(card.frame(RESOLVE_FLIGHT_MS + SETTLE_MS + FRAME_MS)).toBe(false);

    // Any other shape releases at once; the card stays opaque until the slot
    // shows its face, then fades out over it.
    const state = { settled: false };
    const squareEl = document.createElement("div");
    const square = fly({ from: "Stack", to: "Battlefield", ownerId: 0 }, {
      aim: () => ({
        kind: "own",
        el: squareEl,
        pose: { ...TO, w: 100, h: 100 },
        opacity: 1,
        faceImagesSettled: state.settled,
      }),
    });
    square.frame(0);
    square.frame(RESOLVE_FLIGHT_MS);
    expect(square.releases).toEqual(["land"]);
    expect(square.alpha()).toBe(1);
    for (let i = 1; i <= 3; i += 1) {
      expect(square.frame(RESOLVE_FLIGHT_MS + i * FRAME_MS)).toBe(true);
      expect(square.alpha()).toBe(1);
    }
    state.settled = true;
    const settledMs = RESOLVE_FLIGHT_MS + 4 * FRAME_MS;
    expect(square.frame(settledMs)).toBe(true);
    expect(square.alpha()).toBe(1);
    expect(square.frame(settledMs + LANDING_CROSSFADE_MS / 2)).toBe(true);
    expect(square.alpha()).toBeCloseTo(0.5, 2);
    expect(square.frame(settledMs + LANDING_CROSSFADE_MS)).toBe(false);
    // The GL card keeps the card aspect inside the square slot.
    const { w, h } = square.flight.currentState();
    expect(w / h).toBeCloseTo(CARD_ASPECT, 6);
  });
  it("V3-6e: an own node's opacity joins the stationary test", () => {
    const el = document.createElement("div");
    const slot = { ...TO, w: CARD_W, h: CARD_H };
    const state = { opacity: 0.5, step: 0.013 };
    const ownAim = (): Aim => {
      state.opacity += state.step;
      return { kind: "own", el, pose: { ...slot }, opacity: state.opacity, faceImagesSettled: true };
    };
    // Geometry is still but the opacity is rising: an entrance tail, no release.
    const rising = fly({ from: "Hand", to: "Stack", ownerId: 0 }, { aim: ownAim });
    let ms = 0;
    for (; ms <= CAST_FLIGHT_MS + 3 * FRAME_MS; ms += FRAME_MS) rising.frame(ms);
    expect(rising.releases).toEqual([]);
    // Once it stops changing, it lands on that frame.
    state.step = 0;
    rising.frame(ms);
    expect(rising.releases).toEqual(["land"]);

    // A steady translucent node lands on its first stationary frame.
    const steady = fly({ from: "Hand", to: "Stack", ownerId: 0 }, {
      aim: () => ({ kind: "own", el, pose: { ...slot }, opacity: 0.5, faceImagesSettled: true }),
    });
    let landedAt: number | null = null;
    for (let t = 0; t < 2 * CAST_FLIGHT_MS && landedAt === null; t += FRAME_MS) {
      steady.frame(t);
      if (steady.releases.length > 0) landedAt = t;
    }
    expect(landedAt).toBe(Math.ceil(CAST_FLIGHT_MS / FRAME_MS) * FRAME_MS);

    // An opacity that never stops changing: the wait bound lands it anyway.
    let drift = 0.3;
    const changing = fly({ from: "Hand", to: "Stack", ownerId: 0 }, {
      aim: () => {
        drift += 0.01;
        return { kind: "own", el, pose: { ...slot }, opacity: drift, faceImagesSettled: true };
      },
    });
    for (let t = 0; t < CAST_FLIGHT_MS; t += FRAME_MS) changing.frame(t);
    changing.frame(CAST_FLIGHT_MS);
    changing.frame(CAST_FLIGHT_MS + LAND_STATIONARY_WAIT_MAX_MS - 1);
    expect(changing.releases).toEqual([]);
    changing.frame(CAST_FLIGHT_MS + LAND_STATIONARY_WAIT_MAX_MS);
    expect(changing.releases).toEqual(["land"]);
  });
});

/** Flies onto a shared own-node state until the land release and returns the
 *  harness, the release frame's time and the state the aim reads. */
function landOn(route: CardFlightRoute, slot: CardPose, { pace = 1 }: { pace?: number } = {}) {
  const state = { pose: slot, opacity: 1, settled: true, present: true };
  const el = document.createElement("div");
  const harness = fly(route, {
    aim: () =>
      state.present
        ? { kind: "own", el, pose: { ...state.pose }, opacity: state.opacity, faceImagesSettled: state.settled }
        : { kind: "hold" },
    pace,
  });
  let ms = 0;
  while (harness.releases.length === 0) {
    harness.frame(ms);
    if (harness.releases.length > 0) break;
    ms += FRAME_MS;
    expect(ms).toBeLessThan(5000);
  }
  return { harness, state, releasedAt: ms };
}

const CARD_SLOT: CardPose = { ...TO, w: CARD_W, h: CARD_H };
const SQUARE_SLOT: CardPose = { ...TO, w: 100, h: 100 };

describe("card flight reveal hold", () => {
  it.each<CardFlightRoute>([{ from: "Hand", to: "Stack", ownerId: 0 }, { from: "Stack", to: "Battlefield", ownerId: 0 }])(
    "V3-6g: the %o profile keeps drawing the card opaque until the face settles",
    (route) => {
      const { harness, state, releasedAt } = landOn(route, CARD_SLOT);
      // The release frame reads the pre-unveil content; then the face is a pulse.
      state.settled = false;
      for (let i = 1; i <= 3; i += 1) {
        expect(harness.frame(releasedAt + i * FRAME_MS)).toBe(true);
        expect(harness.alpha()).toBe(1);
        const { x, y } = harness.flight.currentState();
        expect(x).toBeCloseTo(CARD_SLOT.x, 6);
        expect(y).toBeCloseTo(CARD_SLOT.y, 6);
      }
      state.settled = true;
      expect(harness.frame(releasedAt + 4 * FRAME_MS)).toBe(false);
    },
  );

  it("V3-6g: a node already settled after release disposes on the first frame after it", () => {
    const { harness, releasedAt } = landOn({ from: "Hand", to: "Stack", ownerId: 0 }, CARD_SLOT);
    expect(harness.frame(releasedAt + FRAME_MS)).toBe(false);
  });

  it.each([1, 1.5])("V3-6h: an unsettled face is held for the fixed bound at pace %d", (pace) => {
    const { harness, state, releasedAt } = landOn({ from: "Hand", to: "Stack", ownerId: 0 }, CARD_SLOT, { pace });
    state.settled = false;
    expect(harness.frame(releasedAt + LAND_REVEAL_WAIT_MAX_MS - 1)).toBe(true);
    expect(harness.frame(releasedAt + LAND_REVEAL_WAIT_MAX_MS)).toBe(false);

    const square = landOn({ from: "Hand", to: "Stack", ownerId: 0 }, SQUARE_SLOT, { pace });
    square.state.settled = false;
    expect(square.harness.frame(square.releasedAt + LAND_REVEAL_WAIT_MAX_MS - 1)).toBe(true);
    expect(square.harness.alpha()).toBe(1);
    // The bound starts the cross-fade rather than ending the card.
    expect(square.harness.frame(square.releasedAt + LAND_REVEAL_WAIT_MAX_MS)).toBe(true);
    expect(square.harness.alpha()).toBe(1);
    const fadeMs = LANDING_CROSSFADE_MS * pace;
    expect(square.harness.frame(square.releasedAt + LAND_REVEAL_WAIT_MAX_MS + fadeMs / 2)).toBe(true);
    expect(square.harness.alpha()).toBeCloseTo(0.5, 2);
    expect(square.harness.frame(square.releasedAt + LAND_REVEAL_WAIT_MAX_MS + fadeMs)).toBe(false);
  });

  it("V3-6i: the card follows a moving node during the hold and leaves when the node is gone", () => {
    const { harness, state, releasedAt } = landOn({ from: "Hand", to: "Stack", ownerId: 0 }, CARD_SLOT);
    state.settled = false;
    state.pose = { ...CARD_SLOT, x: CARD_SLOT.x + 10 };
    expect(harness.frame(releasedAt + FRAME_MS)).toBe(true);
    expect(harness.flight.currentState().x).toBeCloseTo(CARD_SLOT.x + 10, 6);
    state.present = false;
    expect(harness.frame(releasedAt + 2 * FRAME_MS)).toBe(false);
  });

  it("V3-6j: a node that fades out ends the hold, measured against the first revealing frame", () => {
    const run = (route: CardFlightRoute, slot: CardPose, opacities: number[]) => {
      const { harness, state, releasedAt } = landOn(route, slot);
      state.settled = false;
      const results = opacities.map((opacity, i) => {
        state.opacity = opacity;
        return harness.frame(releasedAt + (i + 1) * FRAME_MS);
      });
      return { harness, results, releasedAt };
    };
    // A fall ends the hold on the frame it happens.
    expect(run({ from: "Hand", to: "Stack", ownerId: 0 }, CARD_SLOT, [1, 1, 0.95]).results).toEqual([true, true, false]);
    // The cross-fade path enters its fade on that frame.
    const fading = run({ from: "Hand", to: "Stack", ownerId: 0 }, SQUARE_SLOT, [1, 1, 0.95]);
    expect(fading.results).toEqual([true, true, true]);
    expect(fading.harness.frame(fading.releasedAt + 3 * FRAME_MS + LANDING_CROSSFADE_MS / 2)).toBe(true);
    expect(fading.harness.alpha()).toBeCloseTo(0.5, 2);
    // A steady node, a rising tail and a fall below the bound keep the hold.
    expect(run({ from: "Hand", to: "Stack", ownerId: 0 }, CARD_SLOT, [0.5, 0.5, 0.5, 0.5]).results).toEqual([true, true, true, true]);
    expect(run({ from: "Hand", to: "Stack", ownerId: 0 }, CARD_SLOT, [0.96, 0.98, 1]).results).toEqual([true, true, true]);
    expect(run({ from: "Hand", to: "Stack", ownerId: 0 }, CARD_SLOT, [1, 0.999]).results).toEqual([true, true]);
    // A slow fade, each frame below the bound, still ends it once the total fall
    // passes the bound from the first revealing frame's opacity.
    expect(run({ from: "Hand", to: "Stack", ownerId: 0 }, CARD_SLOT, [0.9985, 0.997, 0.9955]).results).toEqual([true, true, false]);
  });
});
