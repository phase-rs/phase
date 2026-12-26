import { sleeveAsset } from "../../../../services/sleeves";
import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { createRef, StrictMode } from "react";
import { type Mesh, type Object3D, type Points, type Scene, type ShaderMaterial, Texture } from "three";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameObject } from "../../../../adapter/types.ts";
import { audioManager } from "../../../../audio/AudioManager.ts";
import { useCardBackImage, useCardImage } from "../../../../hooks/useCardImage.ts";
import { useGameSleeveImage } from "../../../../services/gameSleeves";
import { CARD_BACK_URL } from "../../../../services/scryfall.ts";
import * as scryfall from "../../../../services/scryfall.ts";
import { assetKey, catalogRoot, packId } from "../../../../services/visualPacks/types.ts";
import { DAMAGE_CAUSE_IMPACT_MS } from "../../../../animation/types.ts";
import { resetDrawApproachEstimate } from "../../../../animation/drawApproach.ts";
import {
  BOARD_CAST_MS, BOARD_LAND_MS, BOARD_LAND_PRESS_MS,
  type BoardFlightTiming,
} from "../../../../animation/boardMotion.ts";
import { GROW_READY_MAX_MS } from "../../../../animation/growMotion.ts";
import { cancelPresentationTails, discardPresentationTail, presentationCancelEpoch } from "../../../../animation/presentationTail.ts";
import { flightVeilCovers, useAnimationStore } from "../../../../stores/animationStore.ts";
import { useGameStore } from "../../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../../stores/uiStore.ts";
import { buildObjectMap, gameObjectFactory } from "../../../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildPlayers, buildStackEntry } from "../../../../test/factories/gameStateFactory.ts";
import type { AnimationImageSnapshot } from "../../ResolvedAnimationImage.tsx";
import {
  ABANDON_FADE_MS,
  CAST_FLIGHT_MS,
  DRAW_FLIGHT_MS,
  LAND_REVEAL_WAIT_MAX_MS,
  LAND_STATIONARY_WAIT_MAX_MS,
  RESOLVE_FLIGHT_MS,
  SETTLE_MS,
} from "../cardFlight.ts";
import type { CardPose } from "../cardAnchors.ts";
import type { CardFlightRoute, CardFlightSpec, SweepSpec } from "../cardFlightSpecs.ts";
import { QUIET_REMOVAL_DRAIN_MS, QUIET_REMOVAL_FLIGHT_MS, QUIET_REMOVAL_GROW, QUIET_REMOVAL_LEAD_MS,
  QUIET_REMOVAL_LIFT_MS, QUIET_REMOVAL_LIFT_PX } from "../../../../animation/quietRemoval.ts";
import {
  CARD_FLIGHT_FACE_READY_MAX_MS,
  CardVfxLayer,
  type CardVfxLayerHandle,
  corsOnlySrc,
  PIXEL_RATIO_CAP,
} from "../CardVfxLayer.tsx";
import { SHATTER_CRACK_S, SHATTER_FALL_S } from "../cardShatter.ts";
import { type CardVfxScene, SCENE_EFFECT_KINDS } from "../cardVfxScene.ts";
import type {
  CardShatterSpec,
  CardVfxSpec,
  CounterRippleSpec,
  DamageBlowSpec,
  DamageStrikeSpec,
  DamageStrikeTarget,
  ExileDissolveSpec,
} from "../cardVfxSpecs.ts";
import { cardVfxSpecFor } from "../cardVfxSpecs.ts";
import { HIT_S } from "../damageStrike.ts";
import * as damageStrike from "../damageStrike.ts";
import * as growTile from "../growTile.ts";
import { applyCardSlam, cancelCardSlams } from "../../CardSlamAnimation.tsx";
import { COMBAT_STRIKE_BANDS } from "../../../../animation/combatStrike.ts";
import { DISSOLVE_CROSS_S, DISSOLVE_LIFT_S, DISSOLVE_TRAVEL_S } from "../exileDissolve.ts";

interface RecordedChild {
  name: string;
  visible: boolean;
  position: [number, number, number];
  object: Object3D;
}

interface RendererCall {
  method: "compile" | "render" | "initTexture" | "setPixelRatio" | "dispose" | "forceContextLoss";
  arg?: unknown;
  children?: RecordedChild[];
}

// A recording stand-in for three's WebGLRenderer (the WebGL boundary): the
// real scene and flight code run on top of it. Constructions are counted
// apart from compile and render calls.
const gl = vi.hoisted(() => ({
  attempts: 0,
  constructed: 0,
  throwOnCreate: false,
  holdTurns: false,
  heldTurns: [] as Array<() => void>,
  effectMissed: (() => false) as () => boolean,
  calls: [] as RendererCall[],
}));

// The board is quiet unless a test holds the layer's turns; an ended wait never
// settles, as in the real module.
vi.mock("../quietTurns.ts", () => ({
  createQuietTurns: (effectMissed: () => boolean) => {
    gl.effectMissed = effectMissed;
    let ended = false;
    const turn = () => new Promise<void>((resolve) => {
      const settle = () => {
        if (!ended) resolve();
      };
      if (gl.holdTurns) gl.heldTurns.push(settle);
      else settle();
    });
    return { quiet: turn, dispose: () => { ended = true; } };
  },
}));

vi.mock("three", async (importOriginal) => {
  const three = await importOriginal<typeof import("three")>();
  const { fakeWarmUpGl } = await import("../../../../test/helpers/cardVfxWarmUp.ts");
  const snapshot = (scene: Scene): RecordedChild[] =>
    scene.children.map((object) => ({
      name: object.name,
      visible: object.visible,
      position: object.position.toArray() as [number, number, number],
      object,
    }));
  class FakeWebGLRenderer {
    private readonly canvas: HTMLCanvasElement;
    constructor({ canvas }: { canvas: HTMLCanvasElement }) {
      gl.attempts += 1;
      if (gl.throwOnCreate) throw new Error("Error creating WebGL context.");
      gl.constructed += 1;
      this.canvas = canvas;
    }
    setClearColor() {}
    setSize() {}
    setPixelRatio(ratio: number) {
      gl.calls.push({ method: "setPixelRatio", arg: ratio });
    }
    initTexture(texture: Texture) {
      gl.calls.push({ method: "initTexture", arg: texture });
    }
    readonly info = { programs: null };
    getContext() {
      return fakeWarmUpGl();
    }
    compile(object: Object3D) {
      gl.calls.push({ method: "compile", arg: object });
    }
    render(scene: Scene) {
      gl.calls.push({ method: "render", children: snapshot(scene) });
    }
    dispose() {
      gl.calls.push({ method: "dispose" });
    }
    forceContextLoss() {
      gl.calls.push({ method: "forceContextLoss" });
      this.canvas.dispatchEvent(new Event("webglcontextlost"));
    }
  }
  return { ...three, WebGLRenderer: FakeWebGLRenderer };
});

vi.mock("../../../../hooks/useCardImage.ts", () => ({
  useCardImage: vi.fn((name: string) => ({
    src: `${name}.png`,
    isLoading: false,
    isRotated: false,
    isFlip: false,
  })),
  // Lazy: the factory is hoisted above `DEFAULT_BACK`.
  useCardBackImage: vi.fn(() => DEFAULT_BACK),
}));

const advanceFailedSource = vi.fn();
const INSTALLED_BACK = {
  kind: "installed",
  src: "back.png",
  assetKey: assetKey("asset:v1:card_back:W10"),
  packId: packId("core"),
  catalogRoot: catalogRoot("a".repeat(64)),
} as const;
// An installed source passes through `corsOnlySrc` unchanged, so `loadBack()`
// finds `img[src="back.png"]`.
const DEFAULT_BACK = { src: "back.png", isLoading: false, source: INSTALLED_BACK, advanceFailedSource };

const X = 7;
const Y = 8;
const FRAME_MS = 16;
const CARD_W = 63;
const CARD_H = 88;

function face(objectId: number, cardName = "Llanowar Elves", isToken = false): AnimationImageSnapshot {
  return { objectId, cardName, faceIndex: 0, isToken };
}

/** The snapshot a step queued now animates: the next to commit. */
function queuedSeq() {
  return useGameStore.getState().lastCommittedSeq + 1;
}

function spec(
  objectId: number,
  route: CardFlightRoute,
  faces: Pick<CardFlightSpec, "startFace" | "endFace" | "startBack" | "endBack"> = { startFace: null, endFace: null },
  owningStepMs = 500,
): CardFlightSpec {
  return {
    kind: "flight",
    objectId,
    sourceId: objectId,
    route,
    ...faces,
    endColors: null,
    pace: 1,
    owningStepMs,
    snapshotSeq: queuedSeq(),
    delayMs: 0,
    sweep: null,
  };
}

const CAST: CardFlightRoute = { from: "Hand", to: "Stack", ownerId: 0 };
const RESOLVE: CardFlightRoute = { from: "Stack", to: "Battlefield", ownerId: 0 };

/** A library-to-hand draw spec whose face still has to load. */
function drawSpec(objectId: number, cardName = "Forest"): CardFlightSpec {
  const pose = { x: 40, y: 700, w: CARD_W, h: CARD_H, angleDeg: 0 };
  return {
    ...spec(objectId, { from: "Library", to: "Hand", ownerId: 0 }, {
      startFace: null, endFace: face(objectId, cardName),
    }),
    draw: {
      anchors: { from: pose, to: pose, layer: "board" },
      timing: { ownerId: 0, slotIndex: 0, drawCount: 1, delayMs: 0, pace: 1 },
      snapshot: null,
      projectionEpoch: 0,
      startsFaceUp: false,
      cancelEpoch: presentationCancelEpoch(),
    },
  };
}

function committedBoard(
  specification: CardFlightSpec,
  mode: NonNullable<CardFlightSpec["board"]>["mode"],
  destination?: CardPose,
) {
  const controller = new AbortController();
  const complete = vi.fn();
  const from = { x: 70, y: 140, w: 80, h: 112, angleDeg: 0 };
  const to = { ...(destination ?? { x: 270, y: 360, w: 98, h: 63, angleDeg: 90 }) };
  const board = { mode, from, aim: () => to, signal: controller.signal, complete };
  return { flight: { ...specification, board }, to, controller, complete };
}

// Stand in for the DOM grow picture while the real flight and scene draw.
function stubGrowPicture(readiness: "grow" | "wait", paint: growTile.GrowTile["paint"] = () => "card") {
  vi.spyOn(scryfall, "resolveOracleIdSync").mockImplementation((name) => name.toLowerCase());
  vi.spyOn(scryfall, "residentCardLayoutSync").mockReturnValue("normal");
  const startTravel = vi.fn(() => readiness === "grow");
  vi.spyOn(growTile, "createGrowTile").mockReturnValue({
    poll: () => readiness, startTravel, paint,
    preparePaint: () => () => "card", finish: vi.fn(), dispose: vi.fn(),
  });
  return startTravel;
}

/** Adds a laid-out anchor node: happy-dom reports zero size for every node. */
function anchor(attributes: Record<string, string>, left = 40, top = 600) {
  const el = document.createElement("div");
  for (const [name, value] of Object.entries(attributes)) el.setAttribute(name, value);
  Object.defineProperty(el, "offsetWidth", { configurable: true, value: CARD_W });
  Object.defineProperty(el, "offsetHeight", { configurable: true, value: CARD_H });
  el.getBoundingClientRect = () => new DOMRect(left, top, CARD_W, CARD_H);
  document.body.appendChild(el);
  return el;
}

/** Stubs `el`'s layout box: happy-dom reports zero for every node. */
function stubBox(el: HTMLElement, width: number, height: number) {
  Object.defineProperty(el, "offsetWidth", { configurable: true, value: width });
  Object.defineProperty(el, "offsetHeight", { configurable: true, value: height });
}

/** An `<img>` with a stubbed layout box and `complete` flag, added to `parent`.
 *  A face fills its node (63 × 88); a pip is 4 × 4. */
function addImg(parent: HTMLElement, width: number, height: number, complete: boolean) {
  const img = document.createElement("img");
  stubBox(img, width, height);
  Object.defineProperty(img, "complete", { configurable: true, get: () => complete });
  parent.appendChild(img);
  return img;
}

const addFace = (parent: HTMLElement) => addImg(parent, CARD_W, CARD_H, true);
const addPip = (parent: HTMLElement) => addImg(parent, 4, 4, true);

/** What a surface renders while its face loads: a `<div>` with no `<img>`. */
function addPulse(parent: HTMLElement) {
  const pulse = document.createElement("div");
  parent.appendChild(pulse);
  return pulse;
}

const handCard = (objectId: number) =>
  anchor({ "data-hand-card": "", "data-object-id": String(objectId) });

async function advance(ms: number) {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
}

async function frames(count: number) {
  await advance(count * FRAME_MS);
}

function last<T>(items: readonly T[]): T | undefined {
  return items[items.length - 1];
}

function calls(method: RendererCall["method"]) {
  return gl.calls.filter((call) => call.method === method);
}

const hasVisible = (call: RendererCall, name: string) =>
  call.children?.some((child) => child.name === name && child.visible) ?? false;

const flightRenders = () => calls("render").filter((call) => hasVisible(call, "card-flight"));

function visibleDust(call: RendererCall | undefined) {
  return call?.children?.filter((child) => child.name === "landing-dust" && child.visible) ?? [];
}

function dustRenders() {
  return calls("render").filter((call) => hasVisible(call, "landing-dust"));
}

function dustSpecks(): number | undefined {
  const call = [...calls("render")].reverse().find((entry) => hasVisible(entry, "landing-dust"));
  if (!call) return undefined;
  return visibleDust(call).reduce(
    (total, child) => total + (child.object as Points).geometry.getAttribute("position").count,
    0,
  );
}

function dustClouds(): number {
  return new Set(dustRenders().flatMap((call) => visibleDust(call).map((child) => child.object))).size;
}

/** The CSS-space centre and spans of the newest visible dust's sampled outline. */
function dustFootprint() {
  const call = [...calls("render")].reverse().find((entry) => hasVisible(entry, "landing-dust"));
  const dust = call ? visibleDust(call)[0] : undefined;
  if (!dust) throw new Error("no landing dust");
  const positions = (dust.object as Points).geometry.getAttribute("position");
  let x = 0;
  let y = 0;
  let minX = Infinity;
  let maxX = -Infinity;
  let minY = Infinity;
  let maxY = -Infinity;
  for (let i = 0; i < positions.count; i += 1) {
    const px = positions.getX(i);
    const py = -positions.getY(i);
    x += px;
    y += py;
    minX = Math.min(minX, px);
    maxX = Math.max(maxX, px);
    minY = Math.min(minY, py);
    maxY = Math.max(maxY, py);
  }
  return { x: x / positions.count, y: y / positions.count, width: maxX - minX, height: maxY - minY };
}

function noDustSeen(): boolean {
  return !calls("render").some((call) => hasVisible(call, "landing-dust"));
}

function veiled(objectId: number) {
  return useAnimationStore.getState().flightVeiledObjectIds.has(objectId);
}

/** The engine commits the step's state. */
const commitEngine = () =>
  act(() => {
    useGameStore.setState((state) => ({
      engineCommitEpoch: state.engineCommitEpoch + 1,
      lastCommittedSeq: state.lastCommittedSeq + 1,
    }));
  });

function canvas() {
  const element = document.querySelector<HTMLCanvasElement>("canvas[data-card-vfx]");
  if (!element) throw new Error("no overlay canvas");
  return element;
}

function loadBack() {
  const back = document.querySelector<HTMLImageElement>('img[src="back.png"]');
  if (!back) throw new Error("no back loader");
  fireEvent.load(back);
}

function faceLoader(cardName = "Llanowar Elves") {
  return document.querySelector<HTMLImageElement>(`img[src="${cardName}.png"]`);
}

function faceLoaders(cardName = "Llanowar Elves") {
  return [...document.querySelectorAll<HTMLImageElement>(`img[src="${cardName}.png"]`)];
}

async function renderLayer({ tier = "full", strict = false }: { tier?: "full" | "reduced"; strict?: boolean } = {}) {
  const ref = createRef<CardVfxLayerHandle>();
  const tree = <CardVfxLayer ref={ref} tier={tier} />;
  const utils = render(strict ? <StrictMode>{tree}</StrictMode> : tree);
  await act(async () => {
    await vi.dynamicImportSettled();
  });
  const present = (effect: CardVfxSpec, classic: () => void = vi.fn(), onImpact?: () => void) => {
    act(() => ref.current?.present(effect, classic, onImpact));
    return classic;
  };
  return { ref, present, ...utils };
}

/** Lets the layer take the turns a test held, and every later one. */
async function releaseTurns() {
  await act(async () => {
    gl.holdTurns = false;
    for (const settle of gl.heldTurns.splice(0)) settle();
    await vi.advanceTimersByTimeAsync(0);
  });
}

const drawablesUnder = (root: Object3D) => {
  const drawables: Array<Mesh | Points> = [];
  root.traverse((object) => {
    if ((object as Mesh).isMesh || (object as Points).isPoints) drawables.push(object as Mesh | Points);
  });
  return drawables;
};

/** Renders the layer and lets it warm up to ready; no effect is presented. */
async function readyLayer(options?: Parameters<typeof renderLayer>[0]) {
  const layer = await renderLayer(options);
  loadBack();
  await frames(1);
  expect(useAnimationStore.getState().cardVfxReady).toBe(true);
  expect(gl.constructed).toBe(1);
  return layer;
}

let unveilSpy: ReturnType<typeof vi.spyOn>;

beforeEach(() => {
  resetDrawApproachEstimate();
  vi.useFakeTimers({
    toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame", "performance"],
  });
  Object.assign(gl, { attempts: 0, constructed: 0, throwOnCreate: false, holdTurns: false });
  gl.heldTurns.length = 0;
  gl.calls.length = 0;
  // The file's `afterEach` does not reset a `vi.fn`'s implementation, so an
  // overridden back source would leak into every later test.
  vi.mocked(useCardBackImage).mockReturnValue(DEFAULT_BACK);
  vi.spyOn(HTMLImageElement.prototype, "decode").mockResolvedValue(undefined);
  // The animation store's watermarks outlive `clearQueue()`, and the game sequence restarts at 0:
  // a snapshot an earlier test abandoned would read as abandoned here.
  useAnimationStore.setState({ presentationSnapshotSeq: 0, abandonedSnapshotSeq: 0 });
  unveilSpy = vi.spyOn(useAnimationStore.getState(), "unveilFlight");
});

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  vi.clearAllMocks();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe("CardVfxLayer present contract", () => {
  it("tells the warm-up when an effect had to run Classic without it", async () => {
    gl.holdTurns = true;
    const { present } = await renderLayer();
    loadBack();
    expect(gl.effectMissed()).toBe(false);
    present(spec(X, CAST));
    expect(gl.effectMissed()).toBe(true);
    // A context restored later in the game starts afresh.
    await releaseTurns();
    expect(useAnimationStore.getState().cardVfxReady).toBe(true);
    expect(gl.effectMissed()).toBe(false);
  });

  it("V3-1a: before init, present runs Classic once, synchronously, and veils nothing", async () => {
    const { present } = await renderLayer();
    handCard(X);

    const classic = present(spec(X, CAST));

    expect(classic).toHaveBeenCalledTimes(1);
    expect(useAnimationStore.getState().flightVeiledObjectIds.size).toBe(0);
  });

  it("V3-1b: the scene starts with the back image and no effect; every present until ready is Classic", async () => {
    const { present } = await renderLayer();
    handCard(X);

    // Module loaded, back unsettled: an effect starts nothing.
    expect(present(spec(X, CAST))).toHaveBeenCalledTimes(1);
    await frames(1);
    expect(gl.attempts).toBe(0);

    gl.holdTurns = true;
    loadBack();
    await frames(1);
    // The renderer waits for a quiet turn too, and effects do not start another.
    expect(gl.attempts).toBe(0);
    expect(gl.effectMissed()).toBe(true);
    expect(present(spec(X, CAST))).toHaveBeenCalledTimes(1);
    expect(veiled(X)).toBe(false);

    await releaseTurns();
    expect(gl.constructed).toBe(1);
    expect(present(spec(X, CAST))).not.toHaveBeenCalled();
    expect(veiled(X)).toBe(true);
  });

  it("V3-1c: once ready, a present starts a GL flight and veils its object instead of running Classic", async () => {
    const { present } = await readyLayer();
    // No veil-aware source and no active flight: Classic, once, unveiled.
    const unsourced = present(spec(X, CAST));
    expect(unsourced).toHaveBeenCalledTimes(1);
    expect(veiled(X)).toBe(false);
    handCard(X);

    const classic = present(spec(X, CAST));

    expect(classic).not.toHaveBeenCalled();
    expect(veiled(X)).toBe(true);
    await frames(1);
    expect(flightRenders().length).toBeGreaterThan(0);
  });

  it.each(["full", "reduced"] as const)(
    "V3-1d: at tier %s, init compiles every registered effect kind's warm-up meshes, textured",
    async (tier) => {
      const warmUps = SCENE_EFFECT_KINDS.map((kind) => {
        const returned: Object3D[] = [];
        const original = kind.warmUp.bind(kind);
        vi.spyOn(kind, "warmUp").mockImplementation((host) => {
          const objects = original(host);
          returned.push(...objects);
          return objects;
        });
        return returned;
      });

      await readyLayer({ tier });

      const compiled = calls("compile").map((call) => call.arg as Object3D);
      for (const returned of warmUps) {
        expect(returned.length).toBeGreaterThan(0);
        for (const root of returned) {
          for (const object of drawablesUnder(root)) expect(compiled).toContain(object);
        }
      }
      expect(compiled.map((object) => object.name)).toEqual(
        expect.arrayContaining(["card-flight-warmup", "card-shadow-warmup"]),
      );
      const card = compiled.find((object) => object.name === "card-flight-warmup") as Mesh<never, ShaderMaterial>;
      expect(card.material.uniforms.uFront.value).toMatchObject({ isTexture: true });
      expect(card.material.uniforms.uBack.value).toMatchObject({ isTexture: true });
    },
  );

  it("V3-1e: the back is uploaded once in init, before the warm-up frame, and never by a flight", async () => {
    const { present } = await readyLayer();
    const back = document.querySelector('img[src="back.png"]');
    const backUploads = () =>
      gl.calls.filter((call) => call.method === "initTexture" && (call.arg as Texture).image === back);

    expect(backUploads()).toHaveLength(1);
    const uploadAt = gl.calls.indexOf(backUploads()[0]);
    const warmUpRenderAt = gl.calls.findIndex((call) => call.method === "render");
    expect(uploadAt).toBeLessThan(warmUpRenderAt);

    handCard(X);
    present(spec(X, CAST));
    await frames(2);
    expect(flightRenders().length).toBeGreaterThan(0);
    expect(backUploads()).toHaveLength(1);
  });

  it("V3-1f: a visible face is uploaded before the flight's first frame; a hidden one loads nothing", async () => {
    const { present } = await readyLayer();
    handCard(X);
    const useCardImageCalls = vi.mocked(useCardImage).mock.calls.length;

    // Both faces hidden: no loader, no face upload, no image lookup.
    const hiddenUploads = calls("initTexture").length;
    present(spec(X, CAST));
    expect(faceLoader()).toBeNull();
    await frames(2);
    expect(calls("initTexture")).toHaveLength(hiddenUploads);
    expect(vi.mocked(useCardImage).mock.calls).toHaveLength(useCardImageCalls);

    handCard(Y);
    const classic = present(spec(Y, CAST, { startFace: face(Y), endFace: face(Y) }));
    const loader = faceLoader();
    expect(loader).not.toBeNull();
    await act(async () => {
      if (loader) fireEvent.load(loader);
    });
    const faceUpload = gl.calls.findIndex(
      (call) => call.method === "initTexture" && (call.arg as Texture).image === loader,
    );
    expect(faceUpload).toBeGreaterThanOrEqual(0);
    const rendersBefore = gl.calls.length;
    await frames(1);
    const firstYRender = gl.calls.findIndex(
      (call, index) =>
        index >= rendersBefore &&
        call.method === "render" &&
        (call.children ?? []).filter((child) => child.name === "card-flight").length === 2,
    );
    expect(firstYRender).toBeGreaterThan(faceUpload);
    expect(classic).not.toHaveBeenCalled();
  });

  const zoneCard = (zone: "Hand" | "Graveyard" | "Stack", objectId: number) => zone === "Hand"
    ? handCard(objectId)
    : zone === "Stack"
      ? anchor({ "data-stack-entry": String(objectId) })
      : anchor({ "data-zone-fan-card": zone, "data-object-id": String(objectId) });

  it.each([
    ["a hand cast", "Hand", false],
    ["a graveyard wing cast", "Graveyard", false],
    ["a cast joined by its resolution", "Hand", true],
  ] as const)("V3-1f: %s takes off from where its card settled while the face loaded", async (_name, zone, joined) => {
    const { present } = await readyLayer();
    // X settles 200px to the right while its face loads; Y's card is gone by
    // then, so Y keeps the pose it was offered from, which is where X began.
    const moving = zoneCard(zone, X);
    const leaving = zoneCard(zone, Y);
    for (const [id, name] of [[X, "Llanowar Elves"], [Y, "Grizzly Bears"]] as const) {
      const faces = { startFace: face(id, name), endFace: face(id, name) };
      present(spec(id, { ...CAST, from: zone }, faces));
      if (joined) present(spec(id, RESOLVE, faces));
    }

    moving.getBoundingClientRect = () => new DOMRect(240, 600, CARD_W, CARD_H);
    leaving.remove();
    await act(async () => {
      for (const name of ["Llanowar Elves", "Grizzly Bears"]) {
        const loader = faceLoader(name);
        if (loader) fireEvent.load(loader);
      }
    });
    await frames(1);

    const flights = last(flightRenders())?.children?.filter((child) => child.name === "card-flight") ?? [];
    expect(flights).toHaveLength(2);
    expect(flights[0].position[0] - flights[1].position[0]).toBeGreaterThan(100);
  });

  it("V3-1f: a resolving spell keeps its offered pose when the stack moves while its face loads", async () => {
    const { present } = await readyLayer();
    const moving = zoneCard("Stack", X);
    zoneCard("Stack", Y);
    for (const [id, name] of [[X, "Llanowar Elves"], [Y, "Grizzly Bears"]] as const) {
      present(spec(id, RESOLVE, { startFace: face(id, name), endFace: face(id, name) }));
    }

    moving.getBoundingClientRect = () => new DOMRect(1040, 600, CARD_W, CARD_H);
    await act(async () => {
      for (const name of ["Llanowar Elves", "Grizzly Bears"]) {
        const loader = faceLoader(name);
        if (loader) fireEvent.load(loader);
      }
    });
    await frames(1);

    const flights = last(flightRenders())?.children?.filter((child) => child.name === "card-flight") ?? [];
    expect(flights).toHaveLength(2);
    expect(Math.abs(flights[0].position[0] - flights[1].position[0])).toBeLessThan(100);
  });

  it.each([
    ["light", "Llanowar Elves", 1, 1.025, 0.96],
    ["heavy", "Colossal Dreadmaw", 6, 1.04, 0.93],
  ] as const)(
    "renders a committed %s landing from its captured source without an outgoing DOM node",
    async (_weight, name, manaValue, pressX, pressY) => {
      stubGrowPicture("grow");
      const { present } = await readyLayer();
      const objects = buildObjectMap(gameObjectFactory.withId(X).named(name).creature().build());
      useGameStore.setState({ gameState: buildGameState({ objects, derived: { mana_values: { [X]: manaValue } } }) });
      // Llanowar Elves — 1/1 for {G}; Colossal Dreadmaw — 6/6 Dinosaur with trample for {4}{G}{G}.
      const image = face(X, name);
      const { flight, to, complete } = committedBoard(
        spec(X, RESOLVE, { startFace: image, endFace: image }, 0), "resolve-permanent",
      );
      commitEngine();
      canvas().getBoundingClientRect = () => new DOMRect(10, 20, 800, 600);
      const fallback = present(flight);
      await frames(2); // Decode is allowed even though the pre-commit step was zero.
      const loader = faceLoader(name);
      if (!loader) throw new Error("no face loader for committed flight");
      await act(async () => fireEvent.load(loader));
      await frames(1);
      const flightChild = () => last(flightRenders())?.children?.find((child) => child.name === "card-flight");
      expect(flightChild()?.position).toEqual([60, -120, 0]);

      // Away from the endpoints: the landing follows t^1.6, not a cast's smoothstep.
      await frames(9);
      const t = (9 * FRAME_MS) / BOARD_LAND_MS;
      const travelled = flightChild()?.position[0] ?? NaN;
      expect(travelled).toBeCloseTo(70 + (270 - 70) * t ** 1.6 - 10, 2);
      expect(travelled).not.toBeCloseTo(70 + (270 - 70) * t * t * (3 - 2 * t) - 10, 1);

      to.x = 290;
      // 24 ms and 40 ms after touchdown bracket the deepest press at 30 ms:
      // press = 0.8 on the way down, 0.875 on the slower way up.
      await frames(10);
      const rising = flightChild()?.object.scale;
      expect(rising?.x).toBeCloseTo(to.w * (1 + 0.8 * (pressX - 1)), 2);
      expect(rising?.y).toBeCloseTo(to.h * (1 + 0.8 * (pressY - 1)), 2);
      await frames(1);
      const landed = flightChild();
      expect(landed?.position).toEqual([280, -340, 0]);
      expect(landed?.object.quaternion.z).toBeCloseTo(-Math.SQRT1_2);
      expect(landed?.object.scale.x).toBeCloseTo(to.w * (1 + 0.875 * (pressX - 1)), 2);
      expect(landed?.object.scale.y).toBeCloseTo(to.h * (1 + 0.875 * (pressY - 1)), 2);
      expect(complete).not.toHaveBeenCalled();
      await frames(8);
      expect(complete).toHaveBeenCalledTimes(1);
      expect(fallback).not.toHaveBeenCalled();
    },
  );

  it.each(["timeout", "abort"] as const)("settles a committed cast that cannot decode (%s)", async (reason) => {
    const { present } = await readyLayer();
    const image = face(X);
    const { flight, controller, complete } = committedBoard(
      spec(X, CAST, { startFace: image, endFace: image }, 0), "cast",
    );
    commitEngine();
    const fallback = present(flight);
    expect(faceLoader()).not.toBeNull();
    if (reason === "abort") act(() => controller.abort());
    await advance(160);
    expect(fallback).toHaveBeenCalledTimes(reason === "timeout" ? 1 : 0);
    expect(faceLoader()).toBeNull();
    expect(flightRenders()).toEqual([]);
    expect(complete).not.toHaveBeenCalled(); // The commit owner handles abort or Classic.
  });

  it("V3-1g (i): a second present for a flying object hands off from its pose with no unveil between", async () => {
    const { present } = await readyLayer();
    handCard(X);
    present(spec(X, CAST));
    await frames(5);
    const before = last(flightRenders());
    const lastPose = before?.children?.find((child) => child.name === "card-flight")?.position;

    // No stack entry exists yet: the resolution continues the active flight.
    const classic = present(spec(X, RESOLVE));
    expect(classic).not.toHaveBeenCalled();
    await frames(1);

    const after = last(flightRenders());
    const flights = after?.children?.filter((child) => child.name === "card-flight") ?? [];
    expect(flights).toHaveLength(1);
    expect(flights[0].position[0]).toBeCloseTo(lastPose?.[0] ?? NaN, 6);
    expect(flights[0].position[1]).toBeCloseTo(lastPose?.[1] ?? NaN, 6);
    expect(flights[0].position[2]).toBeCloseTo(lastPose?.[2] ?? NaN, 6);
    expect(unveilSpy).not.toHaveBeenCalled();
    expect(veiled(X)).toBe(true);
  });

  it("V3-1g (ii): presents that join a pending start make one flight on load, or both run Classic in order at the deadline", async () => {
    const { present } = await readyLayer();
    handCard(X);
    const faces = { startFace: face(X), endFace: face(X) };

    const cast = present(spec(X, CAST, faces));
    const resolve = present(spec(X, RESOLVE, faces));
    const loader = faceLoader();
    await act(async () => {
      if (loader) fireEvent.load(loader);
    });
    await frames(1);
    const flights = last(flightRenders())?.children?.filter((child) => child.name === "card-flight");
    expect(flights).toHaveLength(1);
    expect(cast).not.toHaveBeenCalled();
    expect(resolve).not.toHaveBeenCalled();

    handCard(Y);
    const order: string[] = [];
    present(spec(Y, CAST, { startFace: face(Y, "Grizzly Bears"), endFace: face(Y, "Grizzly Bears") }), () => order.push("cast"));
    present(spec(Y, RESOLVE, { startFace: face(Y, "Grizzly Bears"), endFace: face(Y, "Grizzly Bears") }), () => order.push("resolve"));
    await advance(CARD_FLIGHT_FACE_READY_MAX_MS);
    expect(order).toEqual(["cast", "resolve"]);
    expect(veiled(Y)).toBe(false);
  });

  it("uses the current viewer preference when a queued flight starts loading its sleeve", async () => {
    const { present } = await readyLayer();
    handCard(X);
    const prefs = usePreferencesStore.getState();
    prefs.setShowOpponentsSleeves(true);
    const loadSrc = vi.spyOn(HTMLImageElement.prototype, "src", "set");
    const back = { seat: 1, sleeve: { type: "Pattern", pattern: "Orbit", color: "#1b183e" } } as const;
    try {
      const classic = present(spec(X, CAST, { startFace: null, endFace: face(X), startBack: back, endBack: back }));
      const loader = faceLoader();
      expect(loader).not.toBeNull();
      expect(loadSrc.mock.calls.flat()).not.toContain(sleeveAsset("Orbit", "#1b183e"));
      prefs.setShowOpponentsSleeves(false);
      await act(async () => {
        if (loader) fireEvent.load(loader);
      });
      await frames(2);

      expect(flightRenders().length).toBeGreaterThan(0);
      expect(classic).not.toHaveBeenCalled();
      expect(loadSrc.mock.calls.flat()).not.toContain(sleeveAsset("Orbit", "#1b183e"));
    } finally {
      prefs.setShowOpponentsSleeves(true);
    }
  });

  it("keeps the predecessor's sleeve until handoff and applies the successor's preference", async () => {
    const { present } = await readyLayer();
    handCard(X);
    const prefs = usePreferencesStore.getState();
    const imageSrc = vi.spyOn(HTMLImageElement.prototype, "src", "set");
    const back = { seat: 1, sleeve: { type: "Pattern", pattern: "Orbit", color: "#1b183e" } } as const;
    const shownBack = () => {
      const object = last(flightRenders())?.children?.find((child) => child.name === "card-flight")?.object;
      return (object as Mesh<never, ShaderMaterial>).material.uniforms.uBack.value as Texture;
    };

    prefs.setShowOpponentsSleeves(true);
    try {
      present(spec(X, CAST, { startFace: null, endFace: null, startBack: back, endBack: back }));
      const sleeve = imageSrc.mock.contexts[imageSrc.mock.calls.findIndex(([src]) => src === sleeveAsset("Orbit", "#1b183e"))] as HTMLImageElement;
      expect(sleeve).toBeInstanceOf(HTMLImageElement);
      await act(async () => fireEvent.load(sleeve));
      await frames(1);
      expect(shownBack().image).toBe(sleeve);

      prefs.setShowOpponentsSleeves(false);
      await frames(1);
      expect(shownBack().image).toBe(sleeve);

      expect(present(spec(X, RESOLVE, { startFace: null, endFace: null, startBack: back }))).not.toHaveBeenCalled();
      await frames(1);
      expect(shownBack().image).toBe(document.querySelector('img[src="back.png"]'));
    } finally {
      prefs.setShowOpponentsSleeves(true);
    }
  });

  it("selects separate local images for a flight's departure and arrival seats", async () => {
    const { present } = await readyLayer();
    const gameId = "ai-flight-sleeves";
    const gallery = { type: "Pattern", pattern: "Panel", color: "#171e2a" } as const;
    const prefs = usePreferencesStore.getState();
    const imageSrc = vi.spyOn(HTMLImageElement.prototype, "src", "set");
    useGameStore.setState({ gameId });
    useGameSleeveImage.setState({ gameId, urls: { 0: "blob:own", 2: "blob:ai" } });
    prefs.setShowOpponentsSleeves(true);
    try {
      handCard(X);
      present(spec(X, CAST, {
        startFace: null, endFace: null,
        startBack: { seat: 2, sleeve: gallery },
        endBack: { seat: 0, sleeve: gallery },
      }));
      expect(imageSrc.mock.calls.flat()).toEqual(expect.arrayContaining(["blob:ai", "blob:own"]));
      expect(imageSrc.mock.calls.flat()).not.toContain(sleeveAsset("Panel", "#171e2a"));
    } finally {
      useGameSleeveImage.setState({ gameId: null, urls: {} });
      prefs.setShowOpponentsSleeves(true);
    }
  });

  it("drops revoked local sleeve art from active and subsequent flights", async () => {
    const { present } = await readyLayer();
    const gameId = "flight-delete-sleeve";
    const back = { seat: 0, sleeve: { type: "Pattern", pattern: "Panel", color: "#171e2a" } } as const;
    const local = "blob:removed";
    const imageSrc = vi.spyOn(HTMLImageElement.prototype, "src", "set");
    const shownBack = () => {
      const object = last(flightRenders())?.children?.find((child) => child.name === "card-flight")?.object;
      return (object as Mesh<never, ShaderMaterial>).material.uniforms.uBack.value as Texture;
    };
    useGameStore.setState({ gameId });
    useGameSleeveImage.setState({ gameId, urls: { 0: local } });
    try {
      handCard(X);
      present(spec(X, CAST, { startFace: null, endFace: null, startBack: back, endBack: back }));
      const element = imageSrc.mock.contexts[imageSrc.mock.calls.findIndex(([src]) => src === local)] as HTMLImageElement;
      expect(element).toBeInstanceOf(HTMLImageElement);
      await act(async () => fireEvent.load(element));
      await frames(1);
      expect(shownBack().image).toBe(element);

      useGameSleeveImage.setState({ gameId, urls: {} });
      await frames(1);
      expect(shownBack().image).toBe(document.querySelector('img[src="back.png"]'));
      expect(element.getAttribute("src")).toBeNull();

      handCard(Y);
      imageSrc.mockClear();
      present(spec(Y, CAST, { startFace: null, endFace: null, startBack: back, endBack: back }));
      expect(imageSrc.mock.calls.flat()).toContain(sleeveAsset("Panel", "#171e2a"));
      expect(imageSrc.mock.calls.flat()).not.toContain(local);
    } finally {
      useGameSleeveImage.setState({ gameId: null, urls: {} });
    }
  });

  it("requests and uploads one sleeve texture for a batch with the same pattern and color", async () => {
    const { present } = await readyLayer();
    const imageSrc = vi.spyOn(HTMLImageElement.prototype, "src", "set");
    const back = { seat: 0, sleeve: { type: "Pattern", pattern: "Panel", color: "#171e2a" } } as const;
    for (const id of [X, Y]) {
      handCard(id);
      present(spec(id, CAST, { startFace: null, endFace: null, startBack: back, endBack: back }));
    }
    const src = sleeveAsset("Panel", "#171e2a");
    expect(imageSrc.mock.calls.flat().filter((value) => value === src)).toHaveLength(1);
    const sleeve = imageSrc.mock.contexts[imageSrc.mock.calls.findIndex(([value]) => value === src)] as HTMLImageElement;
    expect(sleeve).toBeInstanceOf(HTMLImageElement);
    await act(async () => sleeve.decode());
    await frames(1);

    const uploads = calls("initTexture").filter(({ arg }) => (arg as Texture).image === sleeve);
    expect(uploads).toHaveLength(1);
    const flights = last(flightRenders())?.children?.filter((child) => child.name === "card-flight") ?? [];
    expect(flights).toHaveLength(2);
    for (const { object } of flights) {
      expect((object as Mesh<never, ShaderMaterial>).material.uniforms.uBack.value).toBe(uploads[0]?.arg);
    }
  });

  it("moves a face-up-only flight while a sleeve image is still pending", async () => {
    const { present } = await readyLayer();
    const imageSrc = vi.spyOn(HTMLImageElement.prototype, "src", "set");
    const back = { seat: 0, sleeve: { type: "Pattern", pattern: "Panel", color: "#171e2a" } } as const;
    handCard(X);
    handCard(Y);
    anchor({ "data-stack-entry": String(Y) }, 700, 200);
    present(spec(X, CAST, { startFace: null, endFace: null, startBack: back }));
    expect(imageSrc.mock.calls.flat()).toContain(sleeveAsset("Panel", "#171e2a"));

    const shown = face(Y);
    present(spec(Y, CAST, { startFace: shown, endFace: shown, startBack: back, endBack: back }));
    const loader = faceLoader();
    expect(loader).not.toBeNull();
    await act(async () => { if (loader) fireEvent.load(loader); });
    const position = () => last(flightRenders())?.children?.filter((child) => child.name === "card-flight")[1]?.position;
    await frames(1);
    const start = position();
    expect(start).toBeDefined();
    await frames(3);
    expect(position()).not.toEqual(start);
  });

  it("V3-1h: a face that misses its deadline presents Classic once, and a late load starts nothing", async () => {
    const { present } = await readyLayer();
    handCard(X);
    const owningStepMs = 300;
    const deadline = Math.min(CARD_FLIGHT_FACE_READY_MAX_MS, 0.3 * owningStepMs);

    const classic = present(spec(X, CAST, { startFace: face(X), endFace: face(X) }, owningStepMs));
    const loader = faceLoader();
    await advance(deadline - 1);
    expect(classic).not.toHaveBeenCalled();
    await advance(1);
    expect(classic).toHaveBeenCalledTimes(1);
    expect(veiled(X)).toBe(false);

    await act(async () => {
      if (loader) fireEvent.load(loader);
    });
    await frames(2);
    expect(classic).toHaveBeenCalledTimes(1);
    expect(veiled(X)).toBe(false);
    expect(flightRenders()).toHaveLength(0);
  });

  it("V3-1i: a renderer that cannot be created leaves the layer Classic for good", async () => {
    gl.throwOnCreate = true;
    const { present } = await renderLayer();
    handCard(X);
    present(spec(99, CAST));
    loadBack();
    await frames(1);
    await advance(1);
    expect(gl.attempts).toBe(1);

    for (let i = 0; i < 3; i += 1) {
      expect(present(spec(X, CAST))).toHaveBeenCalledTimes(1);
      await frames(1);
    }
    expect(gl.attempts).toBe(1);
    expect(veiled(X)).toBe(false);
  });

  it("V3-1j: a lost context releases veils and presents Classic; a restore re-warms the same renderer", async () => {
    const { present } = await readyLayer();
    handCard(X);
    present(spec(X, CAST));
    await frames(2);
    expect(veiled(X)).toBe(true);

    act(() => {
      canvas().dispatchEvent(new Event("webglcontextlost"));
    });
    expect(unveilSpy).toHaveBeenCalledWith(X);
    expect(veiled(X)).toBe(false);
    expect(present(spec(X, CAST))).toHaveBeenCalledTimes(1);

    const callsBeforeRestore = gl.calls.length;
    gl.holdTurns = true;
    act(() => {
      canvas().dispatchEvent(new Event("webglcontextrestored"));
    });
    expect(gl.calls).toHaveLength(callsBeforeRestore);
    expect(present(spec(X, CAST))).toHaveBeenCalledTimes(1);

    await releaseTurns();
    const restored = gl.calls.slice(callsBeforeRestore);
    const compiled = restored.filter((call) => call.method === "compile");
    expect(compiled.length).toBeGreaterThan(0);
    expect(restored.filter((call) => call.method === "render")).toHaveLength(compiled.length);

    expect(present(spec(X, CAST))).not.toHaveBeenCalled();
    expect(veiled(X)).toBe(true);
    expect(gl.constructed).toBe(1);
  });

  it("keeps the normal WebGL face timeout for a full-card battlefield landing", async () => {
    const { battlefieldCardDisplay } = usePreferencesStore.getState();
    usePreferencesStore.setState({ battlefieldCardDisplay: "full_card" });
    try {
      const { present } = await readyLayer();
      const image = face(X);
      const { flight } = committedBoard(spec(X, RESOLVE, { startFace: image, endFace: image }), "resolve-permanent");
      const timing: BoardFlightTiming = { leaveAtMs: performance.now() };
      const classic = present({ ...flight, board: { ...flight.board, timing } });
      const deadline = Math.min(CARD_FLIGHT_FACE_READY_MAX_MS, 0.3 * BOARD_LAND_MS * flight.pace);

      await advance(deadline - 1);
      expect(faceLoader()).not.toBeNull();
      expect(classic).not.toHaveBeenCalled();
      await advance(1);
      expect(faceLoader()).toBeNull();
      expect(classic).toHaveBeenCalledTimes(1);
      expect(timing.growWaitUntilMs).toBeUndefined();
    } finally {
      usePreferencesStore.setState({ battlefieldCardDisplay });
    }
  });

  it("continues an unfinished board flight in Classic on context loss with the same absolute timing", async () => {
    const { present, ref } = await readyLayer();
    const { flight, complete } = committedBoard(spec(X, CAST), "cast");
    const timing: BoardFlightTiming = { leaveAtMs: performance.now() };
    const classic = vi.fn();
    commitEngine();
    canvas().getBoundingClientRect = () => new DOMRect(0, 0, 800, 600);

    present({ ...flight, board: { ...flight.board, timing } }, classic);
    await frames(2);
    expect(timing.startedAtMs).toEqual(expect.any(Number));

    act(() => {
      canvas().dispatchEvent(new Event("webglcontextlost"));
    });
    expect(classic).toHaveBeenCalledTimes(1);
    expect(complete).not.toHaveBeenCalled();
    expect(ref.current).not.toBeNull();
  });

  it("does nothing on context loss after a board flight has landed", async () => {
    const { present } = await readyLayer();
    const { flight, complete } = committedBoard(spec(X, CAST), "cast");
    const timing: BoardFlightTiming = { leaveAtMs: performance.now() };
    const classic = vi.fn();
    commitEngine();
    canvas().getBoundingClientRect = () => new DOMRect(0, 0, 800, 600);

    present({ ...flight, board: { ...flight.board, timing } }, classic);
    await frames(Math.ceil(BOARD_CAST_MS / FRAME_MS) + 4);
    expect(complete).toHaveBeenCalledTimes(1);

    act(() => {
      canvas().dispatchEvent(new Event("webglcontextlost"));
    });
    expect(classic).not.toHaveBeenCalled();
    expect(complete).toHaveBeenCalledTimes(1);
  });

  it("V3-1k: many flights share the one renderer", async () => {
    const { present } = await readyLayer();
    for (let id = 10; id < 16; id += 1) {
      handCard(id);
      expect(present(spec(id, CAST))).not.toHaveBeenCalled();
      await frames(3);
    }
    expect(gl.constructed).toBe(1);
  });

  it("V3-1l: the frame loop runs while a flight is active and stops, hidden, once it ends", async () => {
    const { present } = await readyLayer();
    handCard(X);
    const rafSpy = vi.spyOn(window, "requestAnimationFrame");
    present(spec(X, CAST));
    await frames(3);
    const whileActive = rafSpy.mock.calls.length;
    await frames(1);
    expect(rafSpy.mock.calls.length).toBeGreaterThan(whileActive);
    expect(canvas().style.visibility).toBe("visible");

    // The commit shows the own node with its face already loaded; the flight lands and ends.
    addFace(anchor({ "data-stack-entry": String(X) }, 700, 200));
    commitEngine();
    await advance(RESOLVE_FLIGHT_MS + 10 * FRAME_MS);
    expect(veiled(X)).toBe(false);
    const idle = rafSpy.mock.calls.length;
    await frames(10);
    expect(rafSpy.mock.calls.length).toBe(idle);
    expect(canvas().style.visibility).toBe("hidden");
  });

  it("unmount releases retained warm-up resources exactly once", async () => {
    const { unmount } = await readyLayer();
    const objects = calls("compile").map((call) => call.arg as Mesh | Points);
    const geometries = new Set(objects.map((object) => object.geometry));
    const materials = new Set(objects.flatMap((object) => Array.isArray(object.material) ? object.material : [object.material]));
    const card = objects.find((object) => object.name === "card-flight-warmup") as Mesh<never, ShaderMaterial>;
    const textures = new Set<Texture>([card.material.uniforms.uFront.value, card.material.uniforms.uBack.value]);
    const disposals = [...geometries, ...materials, ...textures].map((resource) => vi.spyOn(resource, "dispose"));
    for (const dispose of disposals) expect(dispose).not.toHaveBeenCalled();
    unmount();
    for (const dispose of disposals) expect(dispose).toHaveBeenCalledTimes(1);
  });

  it("unmount during context restoration stops the pending warm-up", async () => {
    const { unmount } = await readyLayer();
    act(() => canvas().dispatchEvent(new Event("webglcontextlost")));
    gl.holdTurns = true;
    act(() => canvas().dispatchEvent(new Event("webglcontextrestored")));
    expect(gl.heldTurns).toHaveLength(1);
    unmount();
    const renders = calls("render").length;
    await releaseTurns();
    expect(calls("render")).toHaveLength(renders);
    expect(calls("dispose")).toHaveLength(1);
    expect(useAnimationStore.getState().cardVfxReady).toBe(false);
  });

  it("V3-1m: unmount runs each waiting Classic once, releases each veil once, and nothing after", async () => {
    const { present, unmount } = await readyLayer();
    handCard(X);
    handCard(Y);
    present(spec(X, CAST));
    await frames(1);
    const waiting = present(spec(Y, CAST, { startFace: face(Y), endFace: face(Y) }));
    expect(veiled(X)).toBe(true);

    unmount();

    expect(waiting).toHaveBeenCalledTimes(1);
    expect(unveilSpy).toHaveBeenCalledTimes(1);
    expect(unveilSpy).toHaveBeenCalledWith(X);
    expect(calls("dispose")).toHaveLength(1);
    expect(calls("forceContextLoss")).toHaveLength(1);

    await advance(CARD_FLIGHT_FACE_READY_MAX_MS + 10 * FRAME_MS);
    expect(waiting).toHaveBeenCalledTimes(1);
    expect(unveilSpy).toHaveBeenCalledTimes(1);
  });

  it("V3-1n (i): a resolution with no own node after the commit abandons: one unveil, then the GL card fades out", async () => {
    const { present } = await readyLayer();
    anchor({ "data-stack-entry": String(X) }, 700, 200);
    present(spec(X, RESOLVE));
    await frames(2);
    expect(veiled(X)).toBe(true);

    act(() => {
      useGameStore.setState((state) => ({
        engineCommitEpoch: state.engineCommitEpoch + 1,
        lastCommittedSeq: state.lastCommittedSeq + 1,
      }));
    });
    await frames(2);
    expect(veiled(X)).toBe(false);
    expect(unveilSpy).toHaveBeenCalledTimes(1);
    expect(unveilSpy).toHaveBeenCalledWith(X);

    const fadeStart = gl.calls.length;
    await frames(2);
    expect(gl.calls.slice(fadeStart).some((call) => call.method === "render" && hasVisible(call, "card-flight"))).toBe(true);
    await advance(ABANDON_FADE_MS);
    const afterFade = gl.calls.length;
    await frames(3);
    expect(gl.calls.slice(afterFade).some((call) => hasVisible(call, "card-flight"))).toBe(false);
    expect(canvas().style.visibility).toBe("hidden");
    expect(unveilSpy).toHaveBeenCalledTimes(1);
  });

  it("V3-1n (ii): a resolution onto its own card-shaped slot stays veiled until it lands and settles", async () => {
    const { present } = await readyLayer();
    anchor({ "data-stack-entry": String(X) }, 700, 200);
    present(spec(X, RESOLVE));
    await frames(1);
    anchor({ "data-permanent-card": String(X) }, 300, 400);
    act(() => {
      useGameStore.setState((state) => ({
        engineCommitEpoch: state.engineCommitEpoch + 1,
        lastCommittedSeq: state.lastCommittedSeq + 1,
      }));
    });

    await advance(RESOLVE_FLIGHT_MS / 2);
    expect(veiled(X)).toBe(true);
    // Past t = 1 (the leg's end) but inside the settle.
    await advance(RESOLVE_FLIGHT_MS / 2 + 2 * FRAME_MS);
    expect(veiled(X)).toBe(true);
    expect(unveilSpy).not.toHaveBeenCalled();

    await advance(SETTLE_MS + 3 * FRAME_MS);
    expect(veiled(X)).toBe(false);
    expect(unveilSpy).toHaveBeenCalledTimes(1);
    expect(unveilSpy).toHaveBeenCalledWith(X);
  });

  it.each([
    ["full", true],
    ["reduced", false],
  ] as const)("V4-1: a battlefield landing at tier %s kicks up dust: %s", async (tier, dusty) => {
    const { present } = await readyLayer({ tier });
    anchor({ "data-stack-entry": String(X) }, 700, 200);
    present(spec(X, RESOLVE));
    await frames(1);
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 400));
    act(() => {
      useGameStore.setState((state) => ({
        engineCommitEpoch: state.engineCommitEpoch + 1,
        lastCommittedSeq: state.lastCommittedSeq + 1,
      }));
    });
    // Under the veil, in the middle of the settle: nothing has been kicked up yet.
    await advance(RESOLVE_FLIGHT_MS + 3 * FRAME_MS);
    expect(veiled(X)).toBe(true);
    expect(noDustSeen()).toBe(true);

    // Frame by frame to the release, which drops the veil: the dust is raised in that frame.
    for (let i = 0; i < 20 && veiled(X); i += 1) {
      expect(noDustSeen()).toBe(true);
      await frames(1);
    }
    expect(veiled(X)).toBe(false);

    expect(dustRenders().length > 0).toBe(dusty);
    if (dusty) {
      expect(dustClouds()).toBe(1);
      expect(dustSpecks()).toBe(110);
    }
    // One landing, one dust cloud; it clears itself and the loop goes idle.
    for (const call of dustRenders()) {
      expect(call.children?.filter((child) => child.name === "landing-dust")).toHaveLength(1);
    }
    await advance(1000);
    expect(hasVisible(last(calls("render")) as RendererCall, "landing-dust")).toBe(false);
    expect(canvas().style.visibility).toBe("hidden");
  });

  it("V5-3: a draw leaves the library after its stagger and lands in the veiled hand slot", async () => {
    const { present } = await readyLayer();
    anchor({ "data-library-pile": "0" }, 40, 700);
    const draw = { ...spec(X, { from: "Library", to: "Hand", ownerId: 0 }), delayMs: 100 };
    present(draw);
    await frames(2);
    // Veiled at once, so the hand never shows the card before its flight;
    // until its turn it rests on the pile it leaves from.
    expect(veiled(X)).toBe(true);
    const flightAt = () => last(flightRenders())?.children?.find((child) => child.name === "card-flight")?.position;
    const pile = flightAt();
    expect(pile?.[1]).toBeCloseTo(-(700 + CARD_H / 2), 0);
    await advance(100 + 5 * FRAME_MS);
    expect(flightAt()).not.toEqual(pile);

    addFace(anchor({ "data-hand-card": "", "data-object-id": String(X) }, 200, 760));
    act(() => {
      useGameStore.setState((state) => ({
        engineCommitEpoch: state.engineCommitEpoch + 1,
        lastCommittedSeq: state.lastCommittedSeq + 1,
      }));
    });
    await advance(DRAW_FLIGHT_MS + LAND_STATIONARY_WAIT_MAX_MS + 10 * FRAME_MS);
    expect(veiled(X)).toBe(false);
    expect(unveilSpy).toHaveBeenCalledWith(X);
  });

  it("releases a draw's hand veil when its flight is disposed synchronously while it starts", async () => {
    const warmUp = vi.spyOn(SCENE_EFFECT_KINDS[0], "warmUp");
    const { present } = await readyLayer();
    const scene = warmUp.mock.calls[0]?.[0] as unknown as CardVfxScene;
    anchor({ "data-library-pile": "0" }, 40, 700);
    const pose = { x: 40, y: 700, w: CARD_W, h: CARD_H, angleDeg: 0 };
    const draw = {
      anchors: { from: pose, to: pose, layer: "board" as const },
      timing: { ownerId: 0, slotIndex: 0, drawCount: 1, delayMs: 0, pace: 1 },
      snapshot: null,
      projectionEpoch: 0,
      startsFaceUp: false,
      cancelEpoch: presentationCancelEpoch(),
    };
    const start = scene.startCardFlight.bind(scene);
    vi.spyOn(scene, "startCardFlight").mockImplementation((request) => {
      const started = start(request);
      // A flight disposed synchronously before startCardFlight returns.
      request.draw?.dispose(false);
      return started;
    });

    present({ ...spec(X, { from: "Library", to: "Hand", ownerId: 0 }), draw });

    expect(useAnimationStore.getState().drawVeils.has(X)).toBe(false);
  });

  it("F1: a cancelled draw waiting for its face starts no flight and holds no veil when the face arrives", async () => {
    const { present } = await readyLayer();
    anchor({ "data-library-pile": "0" }, 40, 700);
    const card = handCard(X);
    const classic = present(drawSpec(X));
    const loader = faceLoader("Forest");
    expect(loader).not.toBeNull();

    act(() => cancelPresentationTails());
    await act(async () => { if (loader) fireEvent.load(loader); });
    await frames(2);

    expect(classic).not.toHaveBeenCalled();
    expect(flightRenders()).toHaveLength(0);
    expect(useAnimationStore.getState().drawVeils.has(X)).toBe(false);
    expect(veiled(X)).toBe(false);
    expect(card).toBeVisible();
  });

  it("hands a draw into an opponent's row to Classic, which passes it under their life plate", async () => {
    const { present } = await readyLayer();
    anchor({ "data-library-pile": "0" }, 40, 700);
    const own = drawSpec(X);
    const opponent = drawSpec(X + 1);
    opponent.draw = { ...opponent.draw!, anchors: { ...opponent.draw!.anchors, opponentRow: true } };

    const ownClassic = present(own);
    const opponentClassic = present(opponent);

    // The canvas above the board would paint the card over the plate; only Classic clips around it.
    expect(opponentClassic).toHaveBeenCalledTimes(1);
    expect(ownClassic).not.toHaveBeenCalled();
  });

  it("hands a board flight into an opponent's row to Classic, which passes it under their life plate", async () => {
    const { present } = await readyLayer();
    // Lightning Bolt, returned to its owner's hand by Remand.
    const { flight } = committedBoard(spec(X, { from: "Stack", to: "Hand", ownerId: 1 }), "stack-transfer");
    commitEngine();

    const classic = present({ ...flight, board: { ...flight.board, opponentRow: true } });

    // New cannot cut under the plate; Classic mounts the same clip and turn as a draw.
    expect(classic).toHaveBeenCalledTimes(1);
    expect(useAnimationStore.getState().flightVeiledObjectIds.has(X)).toBe(false);
  });

  it("F1: a cancelled draw whose face times out runs no Classic fallback", async () => {
    const { present } = await readyLayer();
    anchor({ "data-library-pile": "0" }, 40, 700);
    const card = handCard(X);
    const classic = present(drawSpec(X));
    expect(faceLoader("Forest")).not.toBeNull();

    act(() => cancelPresentationTails());
    await advance(CARD_FLIGHT_FACE_READY_MAX_MS);
    await frames(2);

    expect(classic).not.toHaveBeenCalled();
    expect(flightRenders()).toHaveLength(0);
    expect(useAnimationStore.getState().drawVeils.has(X)).toBe(false);
    expect(veiled(X)).toBe(false);
    expect(card).toBeVisible();
  });

  it("F1: a draw presented after a cancel has the new epoch and still flies", async () => {
    const { present } = await readyLayer();
    anchor({ "data-library-pile": "0" }, 40, 700);
    handCard(X);
    act(() => cancelPresentationTails());
    const classic = present(drawSpec(X));
    const loader = faceLoader("Forest");
    expect(loader).not.toBeNull();

    await act(async () => { if (loader) fireEvent.load(loader); });
    await frames(2);

    expect(classic).not.toHaveBeenCalled();
    expect(useAnimationStore.getState().drawVeils.has(X)).toBe(true);
    expect(flightRenders().length).toBeGreaterThan(0);
  });

  it("V4-2: casts and graveyard landings kick up no dust", async () => {
    const { present } = await readyLayer();
    handCard(X);
    present(spec(X, CAST));
    await frames(3);
    addFace(anchor({ "data-stack-entry": String(X) }, 700, 200));
    commitEngine();
    await advance(CAST_FLIGHT_MS + 10 * FRAME_MS);
    expect(veiled(X)).toBe(false);

    addFace(anchor({ "data-graveyard-pile": "0", "data-grouped-ids": String(Y) }, 40, 700));
    anchor({ "data-stack-entry": String(Y) }, 700, 200);
    present(spec(Y, { from: "Stack", to: "Graveyard", ownerId: 0 }));
    commitEngine();
    await advance(RESOLVE_FLIGHT_MS + SETTLE_MS + 10 * FRAME_MS);
    expect(veiled(Y)).toBe(false);

    expect(calls("render").some((call) => hasVisible(call, "landing-dust"))).toBe(false);
  });

  it("V11-7: a token leaves from its source's surface, and with no source surface presents Classic", async () => {
    const { present } = await readyLayer();
    const elf = face(X, "Elf Warrior");
    const token = { ...spec(X, RESOLVE, { startFace: elf, endFace: elf }), sourceId: Y };
    expect(present(token)).toHaveBeenCalledTimes(1);

    anchor({ "data-stack-entry": String(Y) }, 700, 200);
    const classic = present(token);
    await act(async () => {
      const loader = faceLoader("Elf Warrior");
      if (loader) fireEvent.load(loader);
    });
    await frames(1);

    expect(classic).not.toHaveBeenCalled();
    expect(veiled(X)).toBe(true);
    const card = flightRenders()[0]?.children?.find((child) => child.name === "card-flight");
    expect(card?.position[0]).toBeCloseTo(700 + CARD_W / 2);
    expect(card?.position[1]).toBeCloseTo(-(200 + CARD_H / 2));
  });

  it.each([
    ["Library", { "data-library-pile": "1" }],
    ["Exile", { "data-exile-pile": "1" }],
  ] as const)("V11-9: a card flies into its owner's %s pile and ends there, its old surface veiled until the commit", async (to, pile) => {
    const { present } = await readyLayer();
    handCard(X);
    anchor(pile, 40, 700);

    present(spec(X, { from: "Hand", to, ownerId: 1 }));
    await frames(1);
    expect(veiled(X)).toBe(true);

    // Well inside the await bound, so only a landing (not an abandon) ends it.
    await advance(RESOLVE_FLIGHT_MS + LAND_STATIONARY_WAIT_MAX_MS + LAND_REVEAL_WAIT_MAX_MS + 10 * FRAME_MS);
    expect(canvas().style.visibility).toBe("hidden");
    // The hand card is still in hand until the commit moves it.
    expect(veiled(X)).toBe(true);
    commitEngine();
    expect(veiled(X)).toBe(false);
    expect(unveilSpy).toHaveBeenCalledTimes(1);
  });

  it("V11-10: a flight that starts while a landed flight waits on the commit keeps the veil past it", async () => {
    const { present } = await readyLayer();
    handCard(X);
    anchor({ "data-exile-pile": "1" }, 40, 700);
    present(spec(X, { from: "Hand", to: "Exile", ownerId: 1 }));
    await advance(RESOLVE_FLIGHT_MS + LAND_STATIONARY_WAIT_MAX_MS + LAND_REVEAL_WAIT_MAX_MS + 10 * FRAME_MS);
    expect(veiled(X)).toBe(true);

    present(spec(X, { from: "Exile", to: "Hand", ownerId: 1 }));
    await frames(1);
    commitEngine();
    expect(veiled(X)).toBe(true);
    expect(unveilSpy).not.toHaveBeenCalled();
  });

  it("V11-11: a flight whose commit lands while its face loads ends on its own node without another commit", async () => {
    const { present } = await readyLayer();
    handCard(X);
    const classic = present(spec(X, CAST, { startFace: face(X), endFace: face(X) }));

    commitEngine();
    addFace(anchor({ "data-stack-entry": String(X) }, 700, 200));
    await act(async () => {
      const loader = faceLoader();
      if (loader) fireEvent.load(loader);
    });
    await advance(CAST_FLIGHT_MS + LAND_STATIONARY_WAIT_MAX_MS + LAND_REVEAL_WAIT_MAX_MS + 10 * FRAME_MS);

    expect(classic).not.toHaveBeenCalled();
    expect(veiled(X)).toBe(false);
  });

  it("V11-12: a flight whose step's commit landed before it was presented ends without another commit", async () => {
    const { present } = await readyLayer();
    handCard(X);
    anchor({ "data-exile-pile": "1" }, 40, 700);
    const queued = spec(X, { from: "Hand", to: "Exile", ownerId: 1 });

    commitEngine();
    present(queued);
    await advance(RESOLVE_FLIGHT_MS + LAND_STATIONARY_WAIT_MAX_MS + LAND_REVEAL_WAIT_MAX_MS + 10 * FRAME_MS);

    expect(veiled(X)).toBe(false);
  });

  it("V11-13: a flight whose step's snapshot a newer one superseded before it was queued ends without a commit", async () => {
    const { present } = await readyLayer();
    handCard(X);
    anchor({ "data-exile-pile": "1" }, 40, 700);

    commitEngine();
    commitEngine();

    // The step animates the snapshot before the committed one.
    const classic = present({ ...spec(X, { from: "Hand", to: "Exile", ownerId: 1 }), snapshotSeq: queuedSeq() - 2 });
    await frames(1);
    expect(veiled(X)).toBe(true);
    await advance(RESOLVE_FLIGHT_MS + LAND_STATIONARY_WAIT_MAX_MS + LAND_REVEAL_WAIT_MAX_MS + 10 * FRAME_MS);

    expect(classic).not.toHaveBeenCalled();
    expect(veiled(X)).toBe(false);
  });

  it("V11-8: a covered event shows nothing while its move flies, waits on one still loading, and is Classic otherwise", async () => {
    const { present } = await renderLayer();
    expect(present({ kind: "covered", objectId: X })).toHaveBeenCalledTimes(1);
    loadBack();
    await frames(1);
    await advance(1);
    expect(gl.constructed).toBe(1);

    // No move of its own presented: Classic.
    expect(present({ kind: "covered", objectId: X })).toHaveBeenCalledTimes(1);
    // A flight under way holds the veil.
    handCard(X);
    present(spec(X, CAST));
    expect(present({ kind: "covered", objectId: X })).not.toHaveBeenCalled();

    // A flight still loading its face: the covered Classic runs only if it falls back.
    anchor({ "data-permanent-card": String(Y) }, 300, 400);
    const move = present(spec(Y, { from: "Battlefield", to: "Hand", ownerId: 0 }, { startFace: face(Y), endFace: face(Y) }));
    const waiting = present({ kind: "covered", objectId: Y });
    expect(waiting).not.toHaveBeenCalled();
    await advance(CARD_FLIGHT_FACE_READY_MAX_MS + 10);
    expect(move).toHaveBeenCalledTimes(1);
    expect(waiting).toHaveBeenCalledTimes(1);
  });

  it("V3-1n (iii): a released card stays drawn until the destination shows its face", async () => {
    const { present } = await readyLayer();
    anchor({ "data-stack-entry": String(X) }, 700, 200);
    present(spec(X, RESOLVE));
    await frames(1);
    // The destination renders a pulse where its face will be, beside a
    // complete pip: only the face-sized image counts.
    const permanent = anchor({ "data-permanent-card": String(X) }, 300, 400);
    const pulse = addPulse(permanent);
    addPip(permanent);
    act(() => {
      useGameStore.setState((state) => ({
        engineCommitEpoch: state.engineCommitEpoch + 1,
        lastCommittedSeq: state.lastCommittedSeq + 1,
      }));
    });

    await advance(RESOLVE_FLIGHT_MS + SETTLE_MS + 5 * FRAME_MS);
    expect(unveilSpy).toHaveBeenCalledTimes(1);
    expect(unveilSpy).toHaveBeenCalledWith(X);
    for (let i = 0; i < 3; i += 1) {
      await frames(1);
      expect(hasVisible(last(calls("render")) as RendererCall, "card-flight")).toBe(true);
    }

    // The face arrives, as the surface renders it once its source resolves.
    pulse.remove();
    addFace(permanent);
    await frames(2);
    expect(hasVisible(last(calls("render")) as RendererCall, "card-flight")).toBe(false);
    // The landing dust outlives the card; the overlay hides once it clears.
    await advance(1000);
    expect(canvas().style.visibility).toBe("hidden");
  });

  it("V3-1q: the back is requested under a CORS-only URL, and an installed back is left alone", async () => {
    const R = CARD_BACK_URL;
    const rewritten = new URL(corsOnlySrc({ kind: "remote", src: R }));
    expect(rewritten.searchParams.get("cors")).toBe("1");
    expect(rewritten.origin).toBe(new URL(R).origin);
    expect(rewritten.pathname).toBe(new URL(R).pathname);
    expect(rewritten.toString()).not.toBe(R);
    const withQuery = new URL(corsOnlySrc({ kind: "remote", src: `${R}?v=2` }));
    expect(withQuery.searchParams.get("v")).toBe("2");
    expect(withQuery.searchParams.get("cors")).toBe("1");
    expect(corsOnlySrc({ ...INSTALLED_BACK, src: "blob:pack-back" })).toBe("blob:pack-back");

    const source = { kind: "remote", src: R } as const;
    vi.mocked(useCardBackImage).mockReturnValue({ src: R, isLoading: false, source, advanceFailedSource });
    await renderLayer();
    const sources = [...document.querySelectorAll("img")].map((img) => img.getAttribute("src"));
    expect(sources).toContain(corsOnlySrc(source));
    expect(sources).not.toContain(R);
    expect(document.querySelector(`img[src="${corsOnlySrc(source)}"]`)?.getAttribute("crossorigin")).toBe(
      "anonymous",
    );
  });

  it("V3-1p: a failed back advances the ladder with its own URL; with no back, flips run Classic and other flights run GL", async () => {
    const R = CARD_BACK_URL;
    const source = { kind: "remote", src: R } as const;
    vi.mocked(useCardBackImage).mockReturnValue({ src: R, isLoading: false, source, advanceFailedSource });
    const failed = await renderLayer();
    const back = document.querySelector<HTMLImageElement>(`img[src="${corsOnlySrc(source)}"]`);
    if (!back) throw new Error("no back loader");
    fireEvent.error(back);
    expect(advanceFailedSource).toHaveBeenCalledTimes(1);
    expect(advanceFailedSource).toHaveBeenCalledWith(R);
    failed.unmount();

    // The ladder is exhausted: the loader settles `null` and init runs.
    vi.mocked(useCardBackImage).mockReturnValue({ src: null, isLoading: false, source: null, advanceFailedSource });
    const { present } = await renderLayer();
    present(spec(99, CAST));
    await frames(1);
    await advance(1);
    expect(gl.constructed).toBe(1);

    handCard(X);
    const flip = present(spec(X, CAST, { startFace: null, endFace: face(X) }));
    expect(flip).toHaveBeenCalledTimes(1);
    expect(veiled(X)).toBe(false);
    // A flight that needs no back still flies.
    handCard(Y);
    const still = present(spec(Y, CAST, { startFace: face(Y, "Grizzly Bears"), endFace: face(Y, "Grizzly Bears") }));
    const loader = faceLoader("Grizzly Bears");
    await act(async () => {
      if (loader) fireEvent.load(loader);
    });
    expect(veiled(Y)).toBe(true);
    expect(still).not.toHaveBeenCalled();
  });

  it("V3-1p: with the remote back loaded, a flip flight runs GL", async () => {
    const source = { kind: "remote", src: CARD_BACK_URL } as const;
    vi.mocked(useCardBackImage).mockReturnValue({
      src: CARD_BACK_URL,
      isLoading: false,
      source,
      advanceFailedSource,
    });
    const { present } = await renderLayer();
    present(spec(99, CAST));
    const back = document.querySelector<HTMLImageElement>(`img[src="${corsOnlySrc(source)}"]`);
    if (!back) throw new Error("no back loader");
    fireEvent.load(back);
    await frames(1);
    await advance(1);
    expect(gl.constructed).toBe(1);

    handCard(X);
    const flip = present(spec(X, CAST, { startFace: null, endFace: face(X) }));
    const loader = faceLoader();
    await act(async () => {
      if (loader) fireEvent.load(loader);
    });
    expect(flip).not.toHaveBeenCalled();
    expect(veiled(X)).toBe(true);
    await frames(1);
    expect(flightRenders().length).toBeGreaterThan(0);
  });

  /** A ready layer with a cast of X released onto a stack entry whose art is
   *  still loading: a pulse beside a complete pip, so the cast's card is
   *  revealing. Returns the scene runtime its `warmUp` received. */
  async function revealingCast() {
    const warmUp = vi.spyOn(SCENE_EFFECT_KINDS[0], "warmUp");
    const layer = await readyLayer();
    // The scene runtime is the `host` init lends to each effect kind's warm-up.
    const scene = warmUp.mock.calls[0]?.[0] as unknown as CardVfxScene | undefined;
    handCard(X);
    layer.present(spec(X, CAST));
    const entry = anchor({ "data-stack-entry": String(X) }, 700, 200);
    addPulse(entry);
    addPip(entry);
    commitEngine();
    await advance(CAST_FLIGHT_MS + 5 * FRAME_MS);
    expect(unveilSpy).toHaveBeenCalledWith(X);
    await frames(2);
    // The hold is live: the card is still drawn over the loading entry.
    expect(hasVisible(last(calls("render")) as RendererCall, "card-flight")).toBe(true);
    if (!scene) throw new Error("no scene");
    return { ...layer, scene };
  }

  it("V3-1r: a GL resolution replaces a revealing cast with exactly one card", async () => {
    const { present, scene } = await revealingCast();
    expect(scene.hasFlight(X)).toBe(false);

    const classic = present(spec(X, RESOLVE));
    await frames(1);

    const flights = last(flightRenders())?.children?.filter((child) => child.name === "card-flight" && child.visible);
    expect(flights).toHaveLength(1);
    expect(veiled(X)).toBe(true);
    expect(classic).not.toHaveBeenCalled();
    expect(scene.hasFlight(X)).toBe(true);
  });

  it("V3-1u: a Classic resolution ends a revealing cast's card, but not before its face deadline", async () => {
    const { present } = await revealingCast();
    const deadline = Math.min(CARD_FLIGHT_FACE_READY_MAX_MS, 0.3 * 500);

    // The face never fires `load`, so this present waits for its deadline.
    const classic = present(spec(X, RESOLVE, { startFace: null, endFace: face(X) }));
    await advance(deadline - 1);
    expect(classic).not.toHaveBeenCalled();
    expect(hasVisible(last(calls("render")) as RendererCall, "card-flight")).toBe(true);

    await advance(1);
    expect(classic).toHaveBeenCalledTimes(1);
    const afterClassic = gl.calls.length;
    await frames(2);
    expect(gl.calls.slice(afterClassic).some((call) => hasVisible(call, "card-flight"))).toBe(false);
    expect(canvas().style.visibility).toBe("hidden");
    expect(veiled(X)).toBe(false);
  });

  it("V3-1o: a StrictMode mount → unmount → mount still initialises one renderer and presents GL", async () => {
    const { present } = await readyLayer({ strict: true });
    handCard(X);

    const classic = present(spec(X, CAST));

    expect(classic).not.toHaveBeenCalled();
    expect(veiled(X)).toBe(true);
    await frames(1);
    expect(flightRenders().length).toBeGreaterThan(0);
    expect(gl.constructed).toBe(1);
  });
});

it("keeps a normal Hand->Battlefield flight's veil over the arriving permanent until it lands", async () => {
  const { present } = await readyLayer();
  handCard(X);
  anchor({ "data-permanent-card": String(X) }, 300, 400);
  present(spec(X, { from: "Hand", to: "Battlefield", ownerId: 0 }, { startFace: null, endFace: null }));
  expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(true);
  expect(flightVeilCovers(useAnimationStore.getState(), X, "Battlefield")).toBe(true);

  commitEngine();
  await advance(RESOLVE_FLIGHT_MS / 2);
  expect(flightVeilCovers(useAnimationStore.getState(), X, "Battlefield")).toBe(true);
  await advance(RESOLVE_FLIGHT_MS / 2 + SETTLE_MS + 10 * FRAME_MS);
  expect(veiled(X)).toBe(false);
});

describe("CardVfxLayer per-slot veil holds", () => {
  async function loadFace() {
    const loader = faceLoader();
    expect(loader).not.toBeNull();
    await act(async () => {
      if (loader) fireEvent.load(loader);
    });
  }

  const quietGraveyardFlight = (to: "Battlefield" | "Exile" = "Battlefield"): CardFlightSpec => ({
    ...spec(X, { from: "Graveyard", to, ownerId: 0 }, { startFace: face(X), endFace: null }),
    removal: { departingSurface: "Graveyard" },
  });

  const boardStrike = (): DamageStrikeSpec => ({
    kind: "damage",
    snapshotSeq: queuedSeq(),
    cause: "fire",
    origin: { zone: "Stack", objectId: 20, ownerId: 0 },
    target: { kind: "permanent", objectId: X, face: face(X) },
    amount: 3,
    pace: 1,
    owningStepMs: 900,
  });

  it("keeps a board 'all' hold from hiding a later quiet Graveyard hold's arrival surface", async () => {
    const { present } = await readyLayer();
    canvas().getBoundingClientRect = () => new DOMRect(0, 0, 1024, 768);
    anchor({ "data-stack-entry": "20" }, 600, 300);
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 100));

    present(boardStrike());
    await loadFace();
    await advance(DAMAGE_CAUSE_IMPACT_MS + 6 * FRAME_MS);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Battlefield")).toBe(true);

    // The object is also quietly leaving the graveyard in the same batch.
    // Its source must lie inside the stubbed 1024×768 canvas: a clipped
    // quiet removal source presents Classic.
    anchor({ "data-zone-fan-card": "Graveyard", "data-object-id": String(X) }, 40, 600);
    anchor({ "data-exile-pile": "0" }, 100, 600);
    const quietClassic = present(quietGraveyardFlight());
    expect(quietClassic).not.toHaveBeenCalled();
    await loadFace();
    await frames(1);
    // Both holds stand: the board's "all" still covers everything.
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Battlefield")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Graveyard")).toBe(true);

    // The hit ends and releases only its own "all" hold.
    await advance(HIT_S * 1000 + 4 * FRAME_MS);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Graveyard")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Battlefield")).toBe(false);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(false);
  });

  it("covers the Battlefield for a normal Hand->Battlefield flight after a quiet Graveyard hold", async () => {
    const { present } = await readyLayer();
    canvas().getBoundingClientRect = () => new DOMRect(0, 0, 1024, 768);
    // Inside the stubbed canvas bounds: a clipped quiet removal source
    // presents Classic instead of starting a WebGL flight.
    anchor({ "data-zone-fan-card": "Graveyard", "data-object-id": String(X) }, 40, 600);
    anchor({ "data-exile-pile": "0" }, 100, 600);
    present(quietGraveyardFlight());
    await loadFace();
    await frames(1);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Graveyard")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Battlefield")).toBe(false);

    handCard(X);
    anchor({ "data-permanent-card": String(X) }, 300, 400);
    const classic = present(spec(X, { from: "Hand", to: "Battlefield", ownerId: 0 }));
    expect(classic).not.toHaveBeenCalled();
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Battlefield")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Hand")).toBe(true);
  });

  it("takes the object-wide hold for a quiet Graveyard->Exile flight until it lands", async () => {
    const { present } = await readyLayer();
    canvas().getBoundingClientRect = () => new DOMRect(0, 0, 1024, 768);
    anchor({ "data-zone-fan-card": "Graveyard", "data-object-id": String(X) }, 40, 600);
    anchor({ "data-exile-pile": "0" }, 100, 600);
    const classic = present(quietGraveyardFlight("Exile"));
    expect(classic).not.toHaveBeenCalled();
    await loadFace();
    await frames(1);
    // The "all" hold hides every surface while the flight stands, not only the Graveyard it left.
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Battlefield")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Exile")).toBe(true);

    // The commit mounts the card's Exile ghost under its holder while the flight still carries it.
    commitEngine();
    anchor({ "data-exile-ghost": String(X) }, 510, 420);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Exile")).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Battlefield")).toBe(true);

    await advance(RESOLVE_FLIGHT_MS + LAND_STATIONARY_WAIT_MAX_MS + 10 * FRAME_MS);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Exile")).toBe(false);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Battlefield")).toBe(false);
    expect(veiled(X)).toBe(false);
  });
});

describe("CardVfxLayer landing dust", () => {
  type Present = (effect: CardVfxSpec, classic?: () => void) => () => void;
  // Frames from a flight's first drawn frame (elapsed 0) to its touchdown and release.
  const TOUCHDOWN_FRAME = Math.ceil(BOARD_LAND_MS / FRAME_MS);
  const RELEASE_FRAME = Math.ceil((BOARD_LAND_MS + BOARD_LAND_PRESS_MS) / FRAME_MS);
  type Arrival = { kind: "library" | "token" | "effect-put"; route: CardFlightRoute; name: string; manaValue: number };
  const ARRIVALS: Arrival[] = [
    // Colossal Dreadmaw — {4}{G}{G}. Raise the Alarm's Soldier token is a 1/1 with mana value 0.
    { kind: "library", route: { from: "Library", to: "Battlefield", ownerId: 0 }, name: "Colossal Dreadmaw", manaValue: 6 },
    { kind: "token", route: { from: "Stack", to: "Battlefield", ownerId: 0 }, name: "Soldier", manaValue: 0 },
    // Hill Giant — {3}{R}. An effect puts it onto the battlefield from exile.
    { kind: "effect-put", route: { from: "Exile", to: "Battlefield", ownerId: 0 }, name: "Hill Giant", manaValue: 4 },
  ];

  function seedTable(
    objectId: number,
    { manaValue, controller = 0, players = [0, 1] as number[], isToken = false, isCardCopy = false }:
      { manaValue: number; controller?: number; players?: number[]; isToken?: boolean; isCardCopy?: boolean },
  ) {
    const object = gameObjectFactory.withId(objectId).controlledBy(controller)
      .params(isToken ? { is_token: true, display_source: isCardCopy ? "Card" : "Token" } : {})
      .build();
    act(() => {
      useGameStore.setState({
        gameState: buildGameState({
          players: buildPlayers(players),
          seat_order: players,
          objects: buildObjectMap(object),
          derived: { mana_values: { [objectId]: manaValue } },
        }),
      });
    });
  }

  /** Presents a committed board landing and waits for its first drawn frame (elapsed 0). */
  async function boardLanding(
    present: Present,
    { id = X, name, manaValue, controller = 0, players = [0, 1] as number[], destination, grow = true, aim,
      route = RESOLVE, hiddenHand = false, isToken = false, isCardCopy = false, noImage = false }:
      { id?: number; name: string; manaValue: number; controller?: number; players?: number[]; destination?: CardPose;
        grow?: boolean; route?: CardFlightRoute; hiddenHand?: boolean; isToken?: boolean; isCardCopy?: boolean;
        noImage?: boolean; aim?: () => CardPose | null },
  ) {
    if (grow) stubGrowPicture("grow");
    seedTable(id, { manaValue, controller, players, isToken, isCardCopy });
    const picture = noImage ? null : face(id, name, isToken && !isCardCopy);
    const { flight, controller: abort, complete, to } = committedBoard(
      spec(id, route, { startFace: hiddenHand ? null : picture, endFace: picture }, 0),
      "resolve-permanent",
      destination,
    );
    commitEngine();
    canvas().getBoundingClientRect = () => new DOMRect(10, 20, 800, 600);
    const classic = present(aim ? { ...flight, board: { ...flight.board, aim } } : flight);
    if (picture) {
      await frames(2);
      const loader = faceLoader(name);
      if (!loader) throw new Error("no face loader");
      await act(async () => { fireEvent.load(loader); });
    }
    await frames(1);
    return { abort, classic, complete, to };
  }

  it("releases an ordinary WebGL arrival where it stopped when the aim disappears", async () => {
    const { present } = await readyLayer();
    const destination = { x: 360, y: 445, w: 120, h: 90, angleDeg: 0 };
    let aim: CardPose | null = destination;
    const { complete, classic } = await boardLanding(present, {
      name: "Colossal Dreadmaw", manaValue: 6, grow: false, aim: () => aim,
    });
    await frames(5);
    const lastTravel = last(flightRenders())?.children?.find((child) => child.name === "card-flight");
    const t = 5 * FRAME_MS / BOARD_LAND_MS;
    expect(lastTravel?.position[0]).toBeCloseTo(60 + (destination.x - 70) * t * t * (3 - 2 * t), 2);
    const drawn = flightRenders().length;
    aim = null;
    await frames(1);
    expect(complete).toHaveBeenCalledTimes(1);
    expect(flightRenders()).toHaveLength(drawn);
    expect(classic).not.toHaveBeenCalled();
    expect(noDustSeen()).toBe(true);
  });

  it.each([
    { splitRow: false, painted: false, specks: 110 },
    { splitRow: true, painted: false, specks: 110 },
    { splitRow: false, painted: true, specks: 150 },
    { splitRow: true, painted: true, specks: 0 },
  ])("presses and dusts a stale WebGL grow (split row: $splitRow, painted: $painted)", async ({ splitRow, painted, specks }) => {
    const { present } = await readyLayer();
    const target = anchor({ "data-permanent-card": String(X) }, 300, 400);
    if (splitRow) {
      const split = document.createElement("div");
      split.setAttribute("data-split-seats", "");
      document.body.appendChild(split);
      split.appendChild(target);
    }
    const paint = vi.fn<growTile.GrowTile["paint"]>(({ t }) => {
      if (t >= 1) return "stale";
      return painted ? "drawn" : "card";
    });
    const startTravel = stubGrowPicture("grow", paint);
    const { complete, to } = await boardLanding(present, { name: "Colossal Dreadmaw", manaValue: 6, grow: false });
    expect(startTravel).toHaveReturnedWith(true);
    await frames(TOUCHDOWN_FRAME);
    expect(paint).toHaveReturnedWith("stale");
    expect(noDustSeen()).toBe(!painted || splitRow);
    const pressing = last(flightRenders())?.children?.find((child) => child.name === "card-flight");
    const intoPress = TOUCHDOWN_FRAME * FRAME_MS - BOARD_LAND_MS;
    const press = intoPress / (painted ? 30 : BOARD_LAND_PRESS_MS / 2);
    expect(pressing?.object.scale.x).toBeCloseTo(to.w * (1 + press * (painted ? 0.04 : 0.012)), 2);
    expect(pressing?.object.scale.y).toBeCloseTo(to.h * (1 - press * (painted ? 0.07 : 0.02)), 2);
    await frames(RELEASE_FRAME - TOUCHDOWN_FRAME - 1);
    expect(complete).not.toHaveBeenCalled();
    expect(noDustSeen()).toBe(!painted || splitRow);
    await frames(1);
    expect(complete).toHaveBeenCalledTimes(1);
    expect(dustSpecks()).toBe(specks || undefined);
    expect(dustClouds()).toBe(specks ? 1 : 0);
  });

  it("raises one dust cloud on the touchdown frame of a resolve-permanent flight, and none when aborted", async () => {
    const { present } = await readyLayer();
    const aborted = await boardLanding(present, { id: X, name: "Llanowar Elves", manaValue: 1 });
    expect(flightRenders().length).toBeGreaterThan(0);
    aborted.abort.abort();
    await frames(RELEASE_FRAME + 1);
    expect(noDustSeen()).toBe(true);

    const landed = await boardLanding(present, { id: Y, name: "Colossal Dreadmaw", manaValue: 6 });
    expect(noDustSeen()).toBe(true);
    await frames(TOUCHDOWN_FRAME - 1);
    expect(noDustSeen()).toBe(true);
    await frames(1);
    expect(dustSpecks()).toBe(150);
    expect(dustClouds()).toBe(1);
    await frames(8);
    expect(dustClouds()).toBe(1);
    expect(hasVisible(last(calls("render")) as RendererCall, "landing-dust")).toBe(true);
    expect(landed.classic).not.toHaveBeenCalled();
    await advance(1000);
    expect(hasVisible(last(calls("render")) as RendererCall, "landing-dust")).toBe(false);
    expect(canvas().style.visibility).toBe("hidden");
  });

  it.each([
    { label: "full-card display", display: "full_card" },
    { label: "an art-crop picture that misses the deadline", wait: true },
    { label: "a return from graveyard", from: "Graveyard" },
    { label: "a return from exile", from: "Exile" },
    { label: "a token", isToken: true, tokenSound: true },
    { label: "a token copy with a non-growing picture", isToken: true, isCardCopy: true, tokenSound: true },
    { label: "a hidden hand with a non-growing arrival face", from: "Hand", hiddenHand: true },
    { label: "a single card without a picture", noImage: true },
  ] as const)(
    "matches main's WebGL landing for $label",
    async (row) => {
      const display = "display" in row ? row.display : "art_crop";
      const { battlefieldCardDisplay } = usePreferencesStore.getState();
      usePreferencesStore.setState({ battlefieldCardDisplay: display });
      try {
        const startTravel = "wait" in row ? stubGrowPicture("wait") : undefined;
        const from = ("from" in row ? row.from : undefined) ?? "Stack";
        const sfx = vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
        audioManager.playSfxForStep([{
          duration: 0,
          event: "tokenSound" in row
            ? { type: "TokenCreated", data: { object_id: X, name: "Soldier", source_id: Y } }
            : { type: "ZoneChanged", data: { object_id: X, from, to: "Battlefield" } },
        }]);
        const { present } = await readyLayer();
        const { complete, classic, to } = await boardLanding(present, {
          ...row, route: { ...RESOLVE, from }, name: "Colossal Dreadmaw", manaValue: 6, grow: false,
        });
        if (startTravel) {
          for (let i = 0; i <= Math.ceil(GROW_READY_MAX_MS / FRAME_MS) && !startTravel.mock.calls.length; i += 1) {
            await frames(1);
          }
          expect(startTravel).toHaveReturnedWith(false);
        }

        const card = () => last(flightRenders())?.children?.find((child) => child.name === "card-flight");
        const sample = 9;
        const t = sample * FRAME_MS / 280;
        await frames(sample);
        expect(card()?.position[0]).toBeCloseTo(60 + (to.x - 70) * t * t * (3 - 2 * t), 2);

        await frames(TOUCHDOWN_FRAME - sample);
        expect(noDustSeen()).toBe(true);
        const pressFrame = TOUCHDOWN_FRAME + 3;
        await frames(pressFrame - TOUCHDOWN_FRAME);
        const press = 1 - Math.abs(2 * (pressFrame * FRAME_MS - 280) / 110 - 1);
        expect(card()?.object.scale.x).toBeCloseTo(to.w * (1 + press * 0.012), 4);
        expect(card()?.object.scale.y).toBeCloseTo(to.h * (1 - press * 0.02), 4);

        await frames(Math.ceil(390 / FRAME_MS) - pressFrame - 1);
        expect(noDustSeen()).toBe(true);
        expect(complete).not.toHaveBeenCalled();
        await frames(1);
        expect(complete).toHaveBeenCalledTimes(1);
        expect(classic).not.toHaveBeenCalled();
        expect(dustSpecks()).toBe(110);
        expect(dustClouds()).toBe(1);
        expect(sfx.mock.calls).toEqual("tokenSound" in row ? [["TokenCreated", 1]] : []);
      } finally {
        usePreferencesStore.setState({ battlefieldCardDisplay });
      }
    },
  );

  it.each([2, 3, 4])("raises one ordinary dust cloud per landing at release for a batch of %i", async (count) => {
    const { present } = await readyLayer();
    const ids = Array.from({ length: count }, (_, index) => X + index);
    const sfx = vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
    audioManager.playSfxForStep(ids.map((id) => ({
      duration: 0,
      event: { type: "ZoneChanged", data: { object_id: id, from: "Hand", to: "Battlefield" } },
    })));
    const name = "Colossal Dreadmaw";
    act(() => {
      useGameStore.setState({
        gameState: buildGameState({
          players: buildPlayers([0, 1]),
          objects: buildObjectMap(...ids.map((id) => gameObjectFactory.withId(id).controlledBy(0).build())),
          derived: { mana_values: Object.fromEntries(ids.map((id) => [id, 6])) },
        }),
      });
    });
    const leaveAtMs = performance.now() + 4 * FRAME_MS;
    const landings = ids.map((id) => {
      const timing: BoardFlightTiming = { leaveAtMs, skipGrow: true };
      const landing = committedBoard(
        spec(id, { ...RESOLVE, from: "Hand" }, { startFace: face(id, name), endFace: face(id, name) }, 0),
        "resolve-permanent",
      );
      return { ...landing, timing };
    });
    commitEngine();
    canvas().getBoundingClientRect = () => new DOMRect(10, 20, 800, 600);
    const fallbacks = landings.map(({ flight, timing }) => present({
      ...flight,
      board: { ...flight.board, timing },
    }));
    await frames(2);
    const loaders = faceLoaders(name);
    expect(loaders.length).toBeGreaterThan(0);
    await act(async () => {
      for (const loader of loaders) fireEvent.load(loader);
    });
    await frames(2);
    const drawnFlights = last(flightRenders())?.children?.filter((child) => child.name === "card-flight" && child.visible);
    expect(drawnFlights).toHaveLength(count);
    for (const { timing } of landings) expect(timing.startedAtMs).toBe(leaveAtMs);

    const cardsInFlight = () => last(flightRenders())?.children?.filter((child) => child.name === "card-flight" && child.visible) ?? [];
    const sample = 9;
    const t = sample * FRAME_MS / 280;
    await frames(sample);
    expect(cardsInFlight().map(({ position }) => position[0])).toEqual(
      landings.map(({ to }) => expect.closeTo(60 + (to.x - 70) * t * t * (3 - 2 * t), 2)),
    );
    const pressFrame = TOUCHDOWN_FRAME + 3;
    await frames(pressFrame - sample);
    const press = 1 - Math.abs(2 * (pressFrame * FRAME_MS - 280) / 110 - 1);
    cardsInFlight().forEach(({ object }, index) => {
      expect(object.scale.x).toBeCloseTo(landings[index]!.to.w * (1 + press * 0.012), 4);
      expect(object.scale.y).toBeCloseTo(landings[index]!.to.h * (1 - press * 0.02), 4);
    });
    await frames(Math.ceil(390 / FRAME_MS) - pressFrame - 1);
    expect(noDustSeen()).toBe(true);
    for (const { complete } of landings) expect(complete).not.toHaveBeenCalled();

    await frames(1);
    for (const { complete } of landings) expect(complete).toHaveBeenCalledTimes(1);
    for (const fallback of fallbacks) expect(fallback).not.toHaveBeenCalled();
    expect(visibleDust(last(calls("render")))).toHaveLength(count);
    expect(dustSpecks()).toBe(count * 110);
    expect(sfx).not.toHaveBeenCalled();

    await frames(1);
    expect(dustClouds()).toBe(count);
  });

  it.each([1, 2])("raises 110 specks per release when %i creatures return from the graveyard", async (count) => {
    const cards = [
      { id: X, name: "Colossal Dreadmaw", manaValue: 6 },
      { id: Y, name: "Centaur Courser", manaValue: 3 },
    ].slice(0, count);
    useGameStore.setState({
      gameState: buildGameState({
        players: buildPlayers([0, 1]),
        objects: buildObjectMap(...cards.map(({ id, name }) => gameObjectFactory.withId(id).named(name).controlledBy(0).build())),
        derived: { mana_values: Object.fromEntries(cards.map(({ id, manaValue }) => [id, manaValue])) },
      }),
    });
    const { present } = await readyLayer();
    const route: CardFlightRoute = { from: "Graveyard", to: "Battlefield", ownerId: 0 };
    const fallbacks = cards.map(({ id, name }, index) => {
      anchor({ "data-zone-fan-card": "Graveyard", "data-object-id": String(id) }, 40 + index * 80, 600);
      addFace(anchor({ "data-permanent-card": String(id) }, 300 + index * 80, 400));
      return present(spec(id, route, { startFace: face(id, name), endFace: face(id, name) }));
    });
    commitEngine();
    await frames(1);
    await act(async () => {
      for (const { name } of cards) {
        const loaders = faceLoaders(name);
        expect(loaders.length).toBeGreaterThan(0);
        for (const loader of loaders) fireEvent.load(loader);
      }
    });
    await advance(RESOLVE_FLIGHT_MS + 3 * FRAME_MS);
    expect(cards.every(({ id }) => veiled(id))).toBe(true);

    for (let i = 0; i < 20 && cards.every(({ id }) => veiled(id)); i += 1) {
      expect(noDustSeen()).toBe(true);
      await frames(1);
    }
    for (const { id } of cards) expect(veiled(id)).toBe(false);
    for (const fallback of fallbacks) expect(fallback).not.toHaveBeenCalled();
    expect(visibleDust(last(calls("render"))).map(({ object }) =>
      (object as Points).geometry.getAttribute("position").count,
    )).toEqual(cards.map(() => 110));
    expect(dustClouds()).toBe(count);
  });

  it.each([
    [3, 70, "Centaur Courser"],
    [4, 110, "Hill Giant"],
    [5, 110, "Serra Angel"],
    [6, 150, "Colossal Dreadmaw"],
  ] as const)("raises %i mana value's %i specks (%s) on the touchdown frame, not before", async (manaValue, specks, name) => {
    const { present } = await readyLayer();
    await boardLanding(present, { id: X, name, manaValue });
    await frames(TOUCHDOWN_FRAME - 1);
    expect(noDustSeen()).toBe(true);
    await frames(1);
    expect(dustSpecks()).toBe(specks);
    expect(dustClouds()).toBe(1);
  });

  it("places a resolve-permanent landing's dust at the footprint of the touchdown frame when the target moves after the last travel frame", async () => {
    // A committed board flight captures a pose at touchdown; if the target
    // moved after the last travel frame, dust must start under the new one.
    const { present } = await readyLayer();
    const landed = await boardLanding(present, {
      id: X, name: "Colossal Dreadmaw", manaValue: 6,
      destination: { x: 270, y: 360, w: 98, h: 63, angleDeg: 90 },
    });
    await frames(TOUCHDOWN_FRAME - 1);
    expect(noDustSeen()).toBe(true);

    // Move the destination between the last travel frame and touchdown.
    landed.to.x = 520;
    landed.to.y = 180;
    await frames(1);

    expect(noDustSeen()).toBe(false);
    const footprint = dustFootprint();
    // Canvas origin is (10, 20): the new local footprint is (510, 160) CSS y.
    expect(Math.abs(footprint.x - 510)).toBeLessThan(35);
    expect(Math.abs(footprint.y - 160)).toBeLessThan(35);
    expect(Math.hypot(footprint.x - 260, footprint.y - 340)).toBeGreaterThan(100);
    // A 98 × 63 target turned 90°: its dust outline spans 63 across and 98 down.
    expect(footprint.width).toBeGreaterThan(56);
    expect(footprint.width).toBeLessThanOrEqual(63.01);
    expect(footprint.height).toBeGreaterThan(88);
    expect(footprint.height).toBeLessThanOrEqual(98.01);
    const card = last(flightRenders())?.children?.find((child) => child.name === "card-flight");
    expect(card?.position[0]).toBeCloseTo(510, 1);
    expect(-(card?.position[1] ?? NaN)).toBeCloseTo(160, 1);
  });

  it.each(ARRIVALS)(
    "gives a $kind arrival on a 4:3 art-crop tile ordinary dust on the first unveiled frame",
    async (arrival) => {
      const split = document.createElement("div");
      split.setAttribute("data-split-seats", "");
      document.body.appendChild(split);
      split.appendChild(anchor({ "data-play-surface": "0" }, 50, 100));
      split.appendChild(anchor({ "data-play-surface": "2" }, 150, 100));
      const ownArea = anchor({ "data-play-surface": "1" }, 50, 400);
      document.body.appendChild(ownArea);
      // The default battlefield display is a 4:3 art-crop tile, not a card slot.
      const tile = anchor({ "data-permanent-card": String(X) }, 300, 400);
      stubBox(tile, 120, 90);
      tile.getBoundingClientRect = () => new DOMRect(300, 400, 120, 90);
      addFace(tile);
      ownArea.appendChild(tile);
      const { present } = await readyLayer();

      const { classic } = await presentArrival(present, arrival);
      expect(classic).not.toHaveBeenCalled();
      let waited = 0;
      while (veiled(X) && waited < 80) {
        expect(noDustSeen()).toBe(true);
        await frames(1);
        waited += 1;
      }
      expect(veiled(X)).toBe(false);
      expect(classic).not.toHaveBeenCalled();
      // The first unveiled frame raises exactly one ordinary cloud.
      expect(dustRenders().length).toBeGreaterThan(0);
      expect(dustSpecks()).toBe(110);
      expect(dustClouds()).toBe(1);
      const footprint = dustFootprint();
      expect(Math.abs(footprint.x - 360)).toBeLessThan(35);
      expect(Math.abs(footprint.y - 445)).toBeLessThan(35);
      // The card visibly lands on the art-crop tile and stays drawn while it fades.
      const landed = last(calls("render"))?.children?.find((child) => child.name === "card-flight" && child.visible);
      expect(landed?.position[0]).toBeCloseTo(360, 1);
      expect(-(landed?.position[1] ?? NaN)).toBeCloseTo(445, 1);
      await frames(1);
      const fading = last(calls("render"))?.children?.find((child) => child.name === "card-flight" && child.visible);
      expect(fading?.position[0]).toBeCloseTo(360, 1);
      expect(-(fading?.position[1] ?? NaN)).toBeCloseTo(445, 1);
      expect(dustClouds()).toBe(1);
    },
  );

  it("presses an art-crop resolve-permanent tile at the tile's size and place, then completes once", async () => {
    const { present } = await readyLayer();
    // Serra Angel — {3}{W}{W}; the default display is a 4:3 art-crop tile.
    const destination: CardPose = { x: 360, y: 445, w: 120, h: 90, angleDeg: 0 };
    const { complete } = await boardLanding(present, {
      id: X, name: "Serra Angel", manaValue: 5, destination,
    });
    const flightChild = () => last(flightRenders())?.children?.find((child) => child.name === "card-flight");
    expect(flightChild()?.position).toEqual([60, -120, 0]);

    await frames(TOUCHDOWN_FRAME - 1);
    expect(noDustSeen()).toBe(true);
    await frames(1);
    // Touchdown is under the tile, with its 110 specks.
    expect(dustSpecks()).toBe(110);
    expect(flightChild()?.position).toEqual([350, -425, 0]);
    expect(Math.abs(dustFootprint().x - 350)).toBeLessThan(35);
    expect(Math.abs(dustFootprint().y - 425)).toBeLessThan(35);

    // 24 ms into the 110 ms press: 0.8 of the way to the medium card's press.
    await frames(1);
    const pressing = flightChild();
    expect(pressing?.position).toEqual([350, -425, 0]);
    expect(pressing?.object.scale.x).toBeCloseTo(120 * (1 + 0.8 * (1.03 - 1)), 2);
    expect(pressing?.object.scale.y).toBeCloseTo(90 * (1 + 0.8 * (0.95 - 1)), 2);
    expect(complete).not.toHaveBeenCalled();

    await frames(RELEASE_FRAME - 1 - TOUCHDOWN_FRAME - 1);
    expect(complete).not.toHaveBeenCalled();
    await frames(1);
    expect(complete).toHaveBeenCalledTimes(1);
    expect(dustClouds()).toBe(1);
  });

  it("raises no dust when a resolve-permanent lands in a split opponent row", async () => {
    const split = document.createElement("div");
    split.setAttribute("data-split-seats", "");
    document.body.appendChild(split);
    const pane = anchor({ "data-play-surface": "2" }, 50, 100);
    split.appendChild(pane);
    pane.appendChild(anchor({ "data-permanent-card": String(X) }, 50, 100));
    document.body.appendChild(anchor({ "data-play-surface": "1" }, 50, 400));
    const { present } = await readyLayer();

    const { complete, classic } = await boardLanding(present, { id: X, name: "Colossal Dreadmaw", manaValue: 6, controller: 2, players: [0, 1, 2] });
    expect(flightRenders().length).toBeGreaterThan(0);
    await frames(RELEASE_FRAME - 1);
    const arrived = last(flightRenders())?.children?.find((child) => child.name === "card-flight");
    expect(arrived?.position).toEqual([260, -340, 0]);
    expect(complete).not.toHaveBeenCalled();
    await frames(1);
    expect(complete).toHaveBeenCalledTimes(1);
    expect(classic).not.toHaveBeenCalled();
    expect(noDustSeen()).toBe(true);
  });

  it("visibly lands a board flight at reduced tier with no dust", async () => {
    const { present } = await readyLayer({ tier: "reduced" });
    const { complete, classic } = await boardLanding(present, { id: X, name: "Colossal Dreadmaw", manaValue: 6 });
    expect(flightRenders().length).toBeGreaterThan(0);
    await frames(RELEASE_FRAME - 1);
    const arrived = last(flightRenders())?.children?.find((child) => child.name === "card-flight");
    expect(arrived?.position).toEqual([260, -340, 0]);
    expect(complete).not.toHaveBeenCalled();
    await frames(1);
    expect(complete).toHaveBeenCalledTimes(1);
    expect(classic).not.toHaveBeenCalled();
    await frames(8);
    expect(noDustSeen()).toBe(true);
  });

  it("raises seat 1's own permanent dust on touchdown in a 3-player split board", async () => {
    const split = document.createElement("div");
    split.setAttribute("data-split-seats", "");
    document.body.appendChild(split);
    split.appendChild(anchor({ "data-play-surface": "0" }, 50, 100));
    split.appendChild(anchor({ "data-play-surface": "2" }, 150, 100));
    const ownArea = anchor({ "data-play-surface": "1" }, 50, 400);
    document.body.appendChild(ownArea);
    ownArea.appendChild(anchor({ "data-permanent-card": String(X) }, 50, 400));
    const { present } = await readyLayer();

    await boardLanding(present, { id: X, name: "Colossal Dreadmaw", manaValue: 6, controller: 1, players: [0, 1, 2] });
    await frames(TOUCHDOWN_FRAME - 1);
    expect(noDustSeen()).toBe(true);
    await frames(1);
    expect(dustSpecks()).toBe(150);
  });

  async function presentArrival(present: Present, { kind, route, name, manaValue }: Arrival, controller = 1) {
    seedTable(X, { manaValue, controller, players: [0, 1, 2], isToken: kind === "token" });
    if (kind === "library") anchor({ "data-library-pile": "0" }, 40, 700);
    else if (kind === "token") anchor({ "data-stack-entry": String(Y) }, 700, 200);
    else anchor({ "data-exile-pile": "0" }, 40, 700);
    const token = kind === "token";
    const faces = kind === "library"
      ? { startFace: null, endFace: face(X, name) }
      : { startFace: face(X, name, token), endFace: face(X, name, token) };
    const arrival: CardFlightSpec = {
      ...spec(X, route, faces),
      ...(kind === "token" && { sourceId: Y }),
    };
    commitEngine();
    const classic = present(arrival);
    await frames(1);
    const loader = faceLoader(name);
    if (!loader) throw new Error("no arrival face loader");
    await act(async () => { fireEvent.load(loader); });
    await frames(1);
    return { classic };
  }

  it.each(ARRIVALS)(
    "gives a $kind arrival on the viewer's own board ordinary dust at release",
    async (arrival) => {
      const split = document.createElement("div");
      split.setAttribute("data-split-seats", "");
      document.body.appendChild(split);
      split.appendChild(anchor({ "data-play-surface": "0" }, 50, 100));
      split.appendChild(anchor({ "data-play-surface": "2" }, 150, 100));
      const ownArea = anchor({ "data-play-surface": "1" }, 50, 400);
      document.body.appendChild(ownArea);
      ownArea.appendChild(anchor({ "data-permanent-card": String(X) }, 300, 400));
      const { present } = await readyLayer();

      const { classic } = await presentArrival(present, arrival);
      // Still squashing in its settle under the veil: dust waits for the release.
      await advance(RESOLVE_FLIGHT_MS + 3 * FRAME_MS);
      expect(veiled(X)).toBe(true);
      expect(noDustSeen()).toBe(true);

      // Frame by frame to the release, which drops the veil: the dust is raised in that frame.
      for (let i = 0; i < 20 && veiled(X); i += 1) {
        expect(noDustSeen()).toBe(true);
        await frames(1);
      }
      expect(veiled(X)).toBe(false);
      expect(classic).not.toHaveBeenCalled();
      expect(dustSpecks()).toBe(110);
      expect(dustClouds()).toBe(1);
    },
  );

  it.each(ARRIVALS)(
    "raises ordinary dust at release for a $kind arrival in a split opponent row",
    async (arrival) => {
      const split = document.createElement("div");
      split.setAttribute("data-split-seats", "");
      document.body.appendChild(split);
      const pane = anchor({ "data-play-surface": "2" }, 50, 100);
      split.appendChild(pane);
      pane.appendChild(anchor({ "data-permanent-card": String(X) }, 300, 400));
      document.body.appendChild(anchor({ "data-play-surface": "1" }, 50, 400));
      const warmUp = vi.spyOn(SCENE_EFFECT_KINDS[0], "warmUp");
      const { present } = await readyLayer();
      const scene = warmUp.mock.calls[0]?.[0] as unknown as CardVfxScene;
      const releases: string[] = [];
      const start = scene.startCardFlight.bind(scene);
      vi.spyOn(scene, "startCardFlight").mockImplementation((request) => {
        const onRelease = request.onRelease;
        request.onRelease = (reason) => {
          releases.push(reason);
          onRelease(reason);
        };
        return start(request);
      });

      const { classic } = await presentArrival(present, arrival, 2);
      expect(veiled(X)).toBe(true);
      expect(flightRenders().length).toBeGreaterThan(0);
      // The flight reaches its destination and squashes through the settle
      // under the veil; only the settle's end releases it, with a land.
      await advance(RESOLVE_FLIGHT_MS + 3 * FRAME_MS);
      expect(veiled(X)).toBe(true);
      expect(unveilSpy).not.toHaveBeenCalled();
      expect(releases).toEqual([]);

      await advance(SETTLE_MS + 5 * FRAME_MS);
      expect(releases).toEqual(["land"]);
      expect(unveilSpy).toHaveBeenCalledWith(X);
      expect(veiled(X)).toBe(false);
      expect(classic).not.toHaveBeenCalled();
      // An abandoned flight unveils too, but fades where it stopped: this one reached the pane's card.
      const arrived = last(flightRenders())?.children?.find((child) => child.name === "card-flight");
      expect(arrived?.position[0]).toBeCloseTo(331.5, 1);
      expect(arrived?.position[1]).toBeCloseTo(-444, 1);
      expect(dustSpecks()).toBe(110);
      expect(dustClouds()).toBe(1);
    },
  );
});

describe("CardVfxLayer tiers", () => {
  function pointer(coarse: boolean) {
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: query === "(pointer: coarse)" && coarse,
      media: query,
      addEventListener: () => {},
      removeEventListener: () => {},
    }));
  }

  it.each([
    [false, "full", PIXEL_RATIO_CAP.fine],
    [true, "full", PIXEL_RATIO_CAP.coarse],
    [false, "reduced", PIXEL_RATIO_CAP.reduced],
    [true, "reduced", PIXEL_RATIO_CAP.reduced],
  ] as const)("V3-10a: coarse pointer %s at tier %s caps the pixel ratio at %s", async (coarse, tier, cap) => {
    vi.stubGlobal("devicePixelRatio", 3);
    pointer(coarse);

    await readyLayer({ tier });

    expect(last(calls("setPixelRatio"))?.arg).toBe(cap);
    expect(PIXEL_RATIO_CAP.coarse).toBeLessThan(PIXEL_RATIO_CAP.fine);
  });

  it("V3-10a: a tier change re-applies the cap on the same renderer", async () => {
    vi.stubGlobal("devicePixelRatio", 3);
    pointer(false);
    const { ref, rerender } = await readyLayer({ tier: "full" });
    expect(last(calls("setPixelRatio"))?.arg).toBe(PIXEL_RATIO_CAP.fine);

    rerender(<CardVfxLayer ref={ref} tier="reduced" />);

    expect(last(calls("setPixelRatio"))?.arg).toBe(PIXEL_RATIO_CAP.reduced);
    expect(gl.constructed).toBe(1);
  });

  it.each([
    ["full", true],
    ["reduced", false],
  ] as const)("V3-10b: a flight at tier %s has a shadow: %s", async (tier, shadowed) => {
    const { present } = await readyLayer({ tier });
    handCard(X);
    present(spec(X, CAST));
    await frames(1);

    const [first] = flightRenders();
    expect(first).toBeDefined();
    expect(hasVisible(first, "card-shadow")).toBe(shadowed);
  });
});

describe("CardVfxLayer shatter", () => {
  const SHATTER_MS = (SHATTER_CRACK_S + SHATTER_FALL_S) * 1000 + 5 * FRAME_MS + 100;
  const shatter = (objectId: number, cardFace: AnimationImageSnapshot | null = face(objectId)): CardShatterSpec => ({
    kind: "shatter", destroyerId: null,
    objectId,
    face: cardFace,
    pace: 1,
    owningStepMs: 500,
    snapshotSeq: queuedSeq(),
    sweep: null,
  });
  const shatterRenders = () => calls("render").filter((call) => hasVisible(call, "card-shatter"));
  const commit = () =>
    act(() => {
      useGameStore.setState((state) => ({
        engineCommitEpoch: state.engineCommitEpoch + 1,
        lastCommittedSeq: state.lastCommittedSeq + 1,
      }));
    });

  async function loadFace() {
    const loader = faceLoader();
    expect(loader).not.toBeNull();
    await act(async () => {
      if (loader) fireEvent.load(loader);
    });
  }

  it("V8-1: a destroyed permanent breaks where it lies, veiled until it has shattered and the commit has landed", async () => {
    const { present } = await readyLayer();
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 400));

    const classic = present(shatter(X));
    // Still on the board while its face loads.
    expect(veiled(X)).toBe(false);
    await loadFace();

    expect(classic).not.toHaveBeenCalled();
    expect(veiled(X)).toBe(true);
    const surfaceUpload = last(calls("initTexture"));
    expect((surfaceUpload?.arg as Texture).image).toBeInstanceOf(HTMLCanvasElement);
    await frames(2);
    expect(shatterRenders().length).toBeGreaterThan(0);
    const group = shatterRenders()[0].children?.find((child) => child.name === "card-shatter");
    expect(group?.position.slice(0, 2)).toEqual([300 + CARD_W / 2, -(400 + CARD_H / 2)]);

    // The shatter ends before the commit: the board card stays hidden.
    await advance(SHATTER_MS);
    expect(hasVisible(last(calls("render")) as RendererCall, "card-shatter")).toBe(false);
    expect(veiled(X)).toBe(true);
    commit();
    expect(veiled(X)).toBe(false);
  });

  it("V8-1: a commit before the shatter ends releases the veil when it ends", async () => {
    const { present } = await readyLayer();
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 400));
    present(shatter(X));
    await loadFace();
    commit();
    await frames(2);
    expect(veiled(X)).toBe(true);

    await advance(SHATTER_MS);
    expect(veiled(X)).toBe(false);
  });

  it("V8-2: no permanent, no face shown, or a face that fails to load presents Classic and veils nothing", async () => {
    const { present } = await readyLayer();

    expect(present(shatter(X))).toHaveBeenCalledTimes(1);
    const permanent = anchor({ "data-permanent-card": String(X) }, 300, 400);
    // A permanent still loading its face has nothing to break.
    expect(present(shatter(X))).toHaveBeenCalledTimes(1);
    addFace(permanent);
    expect(present(shatter(X, null))).toHaveBeenCalledTimes(1);

    const late = present(shatter(X));
    expect(late).not.toHaveBeenCalled();
    await advance(CARD_FLIGHT_FACE_READY_MAX_MS);
    expect(late).toHaveBeenCalledTimes(1);
    expect(veiled(X)).toBe(false);
    expect(shatterRenders()).toHaveLength(0);
  });

  it("V8-11: in art-crop mode a card loads its art crop and a token its full image, as the board shows them", async () => {
    usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop" });
    const { present } = await readyLayer();
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 400));
    addFace(anchor({ "data-permanent-card": String(Y) }, 500, 400));
    const sizes = () => vi.mocked(useCardImage).mock.calls.map(([name, options]) => [name, options?.size]);

    present(shatter(X));
    present(shatter(Y, { ...face(Y, "Soldier"), isToken: true }));

    expect(sizes()).toEqual(expect.arrayContaining([["Llanowar Elves", "art_crop"], ["Soldier", "normal"]]));
  });

  it("V11-8: a covered event waits on a board effect loading its face: dropped if it starts, Classic if it falls back", async () => {
    const { present } = await readyLayer();
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 400));
    present(shatter(X));
    const dropped = present({ kind: "covered", objectId: X });
    await loadFace();
    expect(dropped).not.toHaveBeenCalled();

    addFace(anchor({ "data-permanent-card": String(Y) }, 500, 400));
    const failed = present(shatter(Y));
    const waiting = present({ kind: "covered", objectId: Y });
    await advance(CARD_FLIGHT_FACE_READY_MAX_MS + 10);
    expect(failed).toHaveBeenCalledTimes(1);
    expect(waiting).toHaveBeenCalledTimes(1);
  });

  it("V8-3: unmounting mid-shatter releases the veil", async () => {
    const { present, unmount } = await readyLayer();
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 400));
    present(shatter(X));
    await loadFace();
    expect(veiled(X)).toBe(true);

    unmount();
    expect(veiled(X)).toBe(false);
  });
});

describe("CardVfxLayer exile dissolve", () => {
  const dissolve = (objectId: number, holderId: number | null = null): ExileDissolveSpec => ({
    kind: "dissolve",
    look: "exile",
    objectId,
    face: face(objectId),
    holderId,
    pace: 1,
    owningStepMs: 500,
    snapshotSeq: queuedSeq(),
  });

  async function loadFace(cardName = "Llanowar Elves") {
    const loader = faceLoader(cardName);
    expect(loader).not.toBeNull();
    await act(async () => {
      if (loader) fireEvent.load(loader);
    });
  }

  it("V9-6: a held card shows as its ghost once its flakes arrive and the commit lands", async () => {
    const { present } = await readyLayer();
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 400));
    anchor({ "data-permanent-card": "3" }, 500, 400);

    const classic = present(dissolve(X, 3));
    await loadFace();
    expect(classic).not.toHaveBeenCalled();
    expect(veiled(X)).toBe(true);
    await frames(2);
    expect(calls("render").some((call) => hasVisible(call, "exile-dissolve"))).toBe(true);

    anchor({ "data-exile-ghost": String(X) }, 510, 420);
    act(() => {
      useGameStore.setState((state) => ({
        engineCommitEpoch: state.engineCommitEpoch + 1,
        lastCommittedSeq: state.lastCommittedSeq + 1,
      }));
    });
    await advance((DISSOLVE_LIFT_S + DISSOLVE_CROSS_S + DISSOLVE_TRAVEL_S * 0.85) * 1000 + 5 * FRAME_MS);
    expect(veiled(X)).toBe(false);
  });

  it("V9-6: a quiet held exile dissolve hides its holder's Exile ghost until its flakes arrive", async () => {
    const { present } = await readyLayer();
    canvas().getBoundingClientRect = () => new DOMRect(0, 0, 1024, 768);
    const old = anchor({ "data-permanent-card": String(X), "data-object-incarnation": "4" }, 300, 400);
    addFace(old);
    // Oblivion Ring holds the exiled Grizzly Bears under its own permanent.
    anchor({ "data-permanent-card": "3" }, 500, 400);
    const creature = gameObjectFactory.withId(X).named("Grizzly Bears").creature(2, 2);
    const before = creature.onBattlefield().params({ incarnation: 4, display_visible_to_viewer: true }).build();
    const after: GameObject = { ...before, zone: "Exile" };
    const exile = { type: "ZoneChanged", data: { object_id: X, from: "Battlefield", to: "Exile" } } as const;
    const unheld = buildGameState({ objects: buildObjectMap(after) });
    const removal = cardVfxSpecFor(exile, {
      pre: buildGameState({ objects: buildObjectMap(before) }),
      post: { ...unheld, derived: { ...unheld.derived, linked_exile_ids: { "3": [X] } } },
      stepEvents: [exile],
      pace: 1, owningStepMs: 500, snapshotSeq: queuedSeq(),
    });
    expect(removal).toMatchObject({ kind: "dissolve", holderId: 3, removal: { departingSurface: "Battlefield" } });

    const classic = present(removal!);
    await loadFace("Grizzly Bears");
    expect(classic).not.toHaveBeenCalled();
    expect(veiled(X)).toBe(true);
    await frames(2);

    // The commit retires the old permanent and mounts the ghost under its holder while the dissolve continues.
    commitEngine();
    old.remove();
    anchor({ "data-exile-ghost": String(X) }, 510, 420);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Exile")).toBe(true);

    // Past half the flakes' travel, still before GHOST_ARRIVAL.
    await advance((DISSOLVE_LIFT_S + DISSOLVE_CROSS_S + DISSOLVE_TRAVEL_S * 0.5) * 1000);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Exile")).toBe(true);

    await advance(DISSOLVE_TRAVEL_S * 0.5 * 1000 + 4 * FRAME_MS);
    expect(veiled(X)).toBe(false);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Exile")).toBe(false);
  });

  it("V9-6: a permanent with no face on the board presents Classic", async () => {
    const { present } = await readyLayer();
    anchor({ "data-permanent-card": String(X) }, 300, 400);
    expect(present(dissolve(X))).toHaveBeenCalledTimes(1);
    expect(veiled(X)).toBe(false);
  });

  it("V9-8: a flight that takes over a dissolving card keeps the veil past the dissolve's end and the commit", async () => {
    const { present } = await readyLayer();
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 400));
    present(dissolve(X));
    await loadFace();
    expect(veiled(X)).toBe(true);

    // A back-only flight to a hand with no card of X's: it holds until the commit.
    const classic = present(spec(X, { from: "Battlefield", to: "Hand", ownerId: 1 }));
    // With no holder, the dissolve arrives as it ends.
    await advance((DISSOLVE_LIFT_S + DISSOLVE_CROSS_S + DISSOLVE_TRAVEL_S * 1.3) * 1000 + 5 * FRAME_MS);
    commitEngine();

    expect(classic).not.toHaveBeenCalled();
    expect(veiled(X)).toBe(true);
    expect(unveilSpy).not.toHaveBeenCalled();
  });

  it.each(["blink", "later return"] as const)(
    "does not keep a successor permanent veiled after a %s",
    async (kind) => {
      const { present } = await readyLayer();
      canvas().getBoundingClientRect = () => new DOMRect(0, 0, 1024, 768);
      const old = anchor({ "data-permanent-card": String(X), "data-object-incarnation": "4" }, 300, 400);
      addFace(old);
      const creature = gameObjectFactory.withId(X).named("Llanowar Elves").creature(1, 1);
      const before = creature.onBattlefield().params({ incarnation: 4, display_visible_to_viewer: true }).build();
      const after: GameObject = { ...before, incarnation: 6, zone: kind === "blink" ? "Battlefield" : "Exile" };
      const exile = { type: "ZoneChanged", data: { object_id: X, from: "Battlefield", to: "Exile" } } as const;
      const removal = cardVfxSpecFor(exile, {
        pre: buildGameState({ objects: buildObjectMap(before) }),
        post: buildGameState({ objects: buildObjectMap(after) }),
        stepEvents: [exile],
        pace: 1, owningStepMs: 500, snapshotSeq: queuedSeq(),
      });

      const classic = present(removal!);
      await loadFace();
      await advance((DISSOLVE_LIFT_S + DISSOLVE_CROSS_S + DISSOLVE_TRAVEL_S * 1.3) * 1000 + 5 * FRAME_MS);
      expect(classic).not.toHaveBeenCalled();
      expect(veiled(X)).toBe(true);
      const returnCard = () => anchor({ "data-permanent-card": String(X), "data-object-incarnation": "6" }, 400, 400);
      if (kind === "blink") {
        returnCard(); // The exiting old node is still mounted.
        commitEngine();
      } else {
        commitEngine();
        expect(veiled(X)).toBe(true);
        returnCard();
        old.remove();
        await frames(1);
      }
      expect(veiled(X)).toBe(false);
    },
  );

  it("releases a quiet dissolve's veil when a later commit returns the card before it arrives", async () => {
    const warmUp = vi.spyOn(SCENE_EFFECT_KINDS[0], "warmUp");
    const { present } = await readyLayer();
    const scene = warmUp.mock.calls[0]?.[0] as unknown as CardVfxScene | undefined;
    if (!scene) throw new Error("no scene");
    let dissolve: Parameters<CardVfxScene["startDissolve"]>[0] | undefined;
    const startDissolve = scene.startDissolve.bind(scene);
    vi.spyOn(scene, "startDissolve").mockImplementation((request) => {
      dissolve = request;
      startDissolve(request);
    });

    canvas().getBoundingClientRect = () => new DOMRect(0, 0, 1024, 768);
    const old = anchor({ "data-permanent-card": String(X), "data-object-incarnation": "4" }, 300, 400);
    addFace(old);
    const creature = gameObjectFactory.withId(X).named("Grizzly Bears").creature(2, 2);
    const before = creature.onBattlefield().params({ incarnation: 4, display_visible_to_viewer: true }).build();
    const after: GameObject = { ...before, zone: "Exile" };
    const exile = { type: "ZoneChanged", data: { object_id: X, from: "Battlefield", to: "Exile" } } as const;
    const seq = queuedSeq();
    const removal = cardVfxSpecFor(exile, {
      pre: buildGameState({ objects: buildObjectMap(before) }),
      post: buildGameState({ objects: buildObjectMap(after) }),
      stepEvents: [exile],
      pace: 1, owningStepMs: 500, snapshotSeq: seq,
    });
    expect(removal).toMatchObject({
      kind: "dissolve",
      removal: { departingSurface: "Battlefield", departingIncarnation: 4 },
    });

    const classic = present(removal!);
    await loadFace("Grizzly Bears");
    await frames(2);
    expect(classic).not.toHaveBeenCalled();
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Battlefield")).toBe(true);
    expect(dissolve?.cancelled?.()).toBe(false);

    // The departure's own commit leaves the dissolve running.
    commitEngine();
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Battlefield")).toBe(true);
    expect(dissolve?.cancelled?.()).toBe(false);

    // A later board update returns the card with a new incarnation while the
    // dissolve is still playing, before onArrive.
    const returned: GameObject = { ...before, incarnation: 6, zone: "Battlefield" };
    act(() => {
      useGameStore.setState((state) => ({
        gameState: buildGameState({ objects: buildObjectMap(returned) }),
        engineCommitEpoch: state.engineCommitEpoch + 1,
        lastCommittedSeq: state.lastCommittedSeq + 1,
      }));
    });
    expect(useGameStore.getState().lastCommittedSeq).toBe(seq + 1);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Battlefield")).toBe(false);
    expect(dissolve?.cancelled?.()).toBe(true);
  });

  it("releases a quiet dissolve's veil when a later commit returns the card while its face loads", async () => {
    const warmUp = vi.spyOn(SCENE_EFFECT_KINDS[0], "warmUp");
    const { present } = await readyLayer();
    const scene = warmUp.mock.calls[0]?.[0] as unknown as CardVfxScene | undefined;
    if (!scene) throw new Error("no scene");
    let dissolve: Parameters<CardVfxScene["startDissolve"]>[0] | undefined;
    const startDissolve = scene.startDissolve.bind(scene);
    vi.spyOn(scene, "startDissolve").mockImplementation((request) => {
      dissolve = request;
      startDissolve(request);
    });

    canvas().getBoundingClientRect = () => new DOMRect(0, 0, 1024, 768);
    addFace(anchor({ "data-permanent-card": String(X), "data-object-incarnation": "4" }, 300, 400));
    const creature = gameObjectFactory.withId(X).named("Grizzly Bears").creature(2, 2);
    const before = creature.onBattlefield().params({ incarnation: 4, display_visible_to_viewer: true }).build();
    const after: GameObject = { ...before, zone: "Exile" };
    const exile = { type: "ZoneChanged", data: { object_id: X, from: "Battlefield", to: "Exile" } } as const;
    const seq = queuedSeq();
    const removal = cardVfxSpecFor(exile, {
      pre: buildGameState({ objects: buildObjectMap(before) }),
      post: buildGameState({ objects: buildObjectMap(after) }),
      stepEvents: [exile],
      pace: 1, owningStepMs: 500, snapshotSeq: seq,
    });

    const classic = present(removal!);
    // The departure and a later return commit both land while the face loads.
    commitEngine();
    const returned: GameObject = { ...before, incarnation: 6, zone: "Battlefield" };
    act(() => {
      useGameStore.setState((state) => ({
        gameState: buildGameState({ objects: buildObjectMap(returned) }),
        engineCommitEpoch: state.engineCommitEpoch + 1,
        lastCommittedSeq: state.lastCommittedSeq + 1,
      }));
    });
    expect(useGameStore.getState().lastCommittedSeq).toBe(seq + 1);

    await loadFace("Grizzly Bears");
    expect(classic).not.toHaveBeenCalled();
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Battlefield")).toBe(false);
    expect(dissolve?.cancelled?.()).toBe(true);
  });

  it("stops a held quiet dissolve and releases its veil when speed turns zero mid-play", async () => {
    const warmUp = vi.spyOn(SCENE_EFFECT_KINDS[0], "warmUp");
    const { present } = await readyLayer();
    const scene = warmUp.mock.calls[0]?.[0] as unknown as CardVfxScene | undefined;
    if (!scene) throw new Error("no scene");
    let dissolve: Parameters<CardVfxScene["startDissolve"]>[0] | undefined;
    const startDissolve = scene.startDissolve.bind(scene);
    vi.spyOn(scene, "startDissolve").mockImplementation((request) => {
      dissolve = request;
      startDissolve(request);
    });

    canvas().getBoundingClientRect = () => new DOMRect(0, 0, 1024, 768);
    const old = anchor({ "data-permanent-card": String(X), "data-object-incarnation": "4" }, 300, 400);
    addFace(old);
    anchor({ "data-permanent-card": "3" }, 500, 400);
    const creature = gameObjectFactory.withId(X).named("Grizzly Bears").creature(2, 2);
    const before = creature.onBattlefield().params({ incarnation: 4, display_visible_to_viewer: true }).build();
    const after: GameObject = { ...before, zone: "Exile" };
    const exile = { type: "ZoneChanged", data: { object_id: X, from: "Battlefield", to: "Exile" } } as const;
    const unheld = buildGameState({ objects: buildObjectMap(after) });
    const onQuietRemovalLanded = vi.fn();
    const removal = cardVfxSpecFor(exile, {
      pre: buildGameState({ objects: buildObjectMap(before) }),
      post: { ...unheld, derived: { ...unheld.derived, linked_exile_ids: { "3": [X] } } },
      stepEvents: [exile],
      pace: 1, owningStepMs: 500, snapshotSeq: queuedSeq(),
      onQuietRemovalLanded,
    });
    expect(removal).toMatchObject({ kind: "dissolve", holderId: 3 });
    expect((removal as ExileDissolveSpec).removal?.onLanded).toBe(onQuietRemovalLanded);

    const classic = present(removal!);
    await loadFace("Grizzly Bears");
    expect(classic).not.toHaveBeenCalled();
    expect(veiled(X)).toBe(true);
    await frames(2);
    expect(dissolve?.cancelled?.()).toBe(false);

    const previous = usePreferencesStore.getState().animationSpeedMultiplier;
    try {
      usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
      await frames(1);
      expect(dissolve?.cancelled?.()).toBe(true);
      expect(veiled(X)).toBe(false);
      expect(onQuietRemovalLanded).toHaveBeenCalledTimes(1);
    } finally {
      usePreferencesStore.setState({ animationSpeedMultiplier: previous });
    }
  });

  it.each(["face loads", "deadline passes"] as const)(
    "settles Final Judgment's quiet dissolve immediately when speed turns zero while its face is pending (%s)",
    async (outcome) => {
      const warmUp = vi.spyOn(SCENE_EFFECT_KINDS[0], "warmUp");
      const { present } = await readyLayer();
      const scene = warmUp.mock.calls[0]?.[0] as unknown as CardVfxScene | undefined;
      if (!scene) throw new Error("no scene");
      const startDissolve = vi.spyOn(scene, "startDissolve");

      canvas().getBoundingClientRect = () => new DOMRect(0, 0, 1024, 768);
      const old = anchor({ "data-permanent-card": String(X), "data-object-incarnation": "4" }, 300, 400);
      addFace(old);
      const elves = gameObjectFactory.withId(X).named("Llanowar Elves").creature(1, 1);
      const before = elves.onBattlefield().params({ incarnation: 4, display_visible_to_viewer: true }).build();
      const after: GameObject = { ...before, zone: "Exile" };
      const exile = { type: "ZoneChanged", data: { object_id: X, from: "Battlefield", to: "Exile" } } as const;
      const onQuietRemovalLanded = vi.fn();
      const removal = cardVfxSpecFor(exile, {
        pre: buildGameState({ objects: buildObjectMap(before) }),
        post: buildGameState({ objects: buildObjectMap(after) }),
        stepEvents: [exile],
        pace: 1, owningStepMs: 500, snapshotSeq: queuedSeq(),
        onQuietRemovalLanded,
      });
      expect(removal).toMatchObject({ kind: "dissolve", removal: expect.anything() });
      const classic = present(removal!);
      expect(faceLoader("Llanowar Elves")).not.toBeNull();
      expect(onQuietRemovalLanded).not.toHaveBeenCalled();

      const previous = usePreferencesStore.getState().animationSpeedMultiplier;
      try {
        usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
        act(() => cancelPresentationTails());
        expect(onQuietRemovalLanded).toHaveBeenCalledTimes(1);

        if (outcome === "face loads") await loadFace("Llanowar Elves");
        else await advance(CARD_FLIGHT_FACE_READY_MAX_MS);
        await frames(2);

        expect(startDissolve).not.toHaveBeenCalled();
        expect(classic).not.toHaveBeenCalled();
        expect(onQuietRemovalLanded).toHaveBeenCalledTimes(1);
      } finally {
        usePreferencesStore.setState({ animationSpeedMultiplier: previous });
      }
    },
  );

  it("declines a quiet dissolve when its seat's scrollport clips the card", async () => {
    const { present } = await readyLayer();
    canvas().getBoundingClientRect = () => new DOMRect(0, 0, 1024, 768);
    const scroller = anchor({ "data-opponent-rows-scroller": "" }, 300, 100);
    const card = anchor({ "data-permanent-card": String(X) }, 300, 400);
    addFace(card);
    scroller.append(card);
    const classic = present({ ...dissolve(X), removal: { delayMs: 0 } });
    expect(classic).toHaveBeenCalledTimes(1);
    expect(veiled(X)).toBe(false);
  });

  it("uses the board bounds rather than the canvas for a quiet removal source", async () => {
    const { present } = await readyLayer();
    canvas().getBoundingClientRect = () => new DOMRect(0, 0, 1024, 768);
    // Inside the canvas but outside the board column.
    addFace(anchor({ "data-permanent-card": String(X) }, 700, 400));
    const bounds = { left: 0, top: 0, right: 600, bottom: 768 };
    const classic = present({ ...dissolve(X), removal: { delayMs: 0, bounds } });
    expect(classic).toHaveBeenCalledTimes(1);
    expect(veiled(X)).toBe(false);
  });

  it("measures a carried quiet hand departure against the viewport instead of the board bounds", async () => {
    const { present } = await readyLayer();
    canvas().getBoundingClientRect = () => new DOMRect(0, 0, 1024, 768);
    const source = handCard(X);
    addFace(source);
    const bounds = { left: 0, top: 0, right: 600, bottom: 768 };
    const classic = present({
      ...spec(X, { from: "Hand", to: "Exile", ownerId: 1 }, { startFace: face(X), endFace: null }),
      removal: { bounds },
    });
    expect(classic).not.toHaveBeenCalled();

    // Outside the board column, still wholly inside the viewport.
    source.getBoundingClientRect = () =>
      new DOMRect(window.innerWidth - CARD_W, window.innerHeight - CARD_H, CARD_W, CARD_H);
    const loader = faceLoader();
    expect(loader).not.toBeNull();
    await act(async () => {
      if (loader) fireEvent.load(loader);
    });
    await frames(1);
    expect(classic).not.toHaveBeenCalled();
    expect(veiled(X)).toBe(true);
    expect(flightRenders().length).toBeGreaterThan(0);
  });

  it("anchors a quiet hand removal with 40% visible at the viewport edge on the card", async () => {
    const { present } = await readyLayer();
    canvas().getBoundingClientRect = () => new DOMRect(0, 0, 1024, 768);
    const source = handCard(X);
    addFace(source);
    Object.defineProperties(source, {
      offsetWidth: { configurable: true, value: 100 },
      offsetHeight: { configurable: true, value: 100 },
    });
    source.getBoundingClientRect = () =>
      new DOMRect(window.innerWidth - 100, window.innerHeight - 40, 100, 100);
    const bounds = { left: 0, top: 0, right: 600, bottom: 768 };
    const classic = present({
      ...spec(X, { from: "Hand", to: "Exile", ownerId: 1 }, { startFace: face(X), endFace: null }),
      removal: { bounds },
    });
    expect(classic).not.toHaveBeenCalled();

    const loader = faceLoader();
    expect(loader).not.toBeNull();
    await act(async () => {
      if (loader) fireEvent.load(loader);
    });
    await frames(1);
    expect(classic).not.toHaveBeenCalled();
    expect(veiled(X)).toBe(true);
    expect(flightRenders().length).toBeGreaterThan(0);
  });

  it("cancels a quiet dissolve at commit when its permanent returned to the battlefield", async () => {
    const { present } = await readyLayer();
    canvas().getBoundingClientRect = () => new DOMRect(0, 0, 1024, 768);
    const old = anchor({ "data-permanent-card": String(X), "data-object-incarnation": "4" }, 300, 400);
    addFace(old);
    const creature = gameObjectFactory.withId(X).named("Llanowar Elves").creature(1, 1);
    const before = creature.onBattlefield().params({ incarnation: 4, display_visible_to_viewer: true }).build();
    const after: GameObject = { ...before, incarnation: 6 };
    const exile = { type: "ZoneChanged", data: { object_id: X, from: "Battlefield", to: "Exile" } } as const;
    const removal = cardVfxSpecFor(exile, {
      pre: buildGameState({ objects: buildObjectMap(before) }),
      post: buildGameState({ objects: buildObjectMap(after) }),
      stepEvents: [exile],
      pace: 1, owningStepMs: 500, snapshotSeq: queuedSeq(),
    });
    const classic = present(removal!);
    await loadFace();
    await frames(2);
    expect(classic).not.toHaveBeenCalled();
    expect(veiled(X)).toBe(true);
    expect(calls("render").some((call) => hasVisible(call, "exile-dissolve"))).toBe(true);

    const rendersBefore = calls("render").length;
    commitEngine();
    expect(veiled(X)).toBe(false);
    await frames(2);
    const afterCommit = calls("render").slice(rendersBefore);
    expect(afterCommit.some((call) => hasVisible(call, "exile-dissolve"))).toBe(false);
  });

  it("keeps a non-returning quiet dissolve veiled at commit", async () => {
    const { present } = await readyLayer();
    canvas().getBoundingClientRect = () => new DOMRect(0, 0, 1024, 768);
    const old = anchor({ "data-permanent-card": String(X), "data-object-incarnation": "4" }, 300, 400);
    addFace(old);
    const creature = gameObjectFactory.withId(X).named("Llanowar Elves").creature(1, 1);
    const before = creature.onBattlefield().params({ incarnation: 4, display_visible_to_viewer: true }).build();
    const after: GameObject = { ...before, zone: "Exile" };
    const exile = { type: "ZoneChanged", data: { object_id: X, from: "Battlefield", to: "Exile" } } as const;
    const removal = cardVfxSpecFor(exile, {
      pre: buildGameState({ objects: buildObjectMap(before) }),
      post: buildGameState({ objects: buildObjectMap(after) }),
      stepEvents: [exile],
      pace: 1, owningStepMs: 500, snapshotSeq: queuedSeq(),
    });
    present(removal!);
    await loadFace();
    await frames(2);
    expect(veiled(X)).toBe(true);
    expect(flightVeilCovers(useAnimationStore.getState(), X, "Exile")).toBe(false);

    commitEngine();
    expect(veiled(X)).toBe(true);
  });
});

describe("CardVfxLayer damage strike", () => {
  const SPELL = 20;
  const strike = (target: DamageStrikeTarget): DamageStrikeSpec => ({
    kind: "damage", snapshotSeq: queuedSeq(),
    cause: "fire",
    origin: { zone: "Stack", objectId: SPELL, ownerId: 0 },
    target,
    amount: 3,
    pace: 1,
    owningStepMs: 900,
  });
  const atPlayer = strike({ kind: "player", playerId: 1 });
  const atPermanent = (cardFace: AnimationImageSnapshot | null = face(X)) =>
    strike({ kind: "permanent", objectId: X, face: cardFace });
  const strikeRenders = () => calls("render").filter((call) => hasVisible(call, "damage-strike"));
  const hitRenders = () => calls("render").filter((call) => hasVisible(call, "damage-hit"));

  async function loadFace() {
    const loader = faceLoader();
    expect(loader).not.toBeNull();
    await act(async () => {
      if (loader) fireEvent.load(loader);
    });
  }

  it("V10-7: a strike at a player leaves the stack entry now and lands once, at the impact", async () => {
    const { present } = await readyLayer();
    anchor({ "data-stack-entry": String(SPELL) }, 600, 300);
    anchor({ "data-player-hud": "1" }, 400, 20);
    const onImpact = vi.fn();

    const classic = present(atPlayer, vi.fn(), onImpact);
    await frames(2);
    expect(strikeRenders().length).toBeGreaterThan(0);
    await advance(DAMAGE_CAUSE_IMPACT_MS - 4 * FRAME_MS);
    expect(onImpact).not.toHaveBeenCalled();
    await advance(4 * FRAME_MS);
    expect(onImpact).toHaveBeenCalledTimes(1);
    expect(classic).not.toHaveBeenCalled();
  });

  it("lands a player strike on the visible band edge when the life readout scrolls behind it", async () => {
    const { present } = await readyLayer();
    const create = vi.spyOn(damageStrike, "createDamageStrike");
    const canvasEl = document.querySelector("canvas")!;
    canvasEl.getBoundingClientRect = () => new DOMRect(10, 30, 800, 600);
    anchor({ "data-stack-entry": String(SPELL) }, 600, 300);

    const band = document.createElement("div");
    band.setAttribute("data-split-seats", "");
    Object.defineProperties(band, {
      offsetWidth: { configurable: true, value: 400 },
      offsetHeight: { configurable: true, value: 200 },
      clientWidth: { configurable: true, value: 400 },
      clientHeight: { configurable: true, value: 200 },
      clientLeft: { configurable: true, value: 0 },
      clientTop: { configurable: true, value: 0 },
    });
    band.getBoundingClientRect = () => new DOMRect(0, 100, 400, 200);
    const plate = anchor({ "data-player-hud": "1" }, 50, 100);
    const life = document.createElement("div");
    life.dataset.lifeTotal = "1";
    Object.defineProperties(life, {
      offsetWidth: { configurable: true, value: 100 },
      offsetHeight: { configurable: true, value: 80 },
    });
    life.getBoundingClientRect = () => new DOMRect(50, 60, 100, 80);
    plate.append(life);
    band.append(plate);
    document.body.append(band);

    present(atPlayer);
    const clipped = create.mock.calls.at(-1)?.[1].to;
    // The visible band is y=100..140, so its centre is y=120; relative to the
    // canvas origin (10, 30) that is (90, 90). The HUD's measured dimensions
    // are kept for the effect size.
    expect(clipped).toMatchObject({ x: 90, y: 90, w: CARD_W, h: CARD_H });

    life.getBoundingClientRect = () => new DOMRect(50, 120, 100, 80);
    present(atPlayer);
    const unclipped = create.mock.calls.at(-1)?.[1].to;
    // An unclipped readout keeps its measured centre.
    expect(unclipped).toMatchObject({ x: 90, y: 130, w: CARD_W, h: CARD_H });
  });

  it("V10-8: a struck permanent is veiled from the impact until its copy has rocked back to rest", async () => {
    const { present } = await readyLayer();
    anchor({ "data-stack-entry": String(SPELL) }, 600, 300);
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 100));
    const onImpact = vi.fn();

    const classic = present(atPermanent(), vi.fn(), onImpact);
    await loadFace();
    await advance(DAMAGE_CAUSE_IMPACT_MS - 4 * FRAME_MS);
    expect(veiled(X)).toBe(false);
    expect(hitRenders()).toHaveLength(0);
    // The strike's clock starts on its first frame.
    await advance(6 * FRAME_MS);
    expect(onImpact).toHaveBeenCalledTimes(1);
    expect(veiled(X)).toBe(true);
    expect(hitRenders().length).toBeGreaterThan(0);

    await advance(HIT_S * 1000 + 2 * FRAME_MS);
    expect(veiled(X)).toBe(false);
    expect(classic).not.toHaveBeenCalled();
  });

  it("V10-9: no source, no target, or a target face that is not shown presents Classic and never lands", async () => {
    const { present } = await readyLayer();
    const onImpact = vi.fn();
    anchor({ "data-player-hud": "1" }, 400, 20);
    expect(present(atPlayer, vi.fn(), onImpact)).toHaveBeenCalledTimes(1);

    anchor({ "data-stack-entry": String(SPELL) }, 600, 300);
    expect(present(atPermanent(), vi.fn(), onImpact)).toHaveBeenCalledTimes(1);
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 100));
    expect(present(atPermanent(null), vi.fn(), onImpact)).toHaveBeenCalledTimes(1);

    await advance(DAMAGE_CAUSE_IMPACT_MS * 2);
    expect(onImpact).not.toHaveBeenCalled();
    expect(strikeRenders()).toHaveLength(0);
  });

  it("V10-13: a hit taking over from a running hit shows the permanent at rest until its own impact", async () => {
    const { present } = await readyLayer();
    anchor({ "data-stack-entry": String(SPELL) }, 600, 300);
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 100));
    present(atPermanent());
    await loadFace();
    await advance(DAMAGE_CAUSE_IMPACT_MS + 2 * FRAME_MS);
    expect(veiled(X)).toBe(true);

    present(atPermanent());
    await loadFace();
    await frames(2);
    expect(veiled(X)).toBe(true);
    expect(hasVisible(last(calls("render")) as RendererCall, "damage-hit")).toBe(true);

    // The first hit never completes, so the second releases the veil it inherited.
    await advance(DAMAGE_CAUSE_IMPACT_MS + HIT_S * 1000 + 4 * FRAME_MS);
    expect(veiled(X)).toBe(false);
  });

  it("V10-14: a collapsed group member with no card of its own presents Classic", async () => {
    const { present } = await readyLayer();
    anchor({ "data-stack-entry": String(SPELL) }, 600, 300);
    addFace(anchor({ "data-permanent-card": String(Y), "data-grouped-ids": `${Y} ${X}` }, 300, 100));

    expect(present(atPermanent())).toHaveBeenCalledTimes(1);
    expect(present({ kind: "shatter", destroyerId: null, objectId: X, face: face(X), pace: 1, owningStepMs: 400, snapshotSeq: queuedSeq(), sweep: null })).toHaveBeenCalledTimes(1);
  });

  it("V10-15: unmounting before the impact lands the hit once and releases the veil it takes", async () => {
    const { present, unmount } = await readyLayer();
    anchor({ "data-stack-entry": String(SPELL) }, 600, 300);
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 100));
    const onImpact = vi.fn();
    present(atPermanent(), vi.fn(), onImpact);
    await loadFace();
    await frames(2);

    unmount();
    expect(onImpact).toHaveBeenCalledTimes(1);
    expect(veiled(X)).toBe(false);
  });

  it("V17-6: a consecutive knockback keeps a resting, occluded copy visible until its new impact", async () => {
    const { present } = await readyLayer();
    anchor({ "data-permanent-card": String(X) }, 40, 400);
    addFace(anchor({ "data-permanent-card": String(Y) }, 300, 400));
    const knockback = (): CardVfxSpec => ({
      kind: "knockback", objectId: Y, face: face(Y), sourceId: X,
      amount: 3, pace: 1, owningStepMs: 900, startMs: performance.now(), impactDelayMs: 200,
    });
    const load = async () => {
      const loader = faceLoader();
      expect(loader).not.toBeNull();
      await act(async () => { if (loader) fireEvent.load(loader); });
    };
    present(knockback());
    await load();
    await advance(900);
    expect(veiled(Y)).toBe(true);
    const classic = present(knockback());
    await load();
    await frames(2);
    const copy = last(calls("render"))?.children?.find((child) => child.name === "damage-hit" && child.visible)?.object;
    expect(copy).toBeDefined();
    const uniforms = ((copy!.children[0] as Mesh).material as ShaderMaterial).uniforms;
    expect(uniforms.uPush.value.length()).toBe(0);
    expect(uniforms.uOccHalf.value.x).toBe(CARD_W / 2);
    expect(veiled(Y)).toBe(true);
    await advance(200 + HIT_S * 1000 + 2 * FRAME_MS);
    expect(veiled(Y)).toBe(false);
    expect(classic).not.toHaveBeenCalled();
  });

  it("V12-5: a blow lands dust on a player's HUD or a permanent at once, with no face to load and no veil", async () => {
    const { present } = await readyLayer();
    anchor({ "data-permanent-card": String(X) }, 40, 600);
    anchor({ "data-player-hud": "1" }, 400, 40);
    anchor({ "data-permanent-card": String(Y) }, 300, 400);
    const blow = (target: DamageBlowSpec["target"]): DamageBlowSpec => ({
      kind: "blow",
      sourceId: X,
      target,
      amount: 3,
      pace: 1,
      startMs: performance.now(),
      impactDelayMs: 300,
    });

    for (const target of [{ Player: 1 }, { Object: Y }]) {
      const classic = present(blow(target));
      expect(classic).not.toHaveBeenCalled();
    }
    await frames(1);
    const blows = last(calls("render"))?.children?.filter((child) => child.name === "damage-blow");
    expect(blows).toHaveLength(2);
    expect(veiled(Y)).toBe(false);
  });

  it("uses the resolved combat point for a blow rather than the clipped card centre", async () => {
    const { present } = await readyLayer();
    const create = vi.spyOn(damageStrike, "createDamageBlow");
    anchor({ "data-permanent-card": String(Y) }, 300, 400);
    const canvas = document.querySelector("canvas")!;
    canvas.getBoundingClientRect = () => new DOMRect(10, 30, 800, 600);
    present({
      kind: "blow", sourceId: X, target: { Object: Y }, amount: 3, pace: 1,
      startMs: performance.now(), impactDelayMs: 300, impactPosition: { x: 331.5, y: 409 },
    });
    expect(create.mock.calls.at(-1)?.[1].to).toMatchObject({ x: 321.5, y: 379 });
  });

  it("does not replay a slam's blow on a frame after the slam has settled", async () => {
    const { present } = await readyLayer();
    anchor({ "data-permanent-card": String(X) }, 40, 600);
    anchor({ "data-player-hud": "1" }, 400, 40);
    await advance(10_000);
    const drawn = calls("render").length;
    const classic = present({
      kind: "blow",
      sourceId: X,
      target: { Player: 1 },
      amount: 3,
      pace: 1,
      startMs: performance.now() - 5_000,
      impactDelayMs: 300,
    });
    await frames(1);
    expect(classic).not.toHaveBeenCalled();
    expect(calls("render").length).toBeGreaterThan(drawn);
    expect(last(calls("render"))?.children?.filter((child) => child.name === "damage-blow")).toHaveLength(0);
  });

  it.each([true, false])("uses the swinging attacker as the mask and declines a second knockback during return (lifted: %s)", async (lifted) => {
    const { present } = await readyLayer();
    const create = vi.spyOn(damageStrike, "createDamageKnockback");
    const attacker = anchor({ "data-permanent-card": String(X) }, 40, 400);
    if (lifted) anchor({ "data-card-swing-clip": "" }).append(attacker);
    addFace(attacker);
    attacker.style.borderTopLeftRadius = "4px";
    addFace(anchor({ "data-permanent-card": String(Y) }, 300, 400));
    const knock = (sourceId: number, objectId: number) => present({
      kind: "knockback", objectId, face: face(objectId), sourceId, amount: 2, pace: 1,
      owningStepMs: 510, startMs: performance.now(), impactDelayMs: 360,
    });
    try {
      applyCardSlam(attacker, 330, 440, 1, vi.fn(), performance.now(), COMBAT_STRIKE_BANDS.medium);
      const sprite = lifted ? document.querySelector<HTMLElement>("[data-card-swing-surface]")! : attacker;
      // A lifted copy is sized in screen pixels, here of a seat drawn at double size.
      if (lifted) stubBox(sprite, 2 * CARD_W, 2 * CARD_H);
      knock(X, Y);
      const loader = faceLoader();
      await act(async () => { if (loader) fireEvent.load(loader); });
      await frames(2);
      sprite.getBoundingClientRect = () => new DOMRect(300, 400, CARD_W, CARD_H);
      const mask = create.mock.calls.at(-1)?.[1].occluder;
      const masked = mask?.(new DOMRect(0, 0, 800, 600));
      expect(masked?.pose.x).toBeCloseTo(300 + CARD_W / 2);
      expect(masked?.radius).toBeCloseTo((4 * masked!.pose.w) / CARD_W);
      await advance(510);
      expect(knock(Y, X)).toHaveBeenCalledOnce();
      expect(veiled(X)).toBe(false);
    } finally {
      cancelCardSlams();
    }
  });

  it("disposes a loaded knockback face if its target began swinging during decode", async () => {
    const { present } = await readyLayer();
    const target = anchor({ "data-permanent-card": String(Y) }, 300, 400);
    addFace(target);
    const classic = present({
      kind: "knockback", objectId: Y, face: face(Y), sourceId: X, amount: 2, pace: 1,
      owningStepMs: 510, startMs: performance.now(), impactDelayMs: 360,
    });
    const dispose = vi.spyOn(Texture.prototype, "dispose");
    try {
      applyCardSlam(target, 40, 400, 1, vi.fn(), performance.now());
      await act(async () => { fireEvent.load(faceLoader()!); });
      await frames(2);
      expect(classic).toHaveBeenCalledOnce();
      const uploaded = last(calls("initTexture"))?.arg;
      expect(dispose.mock.contexts.filter((instance) => instance === uploaded)).toHaveLength(1);
      expect(veiled(Y)).toBe(false);
    } finally {
      cancelCardSlams();
    }
  });

  it("V16-7: a struck permanent stays itself until the slam lands, then its copy rocks back in its place", async () => {
    const { present } = await readyLayer();
    anchor({ "data-permanent-card": String(X) }, 40, 400);
    addFace(anchor({ "data-permanent-card": String(Y) }, 300, 400));
    const classic = present({
      kind: "knockback",
      objectId: Y,
      face: face(Y),
      sourceId: X,
      amount: 3,
      pace: 1,
      owningStepMs: 500,
      startMs: performance.now(),
      impactDelayMs: 200,
    });
    const loader = faceLoader();
    await act(async () => {
      if (loader) fireEvent.load(loader);
    });
    await frames(2);
    expect(veiled(Y)).toBe(false);
    await advance(200);
    expect(veiled(Y)).toBe(true);
    expect(hasVisible(last(calls("render")) as RendererCall, "damage-hit")).toBe(true);
    await advance(HIT_S * 1000 + 2 * FRAME_MS);
    expect(veiled(Y)).toBe(false);
    expect(classic).not.toHaveBeenCalled();
  });

  it("V12-5: a blow with no surface to land on, or at pace 0, presents Classic", async () => {
    const { present } = await readyLayer();
    const blow: DamageBlowSpec = { kind: "blow", sourceId: null, target: { Object: Y }, amount: 3, pace: 1, startMs: performance.now(), impactDelayMs: 300 };
    expect(present(blow)).toHaveBeenCalledTimes(1);
    anchor({ "data-permanent-card": String(Y) }, 300, 400);
    expect(present({ ...blow, pace: 0 })).toHaveBeenCalledTimes(1);
    expect(present(blow)).not.toHaveBeenCalled();
  });

  it("V13-4: life and counter changes play over the HUD or the permanent now, veiling nothing", async () => {
    const { present } = await readyLayer();
    anchor({ "data-player-hud": "1" }, 400, 40);
    anchor({ "data-permanent-card": String(Y) }, 300, 400);

    const life = present({ kind: "life", playerId: 1, amount: 3, pace: 1 });
    const counter = present({ kind: "counter", objectId: Y, counterType: "P1P1", change: "added", count: 1, pace: 1 });
    await frames(1);

    expect(life).not.toHaveBeenCalled();
    expect(counter).not.toHaveBeenCalled();
    const names = last(calls("render"))?.children?.map((child) => child.name);
    expect(names).toEqual(expect.arrayContaining(["life-change", "counter-change"]));
    expect(veiled(Y)).toBe(false);
  });

  it("V13-6: a counter or blow on a collapsed group's member plays over the group's representative", async () => {
    const { present } = await readyLayer();
    anchor({ "data-permanent-card": String(X), "data-grouped-ids": `${X} ${Y}` }, 300, 400);

    const counter = present({ kind: "counter", objectId: Y, counterType: "P1P1", change: "added", count: 1, pace: 1 });
    const blow = present({ kind: "blow", sourceId: null, target: { Object: Y }, amount: 3, pace: 1, startMs: performance.now(), impactDelayMs: 300 });
    await frames(1);

    expect(counter).not.toHaveBeenCalled();
    expect(blow).not.toHaveBeenCalled();
    const names = last(calls("render"))?.children?.map((child) => child.name);
    expect(names).toEqual(expect.arrayContaining(["counter-change", "damage-blow"]));
    expect(veiled(X)).toBe(false);
  });

  it("V13-4: a life or counter change with nowhere to play, or at pace 0, presents Classic", async () => {
    const { present } = await readyLayer();
    expect(present({ kind: "life", playerId: 1, amount: 3, pace: 1 })).toHaveBeenCalledTimes(1);
    expect(present({ kind: "counter", objectId: Y, counterType: "P1P1", change: "added", count: 1, pace: 1 })).toHaveBeenCalledTimes(1);
    anchor({ "data-player-hud": "1" }, 400, 40);
    expect(present({ kind: "life", playerId: 1, amount: 3, pace: 0 })).toHaveBeenCalledTimes(1);
  });

  it("V10-16: readiness is published: not before init, while ready, not after unmount", async () => {
    const { unmount } = await renderLayer();
    expect(useAnimationStore.getState().cardVfxReady).toBe(false);
    unmount();

    const ready = await readyLayer();
    expect(useAnimationStore.getState().cardVfxReady).toBe(true);
    ready.unmount();
    expect(useAnimationStore.getState().cardVfxReady).toBe(false);
  });

  it("V17-1: a fire-struck permanent burns on a later SBA death and stays veiled for the burn", async () => {
    const { present } = await readyLayer();
    anchor({ "data-stack-entry": String(SPELL) }, 600, 300);
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 100));
    present(atPermanent());
    await loadFace();
    await advance(DAMAGE_CAUSE_IMPACT_MS + 2 * FRAME_MS);
    expect(veiled(X)).toBe(true);

    present({ kind: "shatter", destroyerId: null, objectId: X, face: face(X), pace: 1, owningStepMs: 400, snapshotSeq: queuedSeq(), sweep: null });
    await loadFace();
    await frames(2);
    expect(hasVisible(last(calls("render")) as RendererCall, "damage-hit")).toBe(false);
    expect(hasVisible(last(calls("render")) as RendererCall, "card-burn")).toBe(true);
    await advance(HIT_S * 1000);
    expect(veiled(X)).toBe(true);
  });

  it.each([
    { label: "a different batch", seqOffset: 1, destroyerId: null, cause: "fire" as const },
    { label: "a destroy instruction", seqOffset: 0, destroyerId: SPELL, cause: "fire" as const },
    { label: "lightning damage", seqOffset: 0, destroyerId: null, cause: "lightning" as const },
  ])("V17-2: $label shatters rather than borrowing a fire hit", async ({ seqOffset, destroyerId, cause }) => {
    const { present } = await readyLayer();
    anchor({ "data-stack-entry": String(SPELL) }, 600, 300);
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 100));
    const snapshotSeq = queuedSeq();
    present({ ...atPermanent(), cause, snapshotSeq });
    await loadFace();
    await advance(DAMAGE_CAUSE_IMPACT_MS + 2 * FRAME_MS);
    present({ kind: "shatter", destroyerId, objectId: X, face: face(X), pace: 1, owningStepMs: 400, snapshotSeq: snapshotSeq + seqOffset, sweep: null });
    await loadFace();
    await frames(2);
    expect(hasVisible(last(calls("render")) as RendererCall, "card-shatter")).toBe(true);
    expect(hasVisible(last(calls("render")) as RendererCall, "card-burn")).toBe(false);
  });

  it("V10-20: a hit replacing one still before its impact stays hidden, with the permanent unveiled, until its own", async () => {
    const { present } = await readyLayer();
    anchor({ "data-stack-entry": String(SPELL) }, 600, 300);
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 100));
    present(atPermanent());
    await loadFace();
    present(atPermanent());
    await loadFace();
    await frames(2);

    expect(veiled(X)).toBe(false);
    expect(hasVisible(last(calls("render")) as RendererCall, "damage-hit")).toBe(false);
  });

  it("V10-18: a strike whose hit was replaced lands after the replacement ends without veiling again", async () => {
    const { present } = await readyLayer();
    anchor({ "data-stack-entry": String(SPELL) }, 600, 300);
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 100));
    const slowImpact = vi.fn();
    present({ ...atPermanent(), pace: 2 }, vi.fn(), slowImpact);
    await loadFace();
    present({ ...atPermanent(), pace: 0.1 });
    await loadFace();

    await advance((DAMAGE_CAUSE_IMPACT_MS + HIT_S * 1000) * 0.1 + 4 * FRAME_MS);
    expect(veiled(X)).toBe(false);
    await advance(DAMAGE_CAUSE_IMPACT_MS * 2);
    expect(slowImpact).toHaveBeenCalledTimes(1);
    expect(veiled(X)).toBe(false);
  });

  it("V10-19: a hit replacing a hit leaves a flight's hold on the card alone", async () => {
    const { present } = await readyLayer();
    anchor({ "data-stack-entry": String(SPELL) }, 600, 300);
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 100));
    present(atPermanent());
    await loadFace();
    await advance(DAMAGE_CAUSE_IMPACT_MS + 2 * FRAME_MS);
    // A back-only flight to a hand with no card of X's: it holds until the commit.
    const classic = present(spec(X, { from: "Battlefield", to: "Hand", ownerId: 1 }));
    await frames(1);

    present(atPermanent());
    await loadFace();
    await advance(DAMAGE_CAUSE_IMPACT_MS + HIT_S * 1000 + 4 * FRAME_MS);

    expect(classic).not.toHaveBeenCalled();
    expect(veiled(X)).toBe(true);
    expect(unveilSpy).not.toHaveBeenCalled();
  });

  it("V10-17: a shatter that takes over before the strike's impact keeps the veil, and releases it", async () => {
    const { present } = await readyLayer();
    anchor({ "data-stack-entry": String(SPELL) }, 600, 300);
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 100));
    const onImpact = vi.fn();
    present(atPermanent(), vi.fn(), onImpact);
    await loadFace();
    present({ kind: "shatter", destroyerId: null, objectId: X, face: face(X), pace: 1, owningStepMs: 400, snapshotSeq: queuedSeq(), sweep: null });
    await loadFace();
    expect(veiled(X)).toBe(true);

    await advance((SHATTER_CRACK_S + SHATTER_FALL_S) * 1000 + 10 * FRAME_MS);
    expect(onImpact).toHaveBeenCalledTimes(1);
    expect(veiled(X)).toBe(true);
    commitEngine();
    expect(veiled(X)).toBe(false);
  });
});

describe("CardVfxLayer counter ripple", () => {
  const COUNTER = 20;
  const ripple: CounterRippleSpec = {
    kind: "ripple",
    origin: { zone: "Stack", objectId: COUNTER, ownerId: 0 },
    targetId: X,
    look: "water",
    pace: 1,
  };
  const rippleRenders = () => calls("render").filter((call) => hasVisible(call, "counter-ripple"));
  const TO_GRAVEYARD: CardFlightRoute = { from: "Stack", to: "Graveyard", ownerId: 0 };

  it("V14-5: a ripple runs between the two stack entries, veiling neither; with either missing it presents Classic", async () => {
    const { present } = await readyLayer();
    anchor({ "data-stack-entry": String(X) }, 700, 200);
    expect(present(ripple)).toHaveBeenCalledTimes(1);

    anchor({ "data-stack-entry": String(COUNTER) }, 700, 320);
    const classic = present(ripple);
    await frames(2);
    expect(rippleRenders().length).toBeGreaterThan(0);
    expect(veiled(X) || veiled(COUNTER)).toBe(false);
    expect(classic).not.toHaveBeenCalled();
  });

  it("V14-6: a committed flight keeps its pre-commit wash clock through delayed face readiness", async () => {
    const { present } = await readyLayer();
    const offeredAt = performance.now();
    await advance(80);
    const { flight: committed } = committedBoard(spec(X, TO_GRAVEYARD, { startFace: face(X), endFace: face(X) }), "resolve-spell");
    present({ ...committed, board: {
      ...committed.board,
      timing: { leaveAtMs: offeredAt + 300, wash: { startMs: offeredAt + 130, durationMs: 100, look: "water" } },
    } });
    await advance(60);
    const loader = faceLoader();
    await act(async () => {
      if (loader) fireEvent.load(loader);
    });
    await frames(2);
    const flight = () => last(flightRenders())?.children?.find((child) => child.name === "card-flight");
    const resting = flight()?.position;
    // Half way through its wash, 180 ms after the pre-commit offer.
    await advance(180 - 140 - 2 * FRAME_MS);
    const uniforms = (flight()?.object as Mesh<never, ShaderMaterial>).material.uniforms;
    expect(uniforms.uWash.value).toBeGreaterThan(0.2);
    expect(uniforms.uWash.value).toBeLessThan(0.8);
    // Still resting just before 300 ms; on its way just after.
    await advance(300 - 180 - 2 * FRAME_MS);
    expect(flight()?.position).toEqual(resting);
    await advance(5 * FRAME_MS);
    expect(flight()?.position).not.toEqual(resting);
  });
});

describe("CardVfxLayer board sweep", () => {
  const sweep: SweepSpec = { look: "light", casterId: 1, memberIds: [X, Y] };
  const swept = (objectId: number, cardName: string): CardShatterSpec => ({
    kind: "shatter", destroyerId: null,
    objectId,
    face: face(objectId, cardName),
    pace: 1,
    owningStepMs: 400,
    snapshotSeq: queuedSeq(),
    sweep,
  });
  const lastRender = () => last(calls("render")) as RendererCall;
  const fronts = () => (lastRender().children ?? []).filter((child) => child.name === "board-sweep" && child.visible);
  /** How far the shatter of the permanent laid out at `top` has cracked. */
  const cracked = (top: number) => {
    const group = lastRender().children?.find(
      (child) => child.name === "card-shatter" && child.position[1] === -(top + CARD_H / 2),
    );
    const shards = group?.object.getObjectByName("card-shatter-shards") as Mesh<never, ShaderMaterial> | undefined;
    return shards?.material.uniforms.uProg.value as number | undefined;
  };

  /** Loads every requested image of each named card. */
  async function loadFaces(...names: string[]) {
    await act(async () => {
      for (const name of names) {
        for (const loader of document.querySelectorAll(`img[src="${name}.png"]`)) fireEvent.load(loader);
      }
    });
  }

  it("V15-5: one front sets out from the caster's side and breaks each permanent as it reaches it", async () => {
    const { present } = await readyLayer();
    anchor({ "data-player-hud": "1" }, 400, 20);
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 450));
    addFace(anchor({ "data-permanent-card": String(Y) }, 300, 150));
    present(swept(X, "Llanowar Elves"));
    present(swept(Y, "Hill Giant"));
    await loadFaces("Llanowar Elves", "Hill Giant");
    await frames(2);
    expect(fronts()).toHaveLength(1);
    // Both lie whole, veiled, until the front comes down from the HUD above.
    expect(veiled(X) && veiled(Y)).toBe(true);
    expect(cracked(150)).toBe(0);
    expect(cracked(450)).toBe(0);
    // The nearer card breaks first; the farther one still lies whole.
    await advance(300);
    expect(cracked(150)).toBeGreaterThan(0);
    expect(cracked(450)).toBe(0);
    await advance(400);
    expect(cracked(450)).toBeGreaterThan(0);
  });

  it.each([false, true])("V15-5: a wave sends each card home as it reaches it (surfaces move while loading: %s)", async (move) => {
    const { present } = await readyLayer();
    const TO_HAND: CardFlightRoute = { from: "Battlefield", to: "Hand", ownerId: 0 };
    anchor({ "data-player-hud": "0" }, 400, 700);
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 450));
    addFace(anchor({ "data-permanent-card": String(Y) }, 300, 150));
    const wave: SweepSpec = { look: "tsunami", casterId: 0, memberIds: [X, Y] };
    for (const [objectId, cardName] of [[X, "Llanowar Elves"], [Y, "Hill Giant"]] as const) {
      const faces = { startFace: face(objectId, cardName), endFace: face(objectId, cardName) };
      present({ ...spec(objectId, TO_HAND, faces), sweep: wave });
    }
    // Each loads its face, and its art-crop tile to rest as while it waits.
    const sizes = vi.mocked(useCardImage).mock.calls.map(([name, options]) => [name, options?.size]);
    expect(sizes).toEqual(expect.arrayContaining([["Hill Giant", "normal"], ["Hill Giant", "art_crop"]]));
    // A card resting as a tile leaves from where the tile is drawn.
    if (move) {
      for (const node of document.querySelectorAll<HTMLElement>("[data-permanent-card]")) {
        const { left, top } = node.getBoundingClientRect();
        node.getBoundingClientRect = () => new DOMRect(left + 1000, top, CARD_W, CARD_H);
      }
    }
    await loadFaces("Llanowar Elves", "Hill Giant");
    await frames(2);
    expect(fronts()).toHaveLength(1);
    const shown = (name: string) =>
      (lastRender().children ?? []).filter((child) => child.name === name && child.visible).map((child) => child.position.slice(0, 2));
    const lower = [300 + CARD_W / 2, -(450 + CARD_H / 2)];
    const upper = [300 + CARD_W / 2, -(150 + CARD_H / 2)];
    expect(shown("card-flight-rest")).toEqual([lower, upper]);
    expect(shown("card-flight")).toHaveLength(0);
    // From the HUD below, the wave reaches the lower card first: it has left
    // as a card, and the upper one still rests as its tile.
    await advance(300);
    expect(shown("card-flight-rest")).toEqual([upper]);
    expect(shown("card-flight")).toHaveLength(1);
    expect(shown("card-flight")[0][0]).toBeLessThan(600);
  });

  it("V16-2: destructions one snapshot reports in two steps sweep a front over each", async () => {
    const { present } = await readyLayer();
    anchor({ "data-player-hud": "1" }, 400, 20);
    const W = 9;
    const Z = 10;
    for (const [objectId, top] of [[X, 450], [Y, 150], [W, 300], [Z, 600]]) {
      addFace(anchor({ "data-permanent-card": String(objectId) }, objectId < W ? 300 : 500, top));
    }
    present(swept(X, "Llanowar Elves"));
    present(swept(Y, "Hill Giant"));
    await loadFaces("Llanowar Elves", "Hill Giant");
    await frames(2);
    expect(fronts()).toHaveLength(1);
    // Some other event split the wipe; its second step has members of its own.
    await advance(400);
    const second = { ...sweep, memberIds: [W, Z] };
    present({ ...swept(W, "Serra Angel"), sweep: second });
    present({ ...swept(Z, "Air Elemental"), sweep: second });
    await loadFaces("Serra Angel", "Air Elemental");
    await frames(2);
    expect(fronts()).toHaveLength(2);
    expect(cracked(300)).toBe(0);
  });

  it("V16-3: a face that loads after the front has passed still breaks from its first crack", async () => {
    const { present } = await readyLayer();
    anchor({ "data-player-hud": "1" }, 400, 20);
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 450));
    addFace(anchor({ "data-permanent-card": String(Y) }, 300, 150));
    // At half pace the front reaches the nearer card in about 70 ms.
    present({ ...swept(X, "Llanowar Elves"), pace: 0.5 });
    present({ ...swept(Y, "Hill Giant"), pace: 0.5 });
    await loadFaces("Llanowar Elves");
    await advance(110);
    await loadFaces("Hill Giant");
    await frames(1);
    expect(cracked(150)).toBeLessThan(0.05);
  });

  it("V15-5: with fewer than two members on the board there is no front, and the one there breaks at once", async () => {
    const { present } = await readyLayer();
    anchor({ "data-player-hud": "1" }, 400, 20);
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 450));
    present(swept(X, "Llanowar Elves"));
    expect(present(swept(Y, "Hill Giant"))).toHaveBeenCalledTimes(1);
    await loadFaces("Llanowar Elves");
    await frames(2);
    await advance(100);
    expect(fronts()).toHaveLength(0);
    expect(cracked(450)).toBeGreaterThan(0);
  });
});

describe("CardVfxLayer abandoned commits", () => {
  const TO_EXILE: CardFlightRoute = { from: "Hand", to: "Exile", ownerId: 1 };

  /** Records `seq` as the newest snapshot the presentation was handed, then
   *  abandons it, exactly as a kept game-over clear does. */
  function abandonPresentation(seq: number) {
    act(() => useAnimationStore.setState({ presentationSnapshotSeq: seq }));
    act(() => useAnimationStore.getState().abandonPendingSnapshotCommits());
  }

  const landFlight = () =>
    advance(RESOLVE_FLIGHT_MS + LAND_STATIONARY_WAIT_MAX_MS + LAND_REVEAL_WAIT_MAX_MS + 10 * FRAME_MS);

  it("V17-1: a landed flight already waiting on the commit unveils when that commit is abandoned", async () => {
    const { present } = await readyLayer();
    handCard(X);
    anchor({ "data-exile-pile": "1" }, 40, 700);
    const seq = queuedSeq();

    present({ ...spec(X, TO_EXILE), snapshotSeq: seq });
    await landFlight();
    expect(veiled(X)).toBe(true);
    expect(unveilSpy).not.toHaveBeenCalled();

    abandonPresentation(seq);

    expect(veiled(X)).toBe(false);
    expect(unveilSpy).toHaveBeenCalledTimes(1);
  });

  it("V17-2: a flight still in the air settles on landing once its commit is abandoned", async () => {
    const { present } = await readyLayer();
    handCard(X);
    anchor({ "data-exile-pile": "1" }, 40, 700);
    const seq = queuedSeq();

    present({ ...spec(X, TO_EXILE), snapshotSeq: seq });
    await frames(1);
    expect(veiled(X)).toBe(true);
    abandonPresentation(seq);
    // Abandoning the commit does not release a flight before it lands.
    expect(veiled(X)).toBe(true);

    await landFlight();

    expect(veiled(X)).toBe(false);
    expect(unveilSpy).toHaveBeenCalledTimes(1);
  });

  it("V17-3: a later snapshot's flight still waits for its own commit after an earlier abandon", async () => {
    const { present } = await readyLayer();
    handCard(X);
    anchor({ "data-exile-pile": "1" }, 40, 700);
    const abandoned = queuedSeq();
    const later = abandoned + 1;
    abandonPresentation(abandoned);

    present({ ...spec(X, TO_EXILE), snapshotSeq: later });
    await landFlight();
    expect(veiled(X)).toBe(true);

    // Two commits carry the gate to `later`.
    commitEngine();
    expect(veiled(X)).toBe(true);
    commitEngine();

    expect(veiled(X)).toBe(false);
    expect(unveilSpy).toHaveBeenCalledTimes(1);
  });
});

it.each(["abandoned", "refused"] as const)("releases a landed graveyard flight when its snapshot is %s", async (reason) => {
  const { present } = await readyLayer();
  const rect = new DOMRect(0, 0, 1024, 768);
  canvas().getBoundingClientRect = () => rect;
  const source = anchor({ "data-permanent-card": String(X) }, 400, 400);
  anchor({ "data-player-hud": "0" }, 700, 100);
  const onLanded = vi.fn();
  const request: CardFlightSpec = {
    ...spec(X, { from: "Battlefield", to: "Graveyard", ownerId: 0 }),
    delayMs: QUIET_REMOVAL_LEAD_MS,
    removal: { onLanded, departingZone: "Battlefield" },
    drain: {
      delayMs: 0, durationMs: QUIET_REMOVAL_DRAIN_MS, riseMs: QUIET_REMOVAL_LIFT_MS,
      grow: QUIET_REMOVAL_GROW, risePx: QUIET_REMOVAL_LIFT_PX,
    },
  };
  const classic = present(request);
  await advance(QUIET_REMOVAL_FLIGHT_MS + 4 * FRAME_MS);
  expect(classic).not.toHaveBeenCalled();
  expect(onLanded).toHaveBeenCalledTimes(1);
  expect(veiled(X)).toBe(true);
  if (reason === "refused") {
    act(() => discardPresentationTail(request.snapshotSeq));
    expect(veiled(X)).toBe(false);
    expect(onLanded).toHaveBeenCalledTimes(1);
    return;
  }
  commitEngine();
  expect(veiled(X)).toBe(true); // React has not retired the old surface yet.
  const previous = useAnimationStore.getState().abandonedSnapshotSeq;
  try {
    act(() => useAnimationStore.setState({ abandonedSnapshotSeq: request.snapshotSeq }));
    expect(veiled(X)).toBe(false);
    source.remove();
    await frames(2);
    expect(unveilSpy).toHaveBeenCalledTimes(1);
  } finally {
    useAnimationStore.setState({ abandonedSnapshotSeq: previous });
  }
});

it("presents a quiet removal from the open mobile drawer hand as Classic, never as a WebGL flight", async () => {
  const { present } = await readyLayer();
  canvas().getBoundingClientRect = () => new DOMRect(0, 0, 1024, 768);
  const drawer = document.createElement("div");
  drawer.setAttribute("data-draw-drawer-hand", "1");
  Object.defineProperty(drawer, "offsetWidth", { configurable: true, value: 400 });
  Object.defineProperty(drawer, "offsetHeight", { configurable: true, value: 300 });
  drawer.getBoundingClientRect = () => new DOMRect(0, 400, 400, 300);
  const card = document.createElement("div");
  card.setAttribute("data-draw-hand-card", String(X));
  card.setAttribute("data-object-id", String(X));
  Object.defineProperty(card, "offsetWidth", { configurable: true, value: CARD_W });
  Object.defineProperty(card, "offsetHeight", { configurable: true, value: CARD_H });
  card.getBoundingClientRect = () => new DOMRect(40, 440, CARD_W, CARD_H);
  drawer.append(card);
  document.body.append(drawer);
  anchor({ "data-exile-pile": "1" }, 250, 600);
  const onLanded = vi.fn();
  const request: CardFlightSpec = {
    ...spec(X, { from: "Hand", to: "Exile", ownerId: 1 }, { startFace: face(X), endFace: face(X) }),
    removal: { onLanded, departingZone: "Hand" },
  };
  try {
    useUiStore.setState({ mobileHandOpen: true });
    const classic = present(request);
    expect(classic).toHaveBeenCalledTimes(1);
    expect(faceLoader("Llanowar Elves")).toBeNull();
    await frames(2);
    expect(flightRenders()).toHaveLength(0);
    expect(veiled(X)).toBe(false);
  } finally {
    useUiStore.setState({ mobileHandOpen: false });
  }
});

it.each(["face loads", "deadline passes"] as const)(
  "settles a quiet flight's removal immediately when speed turns zero while its face is pending (%s)",
  async (outcome) => {
    const { present } = await readyLayer();
    canvas().getBoundingClientRect = () => new DOMRect(0, 0, 1024, 768);
    handCard(X);
    anchor({ "data-exile-pile": "1" }, 250, 600);
    const onLanded = vi.fn();
    const request: CardFlightSpec = {
      ...spec(X, { from: "Hand", to: "Exile", ownerId: 1 }, { startFace: face(X), endFace: face(X) }),
      removal: { onLanded, departingZone: "Hand" },
    };
    const classic = present(request);
    expect(faceLoader("Llanowar Elves")).not.toBeNull();
    expect(onLanded).not.toHaveBeenCalled();

    const previous = usePreferencesStore.getState().animationSpeedMultiplier;
    try {
      usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
      act(() => cancelPresentationTails());
      expect(onLanded).toHaveBeenCalledTimes(1);

      if (outcome === "face loads") {
        const loader = faceLoader("Llanowar Elves");
        await act(async () => { if (loader) fireEvent.load(loader); });
      } else {
        await advance(CARD_FLIGHT_FACE_READY_MAX_MS);
      }
      await frames(2);

      expect(classic).not.toHaveBeenCalled();
      expect(flightRenders()).toHaveLength(0);
      expect(veiled(X)).toBe(false);
      expect(onLanded).toHaveBeenCalledTimes(1);
    } finally {
      usePreferencesStore.setState({ animationSpeedMultiplier: previous });
    }
  },
);

it.each(["tile loads", "deadline passes"] as const)(
  "settles a quiet graveyard flight during its battlefield tile wait when speed turns zero (%s)",
  async (outcome) => {
    const warmUp = vi.spyOn(SCENE_EFFECT_KINDS[0], "warmUp");
    const { present } = await readyLayer();
    const scene = warmUp.mock.calls[0]?.[0] as unknown as CardVfxScene | undefined;
    if (!scene) throw new Error("no scene");
    const startCardFlight = vi.spyOn(scene, "startCardFlight");
    canvas().getBoundingClientRect = () => new DOMRect(0, 0, 1024, 768);
    // Toxic Deluge: "All creatures get -X/-X until end of turn." Llanowar Elves dies (a quiet departure).
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 400));
    anchor({ "data-graveyard-pile": "0", "data-grouped-ids": String(X) }, 40, 700);
    anchor({ "data-player-hud": "0" }, 700, 100);
    const onLanded = vi.fn();
    const request: CardFlightSpec = {
      ...spec(X, { from: "Battlefield", to: "Graveyard", ownerId: 0 },
        { startFace: face(X, "Llanowar Elves"), endFace: face(X, "Llanowar Elves") }),
      delayMs: QUIET_REMOVAL_LEAD_MS,
      removal: { onLanded, departingZone: "Battlefield" },
      drain: {
        delayMs: 0, durationMs: QUIET_REMOVAL_DRAIN_MS, riseMs: QUIET_REMOVAL_LIFT_MS,
        grow: QUIET_REMOVAL_GROW, risePx: QUIET_REMOVAL_LIFT_PX,
      },
    };
    const classic = present(request);
    const covered = present({ kind: "covered", objectId: X });
    const loaders = faceLoaders();
    expect(loaders).toHaveLength(2);
    const faceLoad = loaders[0];
    if (!faceLoad) throw new Error("no face loader");
    // Load the flight's card face; the board tile request is still pending.
    await act(async () => { fireEvent.load(faceLoad); });
    expect(faceLoaders()).toHaveLength(1);
    expect(onLanded).not.toHaveBeenCalled();

    const previous = usePreferencesStore.getState().animationSpeedMultiplier;
    try {
      usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
      act(() => cancelPresentationTails());
      expect(onLanded).toHaveBeenCalledTimes(1);

      if (outcome === "tile loads") {
        const tile = faceLoaders()[0];
        if (!tile) throw new Error("no tile loader");
        await act(async () => { fireEvent.load(tile); });
      } else {
        await advance(CARD_FLIGHT_FACE_READY_MAX_MS);
      }
      await frames(2);

      expect(classic).not.toHaveBeenCalled();
      expect(covered).toHaveBeenCalledTimes(1);
      expect(startCardFlight).not.toHaveBeenCalled();
      expect(flightRenders()).toHaveLength(0);
      expect(veiled(X)).toBe(false);
      expect(onLanded).toHaveBeenCalledTimes(1);
    } finally {
      usePreferencesStore.setState({ animationSpeedMultiplier: previous });
    }
  },
);

it.each(["face loads", "deadline passes"] as const)(
  "settles a quiet graveyard flight during its face wait when speed turns zero after the battlefield tile loaded (%s)",
  async (outcome) => {
    const warmUp = vi.spyOn(SCENE_EFFECT_KINDS[0], "warmUp");
    const { present } = await readyLayer();
    const scene = warmUp.mock.calls[0]?.[0] as unknown as CardVfxScene | undefined;
    if (!scene) throw new Error("no scene");
    const startCardFlight = vi.spyOn(scene, "startCardFlight");
    canvas().getBoundingClientRect = () => new DOMRect(0, 0, 1024, 768);
    addFace(anchor({ "data-permanent-card": String(X) }, 300, 400));
    anchor({ "data-graveyard-pile": "0", "data-grouped-ids": String(X) }, 40, 700);
    anchor({ "data-player-hud": "0" }, 700, 100);
    const onLanded = vi.fn();
    const request: CardFlightSpec = {
      ...spec(X, { from: "Battlefield", to: "Graveyard", ownerId: 0 },
        { startFace: face(X, "Llanowar Elves"), endFace: face(X, "Llanowar Elves") }),
      delayMs: QUIET_REMOVAL_LEAD_MS,
      removal: { onLanded, departingZone: "Battlefield" },
      drain: {
        delayMs: 0, durationMs: QUIET_REMOVAL_DRAIN_MS, riseMs: QUIET_REMOVAL_LIFT_MS,
        grow: QUIET_REMOVAL_GROW, risePx: QUIET_REMOVAL_LIFT_PX,
      },
    };
    const classic = present(request);
    const loaders = faceLoaders();
    expect(loaders).toHaveLength(2);
    const tileLoad = loaders[1];
    if (!tileLoad) throw new Error("no tile loader");
    // Load the board tile first; the flight's card face stays pending.
    await act(async () => { fireEvent.load(tileLoad); });
    expect(faceLoaders()).toHaveLength(1);
    expect(onLanded).not.toHaveBeenCalled();

    const previous = usePreferencesStore.getState().animationSpeedMultiplier;
    try {
      usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
      act(() => cancelPresentationTails());
      expect(onLanded).toHaveBeenCalledTimes(1);

      if (outcome === "face loads") {
        const faceRequest = faceLoaders()[0];
        if (!faceRequest) throw new Error("no face loader");
        await act(async () => { fireEvent.load(faceRequest); });
      } else {
        await advance(CARD_FLIGHT_FACE_READY_MAX_MS);
      }
      await frames(2);

      expect(classic).not.toHaveBeenCalled();
      expect(startCardFlight).not.toHaveBeenCalled();
      expect(flightRenders()).toHaveLength(0);
      expect(veiled(X)).toBe(false);
      expect(onLanded).toHaveBeenCalledTimes(1);
    } finally {
      usePreferencesStore.setState({ animationSpeedMultiplier: previous });
    }
  },
);

it("does not veil a back-only quiet flight if animation speed is now zero", async () => {
  const { present } = await readyLayer();
  canvas().getBoundingClientRect = () => new DOMRect(0, 0, 1024, 768);
  handCard(X);
  anchor({ "data-exile-pile": "1" }, 250, 600);
  const request: CardFlightSpec = {
    ...spec(X, { from: "Hand", to: "Exile", ownerId: 1 }),
    removal: {},
  };
  const previous = usePreferencesStore.getState().animationSpeedMultiplier;
  try {
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    present(request);
    expect(veiled(X)).toBe(false);
    await frames(2);
    expect(flightRenders()).toHaveLength(0);
  } finally {
    usePreferencesStore.setState({ animationSpeedMultiplier: previous });
  }
});

// CR 708.5: a player may look at a face-down permanent they control, so their
// own state carries its real name. The board still shows its back.
it.each([
  ["never loads the art of a face-down creature and plays the Classic hit once", true],
  ["loads the art of a face-up creature instead of falling back", false],
])("a spell's damage %s", async (_name, faceDown) => {
  const SHOCK = 20;
  const state = buildGameState({
    objects: buildObjectMap(
      gameObjectFactory.withId(X).named("Coral Trickster").creature(2, faceDown ? 2 : 1).onBattlefield()
        .params({ face_down: faceDown, display_visible_to_viewer: true }).build(),
      gameObjectFactory.withId(SHOCK).named("Shock").instant()
        .params({ zone: "Stack", color: ["Red"], display_visible_to_viewer: true }).build(),
    ),
    stack: [buildStackEntry({ id: SHOCK, source_id: SHOCK })],
  });
  const event = {
    type: "DamageDealt", data: { source_id: SHOCK, target: { Object: X }, amount: 2, is_combat: false },
  } as const;
  const hit = cardVfxSpecFor(event, {
    pre: state, post: state, stepEvents: [event], pace: 1, owningStepMs: 900, snapshotSeq: queuedSeq(),
  });
  if (!hit) throw new Error("the damage offered no strike");
  const { present } = await readyLayer();
  anchor({ "data-stack-entry": String(SHOCK) }, 600, 300);
  addFace(anchor({ "data-permanent-card": String(X) }, 300, 100));

  const classic = present(hit);
  await frames(2);

  expect(faceLoader("Coral Trickster") === null).toBe(faceDown);
  expect(classic).toHaveBeenCalledTimes(faceDown ? 1 : 0);
});

it("a knockback with no face plays the Classic one once and never hides the card", async () => {
  const { present } = await readyLayer();
  anchor({ "data-permanent-card": String(X) }, 40, 400);
  addFace(anchor({ "data-permanent-card": String(Y) }, 300, 400));

  const classic = present({
    kind: "knockback", objectId: Y, face: null, sourceId: X, amount: 3, pace: 1,
    owningStepMs: 900, startMs: performance.now(), impactDelayMs: 200,
  });
  const hidden = [veiled(Y)];
  for (let ms = 0; ms < 200 + HIT_S * 1000; ms += 100) {
    await advance(100);
    hidden.push(veiled(Y));
  }

  expect(classic).toHaveBeenCalledTimes(1);
  expect(hidden).not.toContain(true);
});
