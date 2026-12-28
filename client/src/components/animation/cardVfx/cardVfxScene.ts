// ─── Card VFX scene ───
// The shared WebGL overlay behind CardVfxLayer, loaded only through dynamic
// import so three.js stays out of the entry chunk. One renderer per layer
// mount, created by `initCardVfxScene` once the board is quiet, never
// per effect: mobile browsers cap live WebGL contexts.
//
// Every entry point that can run long — init, the frame loop, and the
// re-init after a context restore — is defined here, so a long-animation-frame
// entry attributes it to this chunk.

import {
  type BufferGeometry,
  type Material,
  MathUtils,
  Mesh,
  type Object3D,
  PerspectiveCamera,
  Points,
  Scene,
  SRGBColorSpace,
  Texture,
  WebGLRenderer,
} from "three";

import type { ManaColor, ObjectId } from "../../../adapter/types.ts";
import { resolveBack, type BackPresentation } from "../../../services/sleeves.ts";
import type { CardPose } from "./cardAnchors.ts";
import {
  type CardFlight,
  type CardFlightParams,
  type FlightBackImage,
  cardFlightKind,
  createCardFlight,
  createPlaceholderTexture,
  restingState,
} from "./cardFlight.ts";
import { type BoardSweepParams, boardSweepKind, createBoardSweep } from "./boardSweep.ts";
import { type CardBurnParams, cardBurnKind, createCardBurn } from "./cardBurn.ts";
import { type CardShatterParams, cardShatterKind, createCardShatter } from "./cardShatter.ts";
import {
  createDamageBlow,
  createDamageKnockback,
  createDamageStrike,
  type DamageBlowParams,
  type DamageHitParams,
  type DamageKnockbackParams,
  type DamageStrikeParams,
  damageStrikeKind,
} from "./damageStrike.ts";
import {
  type CounterChangeParams,
  createCounterChange,
  createLifeChange,
  type LifeChangeParams,
} from "./tallyEffects.ts";
import { type CounterRippleParams, counterRippleKind, createCounterRipple } from "./counterRipple.ts";
import { createExileDissolve, type ExileDissolveParams, exileDissolveKind } from "./exileDissolve.ts";
import { createLandingDust, landingDustKind } from "./landingDust.ts";
import { landingSpecFor } from "../../../animation/landingSpec.ts";
import { createQuietTurns, type QuietTurns } from "./quietTurns.ts";

/** One running effect. `update` draws a frame and returns whether it is still
 *  running; `dispose(silent)` frees it, and a silent dispose fires no
 *  completion callback (context loss, unmount, handoff). */
export interface SceneEffect {
  update(nowMs: number): boolean;
  /** Runs once the frame `update` prepared is on the canvas. */
  rendered?(): void;
  dispose(silent: boolean): void;
}

/** What the scene lends its effects. */
export interface EffectHost {
  readonly scene: Scene;
  /** The shared card back, uploaded once in init; `null` when none loaded. */
  readonly backTexture: Texture | null;
  readonly placeholderTexture: Texture;
  /** The canvas rect, read once per frame: DOM rects minus its origin are
   *  canvas-local CSS px. */
  canvasOrigin(): DOMRectReadOnly;
}

/** A kind of scene effect. `warmUp` returns meshes built exactly as its
 *  effects build them (geometry, material, bound textures) at every tier, so
 *  init compiles every program an effect can use before any effect runs. */
export interface SceneEffectKind {
  warmUp(host: EffectHost): Object3D[];
}

export const SCENE_EFFECT_KINDS: readonly SceneEffectKind[] = [
  cardFlightKind,
  landingDustKind,
  cardShatterKind,
  cardBurnKind,
  exileDissolveKind,
  damageStrikeKind,
  counterRippleKind,
  boardSweepKind,
];

const CAMERA_FOV_DEG = 28;

/** The warm-up stops waiting for the GPU's answer after this long and this many
 *  looks: some drivers never give one. A slow link takes long, too, so both are
 *  generous. */
export const ANSWER_MAX_MS = 5000;
export const ANSWER_MIN_LOOKS = 60;

function createAnswerLimit(): () => boolean {
  const until = performance.now() + ANSWER_MAX_MS;
  let looks = 0;
  return () => {
    looks += 1;
    return looks >= ANSWER_MIN_LOOKS && performance.now() >= until;
  };
}

/** Fits a perspective camera so the z = 0 plane maps 1:1 to CSS px, with
 *  world y = −(CSS y): a DOM rect places a mesh directly. */
export function fitPixelCamera(camera: PerspectiveCamera, w: number, h: number): void {
  const dist = h / 2 / Math.tan(MathUtils.degToRad(CAMERA_FOV_DEG / 2));
  camera.fov = CAMERA_FOV_DEG;
  camera.aspect = w / h;
  camera.position.set(w / 2, -h / 2, dist);
  camera.near = dist * 0.05;
  camera.far = dist * 4;
  camera.updateProjectionMatrix();
}

/** A card flight to start. `from` is the measured source; `null` continues the
 *  object's unreleased flight. `landingColors` tints the dust a battlefield
 *  landing kicks up at `full`; `null` is plain dust. */
export interface CardFlightRequest extends Omit<CardFlightParams, "from" | "back" | "startBack" | "endBack"> {
  from: CardPose | null;
  departureBack?: BackPresentation;
  arrivalBack?: BackPresentation;
  viewer: number | null;
  showOpponentsSleeves: boolean;
  departureLocalImage?: string;
  arrivalLocalImage?: string;
  landingColors: readonly ManaColor[] | null;
}

/** The permanent a board effect happens to. */
interface OnPermanent {
  objectId: ObjectId;
}
/** A shatter to start; the scene supplies the pixel ratio. */
export type CardBurnRequest = CardBurnParams & OnPermanent;
export type CardShatterRequest = Omit<CardShatterParams, "pixelRatio"> & OnPermanent;
/** A dissolve to start; the scene supplies the pixel ratio. */
export type ExileDissolveRequest = Omit<ExileDissolveParams, "pixelRatio"> & OnPermanent;
/** A struck permanent's hit; `atRest` when it takes over the veil of the
 *  board effect it replaces, so it shows the permanent until its impact. */
type DamageHitRequest = DamageHitParams & OnPermanent & { atRest: boolean };
/** A damage strike to start; a hit names the permanent it lands on. */
export type DamageStrikeRequest = Omit<DamageStrikeParams, "hit"> & { hit: DamageHitRequest | null };
/** A slam's struck permanent to rock back; it names the permanent it copies. */
export type DamageKnockbackRequest = DamageKnockbackParams & OnPermanent & { atRest: boolean };

export interface CardVfxScene {
  setPixelRatio(ratio: number): void;
  /** Builds a texture and uploads it now, so no effect frame uploads. */
  uploadFace(image: HTMLImageElement | HTMLCanvasElement): Texture;
  hasBack(): boolean;
  hasFlight(objectId: ObjectId): boolean;
  /** Starts a flight, handing off from the object's unreleased flight if it has
   *  one; a released (revealing or fading) flight is disposed and the new one
   *  starts from the source. Returns false when there is neither a source nor an
   *  unreleased flight. */
  startCardFlight(request: CardFlightRequest): boolean;
  /** Silently disposes the object's flight if it has released (is revealing or
   *  fading). A later presentation of the object supersedes its landing. */
  dropReleasedFlight(objectId: ObjectId): void;
  /** Board effects — a shatter, a dissolve, a strike's hit — happen to one
   *  permanent at a time: each silently disposes the permanent's running one,
   *  whose veil the new effect's completion then releases. */
  startShatter(request: CardShatterRequest): void;
  startBurn(request: CardBurnRequest): void;
  startDissolve(request: ExileDissolveRequest): void;
  startDamageStrike(request: DamageStrikeRequest): { u: number; v: number };
  /** A blow happens to no one permanent; its knockback is the struck one's. */
  startDamageBlow(request: DamageBlowParams): void;
  startDamageKnockback(request: DamageKnockbackRequest): void;
  /** A counter's ripple veils nothing: the countered spell's flight holds it. */
  startCounterRipple(request: CounterRippleParams): void;
  /** A sweep veils nothing: the permanents it reaches hold their own. */
  startBoardSweep(request: BoardSweepParams): void;
  /** Life and counter changes play over their surface and veil nothing. */
  startLifeChange(request: LifeChangeParams): void;
  startCounterChange(request: CounterChangeParams): void;
  releaseSleeveTexture(url: string): void;
  add(effect: SceneEffect): void;
  dispose(): void;
}

export interface CardVfxSceneCallbacks {
  /** The card back, already settled; `null` when no source loaded. */
  backImage: HTMLImageElement | null;
  /** Whether an effect already ran without the layer. */
  effectMissed(): boolean;
  /** The scene is warm: every program compiled and drawn once. */
  onReady(scene: CardVfxScene): void;
  /** Renderer creation or the warm-up threw; the overlay is unusable. */
  onFailed(): void;
  /** The context was lost; every running effect has been dropped silently. */
  onContextLost(): void;
  /** The context is back; `onReady` follows once the scene is warm again. */
  onContextRestored(): void;
}

function forget(effects: Map<ObjectId, SceneEffect>, effect: SceneEffect) {
  for (const [objectId, running] of effects) {
    if (running === effect) effects.delete(objectId);
  }
}

function uploadableTexture(image: HTMLImageElement | HTMLCanvasElement): Texture {
  const texture = new Texture(image);
  texture.colorSpace = SRGBColorSpace;
  texture.anisotropy = 4;
  texture.needsUpdate = true;
  return texture;
}

/** The meshes and point clouds under `root`. */
function drawablesOf(root: Object3D): Object3D[] {
  const drawables: Object3D[] = [];
  root.traverse((object) => {
    if (object instanceof Mesh || object instanceof Points) drawables.push(object);
  });
  return drawables;
}

class CardVfxSceneRuntime implements CardVfxScene, EffectHost {
  readonly scene = new Scene();
  readonly placeholderTexture = createPlaceholderTexture();
  readonly backTexture: Texture | null;
  private readonly camera = new PerspectiveCamera(CAMERA_FOV_DEG, 1, 1, 10000);
  private readonly active = new Set<SceneEffect>();
  private readonly flights = new Map<ObjectId, CardFlight>();
  private readonly boardEffects = new Map<ObjectId, SceneEffect>();
  private readonly resizeObserver: ResizeObserver;
  private warmUpObjects: Object3D[] | null = null;
  private turns: QuietTurns | null = null;
  private fencesSignal = true;
  private pixelRatio = 1;
  private origin: DOMRectReadOnly;
  private raf = 0;
  private sizeDirty = true;
  private contextLost = false;

  constructor(
    private readonly canvas: HTMLCanvasElement,
    private readonly renderer: WebGLRenderer,
    private readonly callbacks: CardVfxSceneCallbacks,
  ) {
    renderer.setClearColor(0x000000, 0);
    this.backTexture = callbacks.backImage ? uploadableTexture(callbacks.backImage) : null;
    this.origin = canvas.getBoundingClientRect();
    this.resizeObserver = new ResizeObserver(() => {
      this.sizeDirty = true;
    });
    this.resizeObserver.observe(canvas);
    canvas.addEventListener("webglcontextlost", this.handleContextLost);
    canvas.addEventListener("webglcontextrestored", this.handleContextRestored);
  }

  /** Warms the scene, then reports ready. Losing the context or disposing the
   *  scene ends the turns, and with them this run. */
  async start(turns: QuietTurns): Promise<void> {
    this.turns = turns;
    try {
      await this.prepare(turns);
    } catch (error) {
      // The context can be gone before its event says so, which ends this run.
      if (this.renderer.getContext().isContextLost()) return;
      console.error("card VFX warm-up failed", error);
      this.dispose();
      this.callbacks.onFailed();
      return;
    }
    this.endWarmUp();
    this.callbacks.onReady(this);
  }

  private endWarmUp() {
    this.turns?.dispose();
    this.turns = null;
  }

  // Compiles every registered effect's programs and draws them once on the
  // hidden canvas, so link cost never lands in an effect's frame. The warm-up
  // meshes are kept: three frees a program once no material uses it, and the
  // next effect would compile it again. They draw only here.
  //
  // Every wait ends in a quiet turn, and each turn draws one mesh: a
  // program's first draw asks for its link status, which blocks until the GPU
  // process has linked it. three's `compileAsync` cannot be used: its poll
  // throws once the renderer is disposed.
  private async prepare(turns: QuietTurns): Promise<void> {
    await turns.quiet();
    const gl = this.renderer.getContext() as WebGL2RenderingContext;
    this.applySize();
    if (!this.warmUpObjects) {
      this.warmUpObjects = SCENE_EFFECT_KINDS.flatMap((kind) => kind.warmUp(this));
      this.scene.add(...this.warmUpObjects);
    }
    for (const root of this.warmUpObjects) root.visible = false;
    const drawables = this.warmUpObjects.flatMap((root) => drawablesOf(root).map((object) => ({ root, object })));
    for (const { object } of drawables) {
      object.visible = false;
      object.frustumCulled = false;
    }
    if (this.backTexture) this.renderer.initTexture(this.backTexture);
    await this.gpuCaughtUp(gl, turns);

    const compile = (object: Object3D) => this.renderer.compile(object, this.camera, this.scene);
    // With the extension the browser links in parallel and tells when it is
    // done. Without it, one program links at a time: a queue of links would
    // delay the page's own frames in the GPU process.
    const parallel = gl.getExtension("KHR_parallel_shader_compile");
    if (parallel) {
      for (const { object } of drawables) {
        compile(object);
        await turns.quiet();
      }
      const linking = new Set((this.renderer.info.programs ?? []).map(({ program }) => program as WebGLProgram));
      let tooLong = createAnswerLimit();
      while (linking.size > 0) {
        await turns.quiet();
        for (const program of linking) {
          if (!gl.getProgramParameter(program, parallel.COMPLETION_STATUS_KHR)) continue;
          linking.delete(program);
          tooLong = createAnswerLimit();
        }
        if (tooLong()) break;
      }
    } else {
      compile(drawables[0].object);
      await this.gpuCaughtUp(gl, turns);
    }
    for (const [index, { root, object }] of drawables.entries()) {
      root.visible = object.visible = true;
      this.renderer.render(this.scene, this.camera);
      root.visible = object.visible = false;
      // Only now: the draw above waits for every program sent before it.
      const next = drawables[index + 1];
      if (next && !parallel) compile(next.object);
      await this.gpuCaughtUp(gl, turns);
    }
  }

  /** Waits, without blocking, for the first quiet turn in which the GPU has run
   *  everything sent so far. */
  private async gpuCaughtUp(gl: WebGL2RenderingContext, turns: QuietTurns): Promise<void> {
    const fence = this.fencesSignal ? gl.fenceSync(gl.SYNC_GPU_COMMANDS_COMPLETE, 0) : null;
    gl.flush();
    const tooLong = createAnswerLimit();
    for (;;) {
      await turns.quiet();
      if (!fence || gl.getSyncParameter(fence, gl.SYNC_STATUS) === gl.SIGNALED) break;
      if (tooLong()) {
        this.fencesSignal = false;
        break;
      }
    }
    if (fence) gl.deleteSync(fence);
  }

  private readonly handleContextLost = () => {
    this.contextLost = true;
    this.endWarmUp();
    cancelAnimationFrame(this.raf);
    this.raf = 0;
    for (const flight of this.flights.values()) flight.contextLost();
    this.disposeEffects();
    this.canvas.style.visibility = "hidden";
    this.callbacks.onContextLost();
  };

  // three re-creates its GL state in its own listener, registered first, so
  // the renderer is usable again here: re-warm it rather than make another.
  private readonly handleContextRestored = () => {
    this.contextLost = false;
    this.fencesSignal = true;
    this.callbacks.onContextRestored();
    void this.start(createQuietTurns(this.callbacks.effectMissed));
  };

  private readonly frame = (nowMs: number) => {
    this.raf = 0;
    if (this.sizeDirty) this.applySize();
    this.origin = this.canvas.getBoundingClientRect();
    for (const effect of this.active) {
      if (effect.update(nowMs)) continue;
      this.active.delete(effect);
      effect.dispose(false);
      forget(this.flights, effect);
      forget(this.boardEffects, effect);
    }
    this.renderer.render(this.scene, this.camera);
    for (const effect of this.active) effect.rendered?.();
    // Render only while something runs: an idle overlay requests no frame.
    const running = this.active.size > 0;
    this.canvas.style.visibility = running ? "visible" : "hidden";
    // An effect added during this frame has already asked for the next one.
    if (running && !this.raf) this.raf = requestAnimationFrame(this.frame);
  };

  private applySize() {
    const { width, height } = this.canvas.getBoundingClientRect();
    const w = Math.max(1, width);
    const h = Math.max(1, height);
    this.renderer.setSize(w, h, false);
    fitPixelCamera(this.camera, w, h);
    this.sizeDirty = false;
  }

  private disposeEffects() {
    for (const effect of this.active) effect.dispose(true);
    this.active.clear();
    this.flights.clear();
    this.boardEffects.clear();
  }

  canvasOrigin(): DOMRectReadOnly {
    return this.origin;
  }

  setPixelRatio(ratio: number) {
    this.pixelRatio = ratio;
    this.renderer.setPixelRatio(ratio);
  }

  uploadFace(image: HTMLImageElement | HTMLCanvasElement): Texture {
    const texture = uploadableTexture(image);
    this.renderer.initTexture(texture);
    return texture;
  }

  private readonly sleeveTextures = new Map<string, {
    element: HTMLImageElement;
    image: FlightBackImage["image"];
  }>();

  releaseSleeveTexture(url: string): void {
    const cached = this.sleeveTextures.get(url);
    if (!cached) return;
    this.sleeveTextures.delete(url);
    const { element, image } = cached;
    element.onload = null;
    element.onerror = null;
    element.removeAttribute("src");
    image.texture?.dispose();
    // Active flights share this image and use the regular back on the next frame.
    image.texture = null;
    image.loading = false;
  }

  private loadFlightBack(back: BackPresentation | undefined, viewer: number | null, showOpponents: boolean, localImage?: string): FlightBackImage | undefined {
    const src = resolveBack(back, viewer, showOpponents, localImage);
    if (!back || !src) return undefined;
    const presentation = { seat: back.seat, ...(src === localImage && { local: true as const }) };
    const cached = this.sleeveTextures.get(src);
    if (cached) return { ...presentation, image: cached.image };

    const element = new Image();
    const image: FlightBackImage["image"] = { loading: true, texture: null };
    this.sleeveTextures.set(src, { element, image });
    element.onload = () => {
      const texture = this.uploadFace(element);
      if (presentation.local) {
        // The flight shader uses the repeat factors to crop around the texture center.
        const sourceAspect = element.naturalWidth / element.naturalHeight;
        const sleeveAspect = 488 / 680;
        texture.repeat.set(Math.min(1, sleeveAspect / sourceAspect), Math.min(1, sourceAspect / sleeveAspect));
      }
      image.texture = texture;
      image.loading = false;
    };
    element.onerror = () => { image.loading = false; };
    element.src = src;
    return { ...presentation, image };
  }

  hasBack() {
    return this.backTexture !== null;
  }

  hasFlight(objectId: ObjectId) {
    return this.flights.get(objectId)?.isReleased() === false;
  }

  dropReleasedFlight(objectId: ObjectId) {
    const flight = this.flights.get(objectId);
    if (!flight?.isReleased()) return;
    this.active.delete(flight);
    // Already released and unveiled: nothing to complete.
    flight.dispose(true);
    this.flights.delete(objectId);
  }

  startCardFlight(request: CardFlightRequest): boolean {
    const { objectId } = request;
    const previous = this.flights.get(objectId);
    // A committed board flight already captured its own departure pose.
    // Other flights can hand off from an older unreleased copy.
    const handoff = !request.board && previous && !previous.isReleased() ? previous : undefined;
    const from = handoff?.currentState() ?? (request.from && restingState(request.from, request.flip, !request.board));
    if (!from) return false;
    const { departureBack, arrivalBack, viewer, showOpponentsSleeves, departureLocalImage, arrivalLocalImage, landingColors, ...params } = request;
    const canShowBack = params.draw || !params.front || params.flip !== "none" || from.flip !== 0;
    let startBack: FlightBackImage | undefined;
    let endBack: FlightBackImage | undefined;
    if (canShowBack) {
      if (handoff) {
        const inheritedBack = handoff.shownBack();
        if (inheritedBack && (inheritedBack.seat === viewer || (showOpponentsSleeves && !inheritedBack.local))) {
          startBack = inheritedBack;
        }
      } else {
        startBack = this.loadFlightBack(departureBack, viewer, showOpponentsSleeves, departureLocalImage);
      }
      endBack = this.loadFlightBack(arrivalBack, viewer, showOpponentsSleeves, arrivalLocalImage);
    }
    if (previous) {
      // One object, one flight.
      this.active.delete(previous);
      previous.dispose(true);
    }
    const dusty = request.route.to === "Battlefield" && request.tier === "full";
    const landsOnBoard = request.board?.mode === "resolve-permanent";
    const kickUpDust = (specks: number) => this.add(
      createLandingDust(this, flight.currentState(), landingColors, request.pace, this.pixelRatio, specks),
    );
    const flight = createCardFlight(this, {
      ...params,
      from,
      back: this.backTexture,
      startBack,
      endBack,
      // A board flight raises its dust as it touches down, any other as it is released.
      onTouchdown: (landing) => {
        if (dusty && landing.dust) kickUpDust(landing.specks);
      },
      onRelease: (reason) => {
        // Tokens and cards an effect puts onto the battlefield land here.
        if (reason === "land" && dusty && !landsOnBoard) {
          const landing = landingSpecFor(objectId);
          if (landing.dust) kickUpDust(landing.specks);
        }
        request.onRelease(reason);
      },
    });
    this.flights.set(objectId, flight);
    this.add(flight);
    return true;
  }

  startShatter({ objectId, ...request }: CardShatterRequest) {
    this.addBoardEffect(objectId, createCardShatter(this, { ...request, pixelRatio: this.pixelRatio }));
  }

  startBurn({ objectId, ...request }: CardBurnRequest) {
    this.addBoardEffect(objectId, createCardBurn(this, request));
  }

  startDissolve({ objectId, ...request }: ExileDissolveRequest) {
    this.addBoardEffect(objectId, createExileDissolve(this, { ...request, pixelRatio: this.pixelRatio }));
  }

  startDamageStrike(request: DamageStrikeRequest) {
    const { strike, hit, impact } = createDamageStrike(this, request);
    this.add(strike);
    if (hit && request.hit) {
      this.addBoardEffect(request.hit.objectId, hit);
      if (request.hit.atRest) hit.showAtRest();
    }
    return impact;
  }

  startDamageBlow(request: DamageBlowParams) {
    this.add(createDamageBlow(this, request));
  }

  startDamageKnockback({ objectId, atRest, ...request }: DamageKnockbackRequest) {
    const effect = createDamageKnockback(this, request);
    this.addBoardEffect(objectId, effect);
    if (atRest) effect.showAtRest();
  }

  startCounterRipple(request: CounterRippleParams) {
    this.add(createCounterRipple(this, request));
  }

  startBoardSweep(request: BoardSweepParams) {
    this.add(createBoardSweep(this, request));
  }

  startLifeChange(request: LifeChangeParams) {
    this.add(createLifeChange(this, request));
  }

  startCounterChange(request: CounterChangeParams) {
    this.add(createCounterChange(this, request));
  }

  private addBoardEffect(objectId: ObjectId, effect: SceneEffect) {
    const previous = this.boardEffects.get(objectId);
    if (previous) {
      this.active.delete(previous);
      previous.dispose(true);
    }
    this.boardEffects.set(objectId, effect);
    this.add(effect);
  }

  add(effect: SceneEffect) {
    this.active.add(effect);
    if (!this.raf && !this.contextLost) this.raf = requestAnimationFrame(this.frame);
  }

  dispose() {
    this.endWarmUp();
    // Detach first: forceContextLoss dispatches `webglcontextlost` on the
    // canvas, which must not run the loss path after unmount.
    this.canvas.removeEventListener("webglcontextlost", this.handleContextLost);
    this.canvas.removeEventListener("webglcontextrestored", this.handleContextRestored);
    this.resizeObserver.disconnect();
    cancelAnimationFrame(this.raf);
    this.raf = 0;
    this.disposeEffects();
    const geometries = new Set<BufferGeometry>();
    const materials = new Set<Material>();
    for (const object of this.warmUpObjects ?? []) {
      object.traverse((child) => {
        if (!(child instanceof Mesh) && !(child instanceof Points)) return;
        geometries.add(child.geometry);
        for (const material of Array.isArray(child.material) ? child.material : [child.material]) materials.add(material);
      });
    }
    for (const geometry of geometries) geometry.dispose();
    for (const material of materials) material.dispose();
    this.placeholderTexture.dispose();
    this.backTexture?.dispose();
    for (const url of this.sleeveTextures.keys()) this.releaseSleeveTexture(url);
    this.scene.clear();
    this.warmUpObjects = null;
    this.renderer.dispose();
    this.renderer.forceContextLoss();
  }
}

/** Creates the one renderer in the first quiet turn, then warms it; a creation
 *  failure is final. Returns how to end it all, at any moment: the scene if it
 *  exists, else the wait for it. */
export function initCardVfxScene(canvas: HTMLCanvasElement, callbacks: CardVfxSceneCallbacks): () => void {
  let runtime: CardVfxSceneRuntime | null = null;
  const turns = createQuietTurns(callbacks.effectMissed);
  void turns.quiet().then(() => {
    let renderer: WebGLRenderer;
    try {
      renderer = new WebGLRenderer({ canvas, alpha: true, antialias: false, powerPreference: "low-power" });
    } catch {
      turns.dispose();
      callbacks.onFailed();
      return;
    }
    runtime = new CardVfxSceneRuntime(canvas, renderer, callbacks);
    void runtime.start(turns);
  });
  return () => {
    if (runtime) runtime.dispose();
    else turns.dispose();
  };
}
