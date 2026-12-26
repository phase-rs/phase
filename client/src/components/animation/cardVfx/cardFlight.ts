// ─── Card flight ───
// A card lifted off one surface and set down on another, drawn on the shared
// overlay. The look and motion port the approved Play lab (`fly()`): a bowed
// path, a height curve per profile, tilt toward the viewer and lean into the
// direction of travel, an optional back-to-front flip, and a drop shadow at
// the `full` tier. The target is re-measured every frame; the flight lands
// only on the object's own node, once that node has stopped moving.

import {
  DataTexture,
  DoubleSide,
  MathUtils,
  Mesh,
  PlaneGeometry,
  Quaternion,
  ShaderMaterial,
  type Texture,
  Vector2,
  Vector3,
} from "three";

import type { ObjectId } from "../../../adapter/types.ts";
import type { VfxQuality } from "../../../animation/types.ts";
import { boardFlightFrame, boardFlightMs, boardFlightWashAmount, BOARD_LAND_PRESS_MS, type BoardFlightWash } from "../../../animation/boardMotion.ts";
import { DRAW_FLIGHT_MS, FAN_SETTLE_MAX_MS } from "../../../animation/cardFlightTiming.ts";
import { reportGrowFallback, type GrowFallbackReason } from "../../../animation/growDeparture.ts";
import { growWaitEndMs, TEXT_GONE_AT } from "../../../animation/growMotion.ts";
import {
  DRAW_RETARGET_MS,
  type DrawApproachState,
  drawFlightDurationMs,
  INITIAL_DRAW_APPROACH,
  recordDrawRelease,
  stepDrawApproach,
} from "../../../animation/drawApproach.ts";
import { CARD_ASPECT } from "../../../constants/ui.ts";
import { landingSpecFor, type LandingSpec } from "../../../animation/landingSpec.ts";
import type { Aim, CardPose } from "./cardAnchors.ts";
import type { CardFlightRoute, CommittedBoardFlight, FlightDestination, QuietFlightDrain, RippleLook } from "./cardFlightSpecs.ts";
import type { EffectHost, SceneEffect, SceneEffectKind } from "./cardVfxScene.ts";
import { createGrowTile, type GrowTile } from "./growTile.ts";
import { ROUNDED_BOX_GLSL } from "./glslChunks.ts";

/** The tiers that mount the overlay; `minimal` never does. */
export type CardVfxTier = Exclude<VfxQuality, "minimal">;

/** Which way the card turns over in flight. */
export type FlightFlip = "none" | "toFront" | "toBack";

export type FlightRelease = "land" | "abandon";

export const CAST_FLIGHT_MS = 440;
export const RESOLVE_FLIGHT_MS = 420;
export { DRAW_FLIGHT_MS } from "../../../animation/cardFlightTiming.ts";
export const SETTLE_MS = 150;
/** A rebased leg lasts at least this fraction of the route's flight time. */
export const REBASE_MIN_FRACTION = 0.6;
/** A hold hovers above the source by this fraction of the card's height. */
export const HOLD_RISE_FRACTION = 0.5;
/** An own node that moved less than this since the previous frame is stationary. */
export const LAND_STATIONARY_PX = 0.5;
export const LAND_STATIONARY_WAIT_MAX_MS = 300;
/** An own node whose accumulated opacity changed less than this since the
 *  previous frame is stationary in opacity; a fall past it during a reveal
 *  means the node is fading out. */
export const LAND_STATIONARY_OPACITY = 0.002;
/** After release, the card stays drawn on its node for at most this long while
 *  the node's face image loads. Not scaled by pace: image fetch and decode
 *  latency does not change with animation speed. */
export const LAND_REVEAL_WAIT_MAX_MS = 400;
export const CARD_FLIGHT_MAX_AWAIT_MS = 4000;
const SLEEVE_READY_MAX_MS = 100;
export const ABANDON_FADE_MS = 150;
export const LANDING_CROSSFADE_MS = 150;
/** Frames after the engine commit on which a missing own node abandons. */
export const ABSENT_FRAMES_AFTER_COMMIT = 2;
/** A target within this of the card aspect is a full-card slot. */
export const FULL_CARD_ASPECT_TOLERANCE = 0.05;

const PEAK_PX = 170;
const PANEL_PEAK_FRACTION = 0.65;
const TILT_RAD = MathUtils.degToRad(14);
const LEAN_RAD = MathUtils.degToRad(9);
const BOW_FRACTION = 0.16;
const BOW_MAX_PX = 90;
const RADIUS_FRACTION = 0.046;
const SETTLE_SQUASH = 0.028;
const LAND_XY_AT = 0.72;
const LAND_PEAK_AT = 0.36;
const FLIP_FROM = 0.12;
const FLIP_TO = 0.72;

/** `panel`: lift and set down on a UI surface (stack, a pile, a hand). `land`:
 *  glide until over the slot, then drop onto the board and settle. */
export type FlightCurve = "panel" | "land";

export interface FlightProfile {
  curve: FlightCurve;
  durationMs: number;
}

/** How a flight moves, by the zone it lands in. */
export const FLIGHT_PROFILES: Record<FlightDestination, FlightProfile> = {
  Stack: { curve: "panel", durationMs: CAST_FLIGHT_MS },
  Battlefield: { curve: "land", durationMs: RESOLVE_FLIGHT_MS },
  Graveyard: { curve: "panel", durationMs: RESOLVE_FLIGHT_MS },
  Hand: { curve: "panel", durationMs: DRAW_FLIGHT_MS },
  Library: { curve: "panel", durationMs: RESOLVE_FLIGHT_MS },
  Exile: { curve: "panel", durationMs: RESOLVE_FLIGHT_MS },
  Command: { curve: "panel", durationMs: RESOLVE_FLIGHT_MS },
};

/** A card pose in flight: height above the table, how far the tilt and lean
 *  are applied, and the turn about the card's vertical axis (0 = front up). */
export interface FlightState extends CardPose {
  z: number;
  bump: number;
  flip: number;
}

export interface FlightFrame extends FlightState {
  quaternion: Quaternion;
  /** The in-plane rotation alone, which the shadow follows. */
  planar: Quaternion;
}

const X_AXIS = new Vector3(1, 0, 0);
const Y_AXIS = new Vector3(0, 1, 0);
const Z_AXIS = new Vector3(0, 0, 1);

const clamp01 = (x: number) => Math.min(Math.max(x, 0), 1);
const smooth = (a: number, b: number, x: number) => {
  const t = clamp01((x - a) / (b - a));
  return t * t * (3 - 2 * t);
};
const easeInOutCubic = (t: number) => (t < 0.5 ? 4 * t * t * t : 1 - (-2 * t + 2) ** 3 / 2);
const easeOutCubic = (t: number) => 1 - (1 - t) ** 3;
const easeOutQuad = (t: number) => 1 - (1 - t) ** 2;
const lerp = (a: number, b: number, t: number) => a + (b - a) * t;

function flipAngle(flip: FlightFlip, end: boolean): number {
  switch (flip) {
    case "none":
      return 0;
    case "toFront":
      return end ? 0 : Math.PI;
    case "toBack":
      return end ? Math.PI : 0;
  }
}

/** The largest card-aspect box inside `pose`, centred (contain fit). */
export function fitCardAspect(pose: CardPose): CardPose {
  return pose.w / pose.h > CARD_ASPECT
    ? { ...pose, w: pose.h * CARD_ASPECT }
    : { ...pose, h: pose.w / CARD_ASPECT };
}

/** A card lying on `pose`, turned as `flip` starts. */
export function restingState(pose: CardPose, flip: FlightFlip, fit = true): FlightState {
  return { ...(fit ? fitCardAspect(pose) : pose), z: 0, bump: 0, flip: flipAngle(flip, false) };
}

/** The pose `t` of the way along a leg from `from` to `to`. Pure, so every
 *  frame is re-derived from the live target: a moving target bends the path
 *  rather than restarting it. */
export function flightPose(
  curve: FlightCurve,
  t: number,
  from: FlightState,
  to: CardPose,
  targetFlip: number,
): FlightFrame {
  // The path bows toward the top of the screen, like a card lifted and tossed.
  const dx = to.x - from.x;
  const dy = to.y - from.y;
  const dist = Math.hypot(dx, dy) || 1;
  let px = -dy / dist;
  let py = dx / dist;
  if (py > 0) {
    px = -px;
    py = -py;
  }
  const bow = Math.min(dist * BOW_FRACTION, BOW_MAX_PX);
  const cx = (from.x + to.x) / 2 + px * bow;
  const cy = (from.y + to.y) / 2 + py * bow;
  const bez = (e: number): [number, number] => {
    const u = 1 - e;
    return [u * u * from.x + 2 * u * e * cx + e * e * to.x, u * u * from.y + 2 * u * e * cy + e * e * to.y];
  };
  const peak = PEAK_PX * (curve === "land" ? 1 : PANEL_PEAK_FRACTION) * Math.min(1, 0.35 + dist / 500);

  let exy: number;
  let lift: number;
  switch (curve) {
    case "land":
      // Reach the air above the slot, then fall onto it.
      exy = easeOutCubic(Math.min(t / LAND_XY_AT, 1));
      lift = t < LAND_PEAK_AT
        ? peak * easeOutQuad(t / LAND_PEAK_AT)
        : peak * (1 - ((t - LAND_PEAK_AT) / (1 - LAND_PEAK_AT)) ** 2);
      break;
    case "panel":
      exy = easeInOutCubic(t);
      lift = peak * Math.sin(Math.PI * t);
      break;
  }

  const [x, y] = bez(exy);
  const [x2, y2] = bez(Math.min(exy + 0.01, 1));
  // A leg that starts in the air (a rebase or handoff) carries its height,
  // tilt and turn in and blends them out, so the switch has no jump.
  const z = lift + from.z * (1 - exy);
  const bump = from.bump * (1 - t) + (1 - from.bump) * Math.sin(Math.PI * t);
  const flip = lerp(from.flip, targetFlip, smooth(FLIP_FROM, FLIP_TO, t));
  const angleDeg = lerp(from.angleDeg, to.angleDeg, exy);

  const planar = new Quaternion().setFromAxisAngle(Z_AXIS, -MathUtils.degToRad(angleDeg));
  const tilt = new Quaternion().setFromAxisAngle(X_AXIS, TILT_RAD * bump);
  const turn = new Quaternion().setFromAxisAngle(Y_AXIS, flip);
  // Lean the leading edge down along the direction of travel (world is y-up).
  const vx = x2 - x;
  const vy = -(y2 - y);
  const vl = Math.hypot(vx, vy);
  const leanAxis = vl > 1e-4 ? new Vector3(-vy / vl, vx / vl, 0) : Y_AXIS;
  const quaternion = new Quaternion()
    .setFromAxisAngle(leanAxis, LEAN_RAD * bump)
    .multiply(planar)
    .multiply(tilt)
    .multiply(turn);

  return {
    x,
    y,
    z,
    w: lerp(from.w, to.w, exy),
    h: lerp(from.h, to.h, exy),
    angleDeg,
    bump,
    flip,
    quaternion,
    planar,
  };
}

// One card: a unit plane scaled to the card, front and back textures, lit
// relative to rest so a flat card matches its DOM twin exactly. The plane is
// flat (scale z = 1), so the model matrix maps its normal exactly.
const cardVert = /* glsl */ `
  varying vec2 vUv; varying vec3 vN;
  void main() {
    vUv = uv;
    vN = normalize(mat3(modelMatrix) * normal);
    gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0);
  }`;
// A washed card (a countered spell) runs pale toward `uWashTint`, its ink
// rippling while the wash runs through it.
const cardFrag = /* glsl */ `
  uniform sampler2D uFront, uBack; uniform vec2 uSize; uniform float uRadius, uAlpha, uWash, uWashTime;
  uniform vec3 uWashTint;
  uniform float uDrain;
  uniform vec2 uFrontCrop, uBackCrop;
  varying vec2 vUv; varying vec3 vN;
  ${ROUNDED_BOX_GLSL}
  void main() {
    vec2 p = (vUv - 0.5) * uSize;
    float edge = clamp(0.5 - roundedBox(p, uSize * 0.5, uRadius), 0.0, 1.0);
    if (edge <= 0.0) discard;
    vec2 c = vUv - 0.5;
    float d = length(c);
    vec2 uv = vUv + c / max(d, 0.001) * sin(d * 70.0 - uWashTime * 16.0) * 0.004 * uWash * (1.0 - uWash) * 4.0;
    vec3 n = gl_FrontFacing ? vN : -vN;
    vec2 frontUv = (uv - 0.5) * uFrontCrop + 0.5;
    vec2 backUv = (vec2(1.0 - uv.x, uv.y) - 0.5) * uBackCrop + 0.5;
    vec3 col = gl_FrontFacing ? texture2D(uFront, frontUv).rgb : texture2D(uBack, backUv).rgb;
    float luma = dot(col, vec3(0.299, 0.587, 0.114));
    col = mix(col, mix(vec3(luma), uWashTint, 0.55) * 0.5 + uWashTint * 0.45, uWash * 0.8);
    col = mix(col, vec3(luma * 0.8), uDrain);
    vec3 L = normalize(vec3(-0.35, 0.55, 0.76));
    vec3 H = normalize(L + vec3(0.0, 0.0, 1.0));
    float shade = 1.0 + 0.55 * (dot(n, L) - L.z);
    float spec = max(pow(max(dot(n, H), 0.0), 40.0) - pow(H.z, 40.0), 0.0) * 0.45;
    gl_FragColor = vec4(col * clamp(shade, 0.35, 1.4) + spec, edge * uAlpha);
    #include <colorspace_fragment>
  }`;
const shadowFrag = /* glsl */ `
  uniform vec2 uSize; uniform float uRadius, uBlur, uAlpha;
  varying vec2 vUv;
  ${ROUNDED_BOX_GLSL}
  void main() {
    vec2 p = (vUv - 0.5) * (uSize + 2.0 * uBlur);
    float d = roundedBox(p, uSize * 0.5, uRadius);
    gl_FragColor = vec4(0.0, 0.0, 0.0, uAlpha * (1.0 - smoothstep(-uBlur, uBlur, d)));
  }`;
const plainVert = /* glsl */ `
  varying vec2 vUv;
  void main() { vUv = uv; gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0); }`;

const UNIT_PLANE = new PlaneGeometry(1, 1);

// The flight and its warm-up build meshes through these same factories, so
// three's program cache keys match and no flight compiles a program.
function createCardMesh(front: Texture, back: Texture, alpha: number): Mesh<PlaneGeometry, ShaderMaterial> {
  const mesh = new Mesh(
    UNIT_PLANE,
    new ShaderMaterial({
      vertexShader: cardVert,
      fragmentShader: cardFrag,
      transparent: true,
      side: DoubleSide,
      uniforms: {
        uFront: { value: front },
        uBack: { value: back },
        uFrontCrop: { value: front.repeat },
        uBackCrop: { value: back.repeat },
        uSize: { value: new Vector2(1, 1) },
        uRadius: { value: RADIUS_FRACTION },
        uAlpha: { value: alpha },
        uWash: { value: 0 },
        uWashTime: { value: 0 },
        uDrain: { value: 0 },
        uWashTint: { value: new Vector3() },
      },
    }),
  );
  mesh.renderOrder = 2;
  mesh.frustumCulled = false;
  return mesh;
}

function createShadowMesh(): Mesh<PlaneGeometry, ShaderMaterial> {
  const mesh = new Mesh(
    UNIT_PLANE,
    new ShaderMaterial({
      vertexShader: plainVert,
      fragmentShader: shadowFrag,
      transparent: true,
      depthWrite: false,
      depthTest: false,
      uniforms: {
        uSize: { value: new Vector2() },
        uRadius: { value: RADIUS_FRACTION },
        uBlur: { value: 2 },
        uAlpha: { value: 0 },
      },
    }),
  );
  mesh.renderOrder = 0;
  mesh.frustumCulled = false;
  return mesh;
}

/** A 1×1 texture a warm-up card binds when no card back could be loaded. */
export function createPlaceholderTexture(): Texture {
  const texture = new DataTexture(new Uint8Array([0, 0, 0, 255]), 1, 1);
  texture.needsUpdate = true;
  return texture;
}

export const cardFlightKind: SceneEffectKind = {
  // Every tier's meshes, textured as a flight textures them. The warm-up card
  // draws fully transparent, so the warm-up frame leaves nothing to see.
  warmUp(host: EffectHost) {
    const texture = host.backTexture ?? host.placeholderTexture;
    const card = createCardMesh(texture, texture, 0);
    card.name = "card-flight-warmup";
    const shadow = createShadowMesh();
    shadow.name = "card-shadow-warmup";
    return [card, shadow];
  },
};

/** The tint a washed card runs toward, by the ripple that washed it. */
const WASH_TINTS: Record<RippleLook, [number, number, number]> = {
  water: [0.72, 0.85, 0.94],
  pale: [0.88, 0.88, 0.86],
};

/** A permanent's surface redrawn as a texture, and where it lies. */
export interface BoardSurface {
  pose: CardPose;
  surface: Texture;
  radius: number;
}

export interface FlightBackImage {
  seat: number;
  local?: true;
  image: { loading: boolean; texture: Texture | null };
}

export interface CardFlightParams {
  objectId: ObjectId;
  route: CardFlightRoute;
  from: FlightState;
  /** The face texture, owned by the flight; `null` shows the back on both sides. */
  front: Texture | null;
  back: Texture | null;
  startBack?: FlightBackImage;
  endBack?: FlightBackImage;
  flip: FlightFlip;
  pace: number;
  /** How long the card waits, resting on its source, before it leaves. */
  delayMs: number;
  /** A countered spell's wash; `null` for any other flight. */
  wash: BoardFlightWash | null;
  drain?: QuietFlightDrain;
  board?: Pick<CommittedBoardFlight, "mode" | "timing" | "signal" | "complete" | "onFirstFrame" | "growMember">;
  /** A board flight stopped by a lost context: Classic takes it over. */
  onContextLost?: () => void;
  cancelled?: () => boolean;
  /** The board surface of the permanent it leaves, owned by the flight: the
   *  card rests as that copy until it leaves. `null` rests as the card. */
  rest: BoardSurface | null;
  tier: CardVfxTier;
  aim: (origin: DOMRectReadOnly) => Aim;
  /** Whether the engine has committed the state this flight moves to. */
  committed: () => boolean;
  onRelease: (reason: FlightRelease) => void;
  /** A permanent's board flight reached the end of its travel; called once. */
  onTouchdown?: (landing: LandingSpec) => void;
  /** Draws wait at the projected fan for commit; disposal settles their tail. */
  draw?: { cancelled: () => boolean; faceWithdrawn?: () => boolean; dispose: (cancelled: boolean) => void };
}

export interface CardFlight extends SceneEffect {
  readonly objectId: ObjectId;
  /** The pose last drawn, where a handoff continues from. */
  currentState(): FlightState;
  /** The custom back currently bound to the card. */
  shownBack(): FlightBackImage | undefined;
  /** True from the release frame on (revealing or fading), false while the
   *  card is still flying or settling. */
  isReleased(): boolean;
  /** The context was lost while this flight was active. */
  contextLost(): void;
}

type AimKey = HTMLElement | "remembered" | "hold";

const aimKey = (aim: Aim): AimKey =>
  aim.kind === "hold" ? "hold" : aim.el ?? "remembered";

interface Leg {
  start: FlightState;
  startMs: number;
  durationMs: number;
  aimKey: AimKey;
}

type FlightPhase =
  | { kind: "flying" }
  | { kind: "settling"; startMs: number; frame: FlightFrame }
  | { kind: "fading"; startMs: number; durationMs: number; frame: FlightFrame }
  // Released and unveiled, but still drawn opaque on the own node until its
  // face image has settled; `then` says how the card leaves.
  | { kind: "revealing"; sinceMs: number; then: "dispose" | "crossfade"; baseOpacity: number | null };

class CardFlightEffect implements CardFlight {
  readonly objectId: ObjectId;
  private readonly card: Mesh<PlaneGeometry, ShaderMaterial>;
  private rest: Mesh<PlaneGeometry, ShaderMaterial> | null = null;
  private restPose: CardPose | null = null;
  private readonly shadow: Mesh<PlaneGeometry, ShaderMaterial> | null;
  private readonly profile: FlightProfile;
  private readonly targetFlip: number;
  private readonly holdPose: CardPose;
  private state: FlightState;
  private phase: FlightPhase = { kind: "flying" };
  private flightStartMs: number | null = null;
  private boardStartMs: number | undefined;
  private landing: LandingSpec | null = null;
  private touchedDown = false;
  private drainStartMs: number | null = null;
  private leg: Leg | null = null;
  private reachedMidpoint = false;
  private readonly startBack: FlightBackImage | undefined;
  private readonly endBack: FlightBackImage | undefined;
  private absentAfterCommit = 0;
  private arrivedMs: number | null = null;
  private previousAim: { key: AimKey; pose: CardPose; opacity: number | null } | null = null;
  private drawApproach: DrawApproachState | null = null;
  private drawLastMs: number | null = null;
  private drawRetarget: { delta: CardPose; sinceMs: number } | null = null;
  private previousDrawTarget: CardPose | null = null;
  private handedOff = false;
  private boardReleased = false;
  private firstFrameDrawn = false;
  /** `undefined` before preparation; `null` when the card does not grow. */
  private grow: GrowTile | null | undefined;
  private readonly stopGrowWatch: (() => void) | undefined;
  private growWaitUntilMs: number | undefined;
  private growFallbackReported = false;
  /** The flight time of the last frame the grow picture drew; negative while it is hidden. */
  private growPaintedT = -1;
  /** The last board frame, for finishing the landing from a lost context. */
  private lastBoardFrame: FlightFrame | null = null;

  constructor(
    private readonly host: EffectHost,
    private readonly params: CardFlightParams,
  ) {
    this.objectId = params.objectId;
    this.profile = FLIGHT_PROFILES[params.route.to];
    this.targetFlip = flipAngle(params.flip, true);
    this.state = params.from;
    this.holdPose = { ...params.from, y: params.from.y - params.from.h * HOLD_RISE_FRACTION };
    this.startBack = params.startBack;
    this.endBack = params.endBack;
    const back = this.startBack?.image.texture ?? params.back ?? host.placeholderTexture;
    this.card = createCardMesh(params.front ?? back, back, 1);
    this.card.name = "card-flight";
    if (params.wash) this.card.material.uniforms.uWashTint.value.set(...WASH_TINTS[params.wash.look]);
    host.scene.add(this.card);
    if (params.tier === "full") {
      this.shadow = createShadowMesh();
      this.shadow.name = "card-shadow";
      host.scene.add(this.shadow);
    } else {
      this.shadow = null;
    }
    if (params.rest) this.restOn(params.rest, back);
    let sleevesLoading = false;
    this.stopGrowWatch = params.board?.growMember?.watch((now) => {
      sleevesLoading = !this.sleevesReady(now);
      if (sleevesLoading) return "wait";
      return this.startGrow()?.poll() ?? "today";
    }, () => ({
      objectId: this.objectId,
      reason: sleevesLoading ? "sleeves-loading" : this.grow?.reason?.() ?? "ineligible",
    }));
    if (params.board?.mode === "resolve-permanent") {
      params.board.signal.addEventListener("abort", this.cancelGrow, { once: true });
    }
  }

  // A permanent's tile can be shaped nothing like its card (an art crop), so
  // while it waits it rests as a copy of the tile, and turns into the card as
  // it leaves.
  private restOn({ pose, surface, radius }: BoardSurface, back: Texture) {
    const rest = createCardMesh(surface, back, 1);
    rest.name = "card-flight-rest";
    rest.position.set(pose.x, -pose.y, 0);
    rest.rotation.z = -MathUtils.degToRad(pose.angleDeg);
    rest.scale.set(pose.w, pose.h, 1);
    rest.material.uniforms.uSize.value.set(pose.w, pose.h);
    rest.material.uniforms.uRadius.value = radius;
    this.host.scene.add(rest);
    this.rest = rest;
    this.restPose = pose;
    this.card.visible = false;
  }

  private leaveRest() {
    const { rest } = this;
    if (!rest) return;
    this.host.scene.remove(rest);
    rest.material.dispose();
    this.params.rest?.surface.dispose();
    this.rest = null;
    this.restPose = null;
    this.card.visible = true;
  }

  currentState(): FlightState {
    return this.state;
  }

  shownBack(): FlightBackImage | undefined {
    const back = this.reachedMidpoint ? this.endBack : this.startBack;
    return back?.image.texture && this.card.material.uniforms.uBack.value === back.image.texture
      ? back
      : undefined;
  }

  private updateBack() {
    const image = this.reachedMidpoint ? this.endBack : this.startBack;
    const back = image?.image.texture ?? this.params.back ?? this.host.placeholderTexture;
    const uniforms = this.card.material.uniforms;
    uniforms.uBack.value = back;
    uniforms.uBackCrop.value = back.repeat;
    if (!this.params.front) {
      uniforms.uFront.value = back;
      uniforms.uFrontCrop.value = back.repeat;
    }
    if (this.rest) {
      this.rest.material.uniforms.uBack.value = back;
      this.rest.material.uniforms.uBackCrop.value = back.repeat;
    }
  }

  isReleased(): boolean {
    if (this.params.board?.signal.aborted) return true;
    switch (this.phase.kind) {
      case "flying":
      case "settling":
        return false;
      case "fading":
      case "revealing":
        return true;
    }
  }

  contextLost() {
    const board = this.params.board;
    if (!board || this.handedOff || board.signal.aborted || this.phase.kind !== "flying") return;
    this.handedOff = true;
    // Once the grow picture has faded the printed text, Classic would flash
    // the full card back: finish the landing on the picture instead.
    const frame = this.lastBoardFrame;
    if (this.grow && this.growPaintedT >= TEXT_GONE_AT && frame) {
      this.grow.finish();
      this.release("land", { kind: "fading", startMs: 0, durationMs: 0, frame });
      return;
    }
    this.params.onContextLost?.();
  }

  update(nowMs: number): boolean {
    if (this.params.board?.signal.aborted || this.params.draw?.cancelled() || this.params.cancelled?.()) return false;
    if (this.params.front && this.params.draw?.faceWithdrawn?.()) {
      this.params.front.dispose();
      this.params.front = null;
    }
    this.flightStartMs ??= this.params.board?.timing?.leaveAtMs ?? (nowMs + this.params.delayMs);
    const { drain } = this.params;
    if (drain) {
      this.drainStartMs ??= nowMs + drain.delayMs;
      const amount = clamp01((nowMs - this.drainStartMs) / drain.durationMs);
      this.card.material.uniforms.uDrain.value = amount;
      if (this.rest) this.rest.material.uniforms.uDrain.value = amount;
    }
    this.applyWash(nowMs);
    this.updateBack();
    const { pace } = this.params;
    switch (this.phase.kind) {
      case "revealing":
        return this.reveal(nowMs, this.phase);
      case "fading": {
        const alpha = this.phase.durationMs > 0 ? 1 - (nowMs - this.phase.startMs) / this.phase.durationMs : 0;
        if (alpha <= 0) return false;
        this.draw(this.phase.frame, 1, alpha);
        return true;
      }
      case "settling": {
        const s = Math.min((nowMs - this.phase.startMs) / (SETTLE_MS * pace), 1);
        this.draw(this.phase.frame, 1 - SETTLE_SQUASH * Math.sin(Math.PI * s), 1);
        if (s >= 1) this.release("land", { kind: "revealing", sinceMs: nowMs, then: "dispose", baseOpacity: null });
        return true;
      }
      case "flying": {
        if (this.boardStartMs !== undefined || (nowMs >= this.flightStartMs && this.sleevesReady(nowMs)
          && this.readyToDepart(nowMs, this.flightStartMs))) {
          this.leaveRest();
          return this.params.board ? this.flyBoard(nowMs, this.params.board.mode) : this.fly(nowMs, this.flightStartMs);
        }
        const face = this.params.front?.image;
        if (face instanceof HTMLImageElement && face.complete && face.naturalWidth > 0) {
          this.startGrow()?.poll("prepare");
        }
        // Staggered flights and flights waiting for sleeve art rest on their source.
        if (this.rest && this.restPose && drain) {
          const pose = this.restPose;
          const lift = this.liftAt(nowMs);
          const scale = 1 + drain.grow * lift;
          this.rest.position.y = -pose.y + drain.risePx * lift;
          this.rest.scale.set(pose.w * scale, pose.h * scale, 1);
          this.rest.material.uniforms.uSize.value.set(pose.w * scale, pose.h * scale);
        } else if (!this.rest) {
          const resting = flightPose(this.profile.curve, 0, this.state, this.state, this.state.flip);
          this.draw(this.lifted(resting, nowMs, 0), 1, 1);
        }
        return true;
      }
    }
  }

  private sleevesReady(now: number): boolean {
    return !(this.startBack?.image.loading || this.endBack?.image.loading)
      || (this.flightStartMs !== null && now >= this.flightStartMs + SLEEVE_READY_MAX_MS);
  }

  private readyToDepart(now: number, due: number): boolean {
    const { board } = this.params;
    const group = board?.growMember?.decide(now);
    const state = group ?? this.startGrow()?.poll() ?? "today";
    if (state === "wait") {
      if (group) return false;
      const deadline = board?.timing
        ? (board.timing.growWaitUntilMs ??= growWaitEndMs(due, now))
        : (this.growWaitUntilMs ??= growWaitEndMs(due, now));
      if (now < deadline) return false;
    }
    if (state !== "grow") {
      this.reportGrowFallback("ineligible", state === "wait");
      this.dropGrow();
    }
    return true;
  }

  private reportGrowFallback(reason: GrowFallbackReason, timedOut = false) {
    const { board } = this.params;
    if (board?.mode !== "resolve-permanent" || this.growFallbackReported) return;
    this.growFallbackReported = true;
    reportGrowFallback(this.objectId, board.growMember?.blocker() ?? {
      objectId: this.objectId, reason: this.grow?.reason?.() ?? reason, ...(timedOut && { timedOut: true }),
    });
  }

  // A permanent's card turns into its battlefield tile on the way, when the
  // picture it shows lines up with the tile.
  private startGrow(): GrowTile | null {
    if (this.grow === undefined) {
      const face = this.params.front?.image;
      this.grow = this.params.board?.mode === "resolve-permanent" && face instanceof HTMLImageElement
        ? createGrowTile(this.objectId, face)
        : null;
      const { from } = this.params;
      if (this.grow?.stage) {
        const origin = this.host.canvasOrigin();
        this.grow.stage({
          x: from.x + origin.left, y: from.y + origin.top, angleDeg: from.angleDeg,
          scaleX: 1, scaleY: 1, flip: 0, t: 0, progress: 0, from, toWidth: from.w,
        }, from.w * RADIUS_FRACTION);
      }
    }
    return this.grow;
  }

  private dropGrow() {
    this.grow?.dispose();
    this.grow = null;
    this.growPaintedT = -1;
  }

  private readonly cancelGrow = () => this.dropGrow();

  /** Board flights already have an authorized, committed destination. Use
   * the same low arc and set-down as Classic, not the uncommitted hold path. */
  private flyBoard(nowMs: number, mode: CommittedBoardFlight["mode"]): boolean {
    const { from, pace } = this.params;
    const aim = this.params.aim(this.host.canvasOrigin());
    if (aim.kind === "hold") return false;
    if (this.boardStartMs === undefined) {
      this.boardStartMs = nowMs;
      if (mode === "resolve-permanent") this.landing = landingSpecFor(this.objectId);
    }
    if (this.params.board?.timing) this.params.board.timing.startedAtMs ??= this.boardStartMs;
    const elapsed = nowMs - this.boardStartMs;
    const duration = boardFlightMs(mode) * pace;
    const pressMs = mode === "resolve-permanent" ? BOARD_LAND_PRESS_MS * pace : 0;
    const { t, progress, x, y, w, h, angleDeg, scaleX, scaleY, alpha } = boardFlightFrame(mode, from, aim.pose, elapsed, duration, pressMs, this.landing);
    if (!this.reachedMidpoint && t >= 0.5) {
      this.reachedMidpoint = true;
      this.updateBack();
    }
    const planar = new Quaternion().setFromAxisAngle(Z_AXIS, -MathUtils.degToRad(angleDeg));
    const flip = lerp(from.flip, this.targetFlip, smooth(FLIP_FROM, FLIP_TO, t));
    const frame = {
      x, y, w, h, z: 0, bump: 0, flip, angleDeg, planar,
      quaternion: planar.clone().multiply(new Quaternion().setFromAxisAngle(Y_AXIS, flip)),
    };
    this.state = frame;
    this.lastBoardFrame = frame;
    // Before the release below, so a frame that skips the whole press still touches down.
    if (this.landing && !this.touchedDown && elapsed >= duration) {
      this.touchedDown = true;
      this.params.onTouchdown?.(this.landing);
    }
    if (this.grow) {
      const origin = this.host.canvasOrigin();
      const painted = this.grow.paint({
        x: x + origin.left, y: y + origin.top, angleDeg, scaleX, scaleY, flip, t, progress, from, toWidth: aim.pose.w,
      });
      if (painted === "stale") {
        // The tile changed under the flight: end it as at touchdown-end.
        this.reportGrowFallback("tile-changed");
        this.dropGrow();
        this.release("land", { kind: "fading", startMs: nowMs, durationMs: 0, frame });
        return false;
      }
      this.card.visible = painted !== "drawn";
      this.growPaintedT = painted === "drawn" ? t : -1;
    }
    if (elapsed >= duration + pressMs) {
      // Release the commit owner's veil at landing, before dispose or any later reveal.
      this.grow?.finish();
      this.release("land", { kind: "fading", startMs: nowMs, durationMs: 0, frame });
      return false;
    }
    this.draw(frame, scaleX, alpha, scaleY);
    return true;
  }

  private applyWash(nowMs: number) {
    const { wash } = this.params;
    if (!wash) return;
    const uniforms = this.card.material.uniforms;
    uniforms.uWash.value = boardFlightWashAmount(nowMs, wash);
    uniforms.uWashTime.value = nowMs / 1000;
  }

  private liftAt(nowMs: number): number {
    const { drain } = this.params;
    if (!drain || this.drainStartMs === null) return 0;
    return Math.sin(clamp01((nowMs - this.drainStartMs) / drain.riseMs) * Math.PI / 2);
  }

  private lifted(frame: FlightFrame, nowMs: number, progress: number): FlightFrame {
    const { drain } = this.params;
    if (!drain) return frame;
    const lift = this.liftAt(nowMs) * (1 - progress);
    const scale = 1 + drain.grow * lift;
    return { ...frame, y: frame.y - drain.risePx * lift, w: frame.w * scale, h: frame.h * scale };
  }

  private fly(nowMs: number, flightStartMs: number): boolean {
    const { pace, draw } = this.params;
    const aim = this.params.aim(this.host.canvasOrigin());
    const key = aimKey(aim);
    const target = aim.kind === "hold" ? this.holdPose : draw ? aim.pose : fitCardAspect(aim.pose);
    const flightMs = this.profile.durationMs;
    const committed = this.params.committed();
    if (!this.leg) {
      this.leg = {
        start: this.state,
        startMs: nowMs,
        durationMs: (draw ? drawFlightDurationMs(flightMs) : flightMs) * pace,
        aimKey: key,
      };
      if (draw) {
        this.drawApproach = { ...INITIAL_DRAW_APPROACH };
        this.drawLastMs = nowMs;
      }
    } else if (key !== this.leg.aimKey) {
      if (draw) {
        // Keep the same leg: the card glides from the provisional slot to the
        // live own node instead of restarting its flight.
        const lastTarget = this.previousDrawTarget ?? target;
        this.drawRetarget = {
          delta: {
            x: lastTarget.x - target.x,
            y: lastTarget.y - target.y,
            w: lastTarget.w - target.w,
            h: lastTarget.h - target.h,
            angleDeg: lastTarget.angleDeg - target.angleDeg,
          },
          sinceMs: nowMs,
        };
        this.leg.aimKey = key;
      } else {
        // A new target element: a fresh leg from where the card is now.
        const elapsed = (nowMs - flightStartMs) / pace;
        const legMs = Math.max(REBASE_MIN_FRACTION * flightMs, flightMs - elapsed) * pace;
        this.leg = { start: this.state, startMs: nowMs, durationMs: legMs, aimKey: key };
      }
    }
    let t: number;
    if (draw) {
      const dtMs = Math.max(0, nowMs - (this.drawLastMs ?? nowMs));
      this.drawLastMs = nowMs;
      this.drawApproach = stepDrawApproach(
        this.drawApproach ?? { ...INITIAL_DRAW_APPROACH },
        dtMs,
        this.leg.durationMs,
        committed,
      );
      t = this.drawApproach.progress;
    } else {
      t = clamp01((nowMs - this.leg.startMs) / this.leg.durationMs);
    }
    if (!this.reachedMidpoint && t >= 0.5) {
      this.reachedMidpoint = true;
      this.updateBack();
    }
    let aimed = target;
    if (draw) {
      this.previousDrawTarget = target;
      if (this.drawRetarget) {
        const elapsed = nowMs - this.drawRetarget.sinceMs;
        if (elapsed >= DRAW_RETARGET_MS) this.drawRetarget = null;
        else {
          const remaining = 1 - easeOutCubic(clamp01(elapsed / DRAW_RETARGET_MS));
          const { delta } = this.drawRetarget;
          aimed = {
            x: target.x + delta.x * remaining,
            y: target.y + delta.y * remaining,
            w: target.w + delta.w * remaining,
            h: target.h + delta.h * remaining,
            angleDeg: target.angleDeg + delta.angleDeg * remaining,
          };
        }
      }
    }
    const frame = this.lifted(flightPose(this.profile.curve, t, this.leg.start, aimed, this.targetFlip), nowMs, t);
    this.state = frame;
    this.draw(frame, 1, 1);

    const previous = this.previousAim;
    this.previousAim =
      aim.kind === "hold" ? null : { key, pose: aim.pose, opacity: aim.kind === "own" ? aim.opacity : null };
    // The graveyard pile (or its seat's stand-in) is the landing for this
    // departure. Waiting for the new card node here would deadlock commit.
    if (this.params.drain && t >= 1) {
      this.release(aim.kind === "hold" ? "abandon" : "land", {
        kind: "fading", startMs: nowMs, durationMs: 0, frame,
      });
      return true;
    }

    // The queue never waits: once the engine has committed, a destination that
    // still has no own node is abandoned, and so is any flight past its bound.
    this.absentAfterCommit = !this.params.drain && committed && aim.kind !== "own" ? this.absentAfterCommit + 1 : 0;
    if (
      this.absentAfterCommit >= ABSENT_FRAMES_AFTER_COMMIT ||
      (!draw && nowMs - flightStartMs >= CARD_FLIGHT_MAX_AWAIT_MS * pace)
    ) {
      this.release("abandon", {
        kind: "fading",
        startMs: nowMs,
        durationMs: ABANDON_FADE_MS * pace,
        frame,
      });
      return true;
    }

    if (t < 1 || aim.kind !== "own" || (draw && this.drawRetarget !== null)) {
      this.arrivedMs = null;
      return true;
    }
    this.arrivedMs ??= nowMs;
    // A provisional previous aim carries no opacity, so it gives no baseline.
    // A draw also waits for the hand fan around its slot to settle; its cap is
    // lengthened by the fan-settle bound so that wait is not cut short by the
    // stationary-node cap, which stays the upper bound for every other flight.
    const waitCapMs = (draw
      ? LAND_STATIONARY_WAIT_MAX_MS + FAN_SETTLE_MAX_MS
      : LAND_STATIONARY_WAIT_MAX_MS) * pace;
    const stationary =
      (previous?.key === key &&
        previous.opacity !== null &&
        poseMoved(previous.pose, aim.pose) < LAND_STATIONARY_PX &&
        (!draw || Math.abs(previous.pose.angleDeg - aim.pose.angleDeg) < LAND_STATIONARY_PX) &&
        Math.abs(previous.opacity - aim.opacity) < LAND_STATIONARY_OPACITY &&
        (!draw || aim.settled !== false)) ||
      nowMs - this.arrivedMs >= waitCapMs;
    if (stationary) this.land(nowMs, aim.pose, frame);
    return true;
  }

  private land(nowMs: number, slot: CardPose, frame: FlightFrame) {
    if (this.params.draw) {
      if (this.flightStartMs !== null) {
        recordDrawRelease((nowMs - this.flightStartMs) / this.params.pace);
      }
      this.release("land", { kind: "revealing", sinceMs: nowMs, then: "dispose", baseOpacity: null });
      return;
    }
    const fullCard = Math.abs(slot.w / slot.h - CARD_ASPECT) <= FULL_CARD_ASPECT_TOLERANCE;
    if (!fullCard) {
      // The GL card cannot cover a differently shaped slot, so it releases
      // the slot at once and, once the slot shows its face, fades out over it.
      this.release("land", { kind: "revealing", sinceMs: nowMs, then: "crossfade", baseOpacity: null });
      return;
    }
    switch (this.profile.curve) {
      case "land":
        this.phase = { kind: "settling", startMs: nowMs, frame };
        return;
      case "panel":
        // Released now; the card stays drawn on the slot until it shows its face.
        this.release("land", { kind: "revealing", sinceMs: nowMs, then: "dispose", baseOpacity: null });
        return;
    }
  }

  // The release frame is not evaluated here: its DOM still shows the
  // pre-unveil content, since React applies the store update after the frame.
  private reveal(nowMs: number, phase: Extract<FlightPhase, { kind: "revealing" }>): boolean {
    const aim = this.params.aim(this.host.canvasOrigin());
    if (aim.kind !== "own") return false;
    // At t = 1 every leg term that depends on its start is zero, so the
    // endpoint is the same whatever `from` is; the card sits on the node's pose.
    const frame = flightPose(this.profile.curve, 1, this.state, this.params.draw ? aim.pose : fitCardAspect(aim.pose), this.targetFlip);
    this.state = frame;
    this.draw(frame, 1, 1);
    if (this.params.draw) return false; // The copy covered the unveiling frame.
    // The first revealing frame's opacity is the baseline: the node was
    // stationary in opacity at release, so a later fall means it is fading out.
    const baseOpacity = phase.baseOpacity ?? aim.opacity;
    this.phase = { ...phase, baseOpacity };
    const ended =
      aim.faceImagesSettled ||
      aim.opacity < baseOpacity - LAND_STATIONARY_OPACITY ||
      nowMs - phase.sinceMs >= LAND_REVEAL_WAIT_MAX_MS;
    if (!ended) return true;
    switch (phase.then) {
      case "dispose":
        return false;
      case "crossfade":
        this.phase = {
          kind: "fading",
          startMs: nowMs,
          durationMs: LANDING_CROSSFADE_MS * this.params.pace,
          frame,
        };
        return true;
    }
  }

  private release(reason: FlightRelease, next: FlightPhase) {
    this.phase = next;
    if (reason === "land" && this.params.board) this.boardReleased = true;
    this.params.onRelease(reason);
  }

  private draw(pose: FlightFrame, squash: number, alpha: number, squashY = squash) {
    const { card, shadow } = this;
    card.position.set(pose.x, -pose.y, pose.z);
    card.quaternion.copy(pose.quaternion);
    card.scale.set(pose.w * squash, pose.h * squashY, 1);
    const uniforms = card.material.uniforms;
    uniforms.uSize.value.set(pose.w, pose.h);
    uniforms.uRadius.value = pose.w * RADIUS_FRACTION;
    uniforms.uAlpha.value = alpha;
    // The moving card is drawn: release the overlay's still copy at both
    // qualities, whether or not this tier draws a shadow.
    if (!this.firstFrameDrawn && this.params.board) {
      this.firstFrameDrawn = true;
      this.params.board.onFirstFrame?.();
    }
    if (!shadow) return;
    const blur = 2 + pose.z * 0.09;
    shadow.position.set(pose.x + pose.z * 0.3, -pose.y - pose.z * 0.42, 0);
    shadow.quaternion.copy(pose.planar);
    shadow.scale.set(pose.w + blur * 2, pose.h + blur * 2, 1);
    const shadowUniforms = shadow.material.uniforms;
    shadowUniforms.uSize.value.set(pose.w, pose.h);
    shadowUniforms.uRadius.value = pose.w * RADIUS_FRACTION;
    shadowUniforms.uBlur.value = blur;
    // A resting card casts none of its own; the DOM card already has one.
    shadowUniforms.uAlpha.value = alpha * 0.5 * smooth(1, 18, pose.z) * (1 - smooth(160, 520, pose.z));
  }

  dispose(cancelled = false) {
    this.stopGrowWatch?.();
    this.params.board?.signal.removeEventListener("abort", this.cancelGrow);
    if (!this.handedOff) this.params.board?.growMember?.leave();
    this.grow?.dispose();
    this.leaveRest();
    this.host.scene.remove(this.card);
    this.card.material.dispose();
    this.params.front?.dispose();
    if (this.shadow) {
      this.host.scene.remove(this.shadow);
      this.shadow.material.dispose();
    }
    this.params.draw?.dispose(cancelled);
    if (this.params.board && !this.handedOff && !this.boardReleased) this.params.board.complete();
  }
}

function poseMoved(a: CardPose, b: CardPose): number {
  return Math.max(Math.hypot(a.x - b.x, a.y - b.y), Math.abs(a.w - b.w), Math.abs(a.h - b.h));
}

export function createCardFlight(host: EffectHost, params: CardFlightParams): CardFlight {
  return new CardFlightEffect(host, params);
}
