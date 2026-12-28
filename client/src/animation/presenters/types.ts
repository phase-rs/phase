// ─── Choreography presenters ───
// What an event choreography is allowed to ask for. A choreography receives one
// of these and does nothing else: every element, particle, position, timer and
// card VFX offer goes through here, so the same body runs above the Classic
// DOM presentation and above the card VFX layer.

import type { GameEvent, GameState, ObjectId, PlayerId, TargetRef, Zone } from "../../adapter/types.ts";
import type { ArrivalArtAim } from "../arrivalArt.ts";
import type { BoardFlightLayer, BoardFlightMode, BoardFlightTiming } from "../boardMotion.ts";
import type { MeldForgePiece } from "../../components/animation/MeldForgeAnimation.tsx";
import type { TilePictureRequest } from "../cardTurn.ts";
import type { MillCard } from "../../components/animation/MillRevealAnimation.tsx";
import type { BatchTiming } from "../batchTiming.ts";
import type { RGB } from "../../components/animation/particleSystem.ts";
import type { AnimationImageSnapshot } from "../../components/animation/ResolvedAnimationImage.tsx";
import type { CardPose, DrawAnchors } from "../../components/animation/cardVfx/cardAnchors.ts";
import type { BackPresentation } from "../../services/sleeves.ts";
import type { CardDrawFlight } from "../cardDrawFlights.ts";
import type { QuietRemovalLook } from "../quietRemoval.ts";
import type { PresentingBounds } from "../../utils/visibleRect.ts";
import type { CardFlightSpec } from "../../components/animation/cardVfx/cardFlightSpecs.ts";
import type { QuietRemovalVeilOptions } from "./quietRemovalVeil.ts";
import type {
  CardVfxSpec,
  DamageBlowSpec,
  DamageKnockbackSpec,
} from "../../components/animation/cardVfx/cardVfxSpecs.ts";
import type { StepEffect, VfxQuality } from "../types.ts";
import type { StepLandings } from "../stepLandings.ts";

export interface Point {
  x: number;
  y: number;
}

export interface CardRect extends Point {
  width: number;
  height: number;
}

/** The box a quiet removal paints, and the surface layer it must paint above. */
export interface QuietRemovalPosition extends CardRect {
  angleDeg?: number;
  layer?: "drawer";
}

export interface QuietRemovalRequest extends QuietRemovalVeilOptions {
  objectId: ObjectId;
  look: QuietRemovalLook;
  position: CardRect & { angleDeg?: number };
  /** A drawer hand card paints above the mobile drawer. */
  layer?: "drawer";
  cardName: string | null;
  timeScale: number;
  delayMs: number;
  snapshotSeq: number;
  onLanded: () => void;
}

export interface QuietRemoval extends QuietRemovalRequest {
  id: number;
  start: () => void;
  complete: () => void;
}

export interface Size {
  width: number;
  height: number;
}

/** A viewport-space box the presenting layer is confined to: the board column
 *  (or the gallery's stage), which a docked log or a narrow screen shrinks. */
export interface LayerFrame {
  left: number;
  top: number;
  width: number;
  height: number;
}

export interface ActiveFloat {
  id: number;
  value: number;
  position: Point;
  color: string;
}

export interface DeathClone {
  id: number;
  position: CardRect;
  cardName: string | null;
}

export interface ActiveReveal {
  id: number;
  position: Point;
  colors: string[];
}

export interface ActiveShatter {
  id: number;
  position: CardRect;
  image: HTMLImageElement;
  /** Fixed when the death was presented, so a later pace change cannot retime it. */
  timeScale: number;
}

export type CastArcMode = BoardFlightMode;

/** The layer and row treatment a flight resolves when it actually starts, from
 *  the live layout. A return's destination can open or close during the stack wait. */
export interface BoardLaunchPlacement {
  layer: BoardFlightLayer;
  /** The card lands in an opponent's hand row on the board. */
  opponentRow?: boolean;
}

export interface BoardArcRequest {
  artAim?: ArrivalArtAim;
  objectId: ObjectId;
  /** The card's owner: the seat whose hand row's plate and strip clip the flight. */
  ownerId?: PlayerId;
  snapshotSeq: number;
  signal?: AbortSignal;
  from: CardPose;
  /** Authorize the destination from the accepted snapshot and, for an event flight, its event. */
  accepts: (state: GameState | null, presentedEvents: ReadonlySet<GameEvent> | null) => boolean;
  /** Whether a later snapshot still has the card where this flight takes it. The next
   *  commit can arrive mid-flight (an automatic pass waits 200 ms), and must not cut it. */
  stillThere: (state: GameState | null) => boolean;
  timing?: BoardFlightTiming;
  /** The closing mobile drawer covers the board layer; drawer flights paint above it. */
  layer?: BoardFlightLayer;
  /** The card lands in an opponent's hand row: Classic passes it under their life
   *  plate and turns it as their resting cards are. */
  opponentRow?: boolean;
  /** Evaluated at launch (after the stack-slide wait) for a flight whose layer
   *  depends on where it will land; overrides `layer` and `opponentRow`. */
  launchPlacement?: () => BoardLaunchPlacement;
  /** Read after commit; live slots may move during a layout or tap transition. */
  aim: () => CardPose | null;
  /** While this answers true, a null `aim` keeps the last painted destination,
   *  or holds at the origin before there is one (e.g., a drawer destination
   *  still sliding in). Otherwise a null `aim` completes the flight. */
  waitForAim?: () => boolean;
  /** While this answers true, a flight that has arrived rests on its destination
   *  instead of handing over to it. */
  holdLanding?: () => boolean;
  /** Once true, the flight hands over at once, whatever is still loading or fading. */
  landingOver?: () => boolean;
  /** What is painted where the flight lands: an image, or the name a card drawn without one shows. The
   *  flight may arrive with that very picture, and hands over only after its arrival has been on screen. */
  arrivalPicture?: () => HTMLImageElement | { label: string } | null;
  /** The face each endpoint is allowed to show. `null` is a card back. */
  endFace: AnimationImageSnapshot | null;
  startBack?: BackPresentation;
  endBack?: BackPresentation;
  /** The picture a DOM flight shows; the full card by default. */
  imageSize?: "normal" | "art_crop";
  /** The picture the arriving face shows; defaults to `imageSize`. */
  arrivalImageSize?: "normal" | "art_crop";
  /** Rules-event travel can use WebGL; a cancelled payment's return is DOM. */
  flight?: CardFlightSpec;
  /** Called once, when this request's flight settles or is never started. */
  onSettled?: () => void;
}

export interface CastArc {
  id: number;
  snapshot: AnimationImageSnapshot | null;
  mode: CastArcMode;
  /** Fixed when the arc spawns, so a later pace change cannot retime it mid-flight. */
  timeScale: number;
  board: BoardArcRequest;
}

export interface ActiveCastArc extends CastArc {
  complete: () => void;
  renderer: "webgl" | "classic";
  /** The WebGL flight has drawn its first frame; its DOM stand-in is gone. */
  painted?: boolean;
}

export interface DrawPresentation {
  anchors: DrawAnchors;
  timing: CardDrawFlight;
  snapshot: AnimationImageSnapshot | null;
  projectionEpoch: number;
  startsFaceUp: boolean;
  startBack?: BackPresentation;
  endBack?: BackPresentation;
  signal?: AbortSignal;
  /** Cancel epoch captured when the draw was offered. */
  cancelEpoch: number;
}

export interface HandDrawRequest extends DrawAnchors {
  objectId: ObjectId;
  ownerId: PlayerId;
  snapshotSeq: number;
  snapshot: AnimationImageSnapshot | null;
  projectionEpoch: number;
  startsFaceUp: boolean;
  startBack?: BackPresentation;
  endBack?: BackPresentation;
  pace: number;
  delayMs: number;
  signal?: AbortSignal;
  /** Cancel epoch captured when the draw was offered. */
  cancelEpoch: number;
}

export interface ActiveHandDraw extends HandDrawRequest {
  id: number;
  release: () => void;
  complete: () => void;
}

export interface ActiveMillReveal {
  id: number;
  cards: MillCard[];
  timing: BatchTiming;
  from: Point;
  to: Point;
  timeScale: number;
}

export interface ActiveRippleReveal {
  id: number;
  cards: MillCard[];
  from: Point;
  /** The board box the fan must stay inside; null reads the window, as the
   *  fan did before a presenting layer supplied a frame. */
  frame: LayerFrame | null;
  /** Fixed when the reveal spawns, so a later pace change cannot retime it. */
  timeScale: number;
}

export interface ActiveMeldForge {
  id: number;
  center: Point;
  cardSize: Size;
  source: MeldForgePiece;
  partner: MeldForgePiece;
  result: AnimationImageSnapshot | null;
  durationMs: number;
  survivorId: ObjectId;
  partnerId: ObjectId;
  snapshotSeq: number;
  signal?: AbortSignal;
  survivorIncarnation: number | null;
  tileFace: string | null;
  tileRequest: TilePictureRequest | null;
  tileSize: Size;
  cues: ForgeCues;
}

export interface PendingDeath {
  id: number;
  generation: number;
  snapshot: AnimationImageSnapshot;
  position: CardRect;
  readinessDeadlineMs: number;
  /** Captured when the death is presented, not when its image resolves: a
   *  later pace change must not retime the shatter this death becomes. */
  timeScale: number;
}

/** What a choreography asks the Classic presenter to queue, before it is
 *  stamped with the pending image's id. */
export interface PendingDeathRequest {
  generation: number;
  snapshot: AnimationImageSnapshot;
  position: CardRect;
  readinessDeadlineMs: number;
  timeScale: number;
}

/** One forge-and-flip, as the Classic presenter stores it. */
export interface MeldForgeRequest {
  center: Point;
  cardSize: Size;
  source: MeldForgePiece;
  partner: MeldForgePiece;
  result: AnimationImageSnapshot | null;
  durationMs: number;
  /** The pair; the survivor's id is also the melded permanent's. */
  survivorId: ObjectId;
  partnerId: ObjectId;
  /** The update that shows the melded permanent; 0 for none. */
  snapshotSeq: number;
  signal?: AbortSignal;
  /** The melded permanent's incarnation after the update; `null` for none. */
  survivorIncarnation: number | null;
  /** The face its tile will say it painted; see `faceKey`. */
  tileFace: string | null;
  /** What that tile will load, to warm the cache, and the box it loads into. */
  tileRequest: TilePictureRequest | null;
  tileSize: Size;
  cues: ForgeCues;
}

/** Shared by a forge and the sounds and particles scheduled beside it. */
export interface ForgeCues {
  cancelled: boolean;
}

export type ScreenShakeIntensity = "light" | "medium" | "heavy";

/** The particle canvas, narrowed to what the choreographies call. */
export interface ParticleEffectsPresenter {
  explosion(x: number, y: number, color?: RGB): void;
  playerDamage(x: number, y: number, amount: number): void;
  healEffect(x: number, y: number, amount: number): void;
  summonBurst(x: number, y: number, color?: RGB): void;
  slamImpact(x: number, y: number, amount: number): void;
  forgeStrike(x: number, y: number, strength: number): void;
  forgeHeat(x: number, y: number, durationMs: number): void;
  /** `hitCount` sets the projectiles; `totalDamage`, what landed, sizes the
   *  impact, and at 0 there is none. */
  damageFlurry(
    fromPoints: Point[],
    to: Point,
    hitCount: number,
    totalDamage: number,
    durationMs: number,
  ): void;
}

/** The Classic presentation: DOM elements, framer-style sprites, the particle
 *  canvas, screen shake, positions and the step's own timers. */
export interface ClassicPresenter {
  spawnFloat(position: Point, value: number, color: string): void;
  spawnDeathClone(position: CardRect, cardName: string | null): void;
  spawnReveal(position: Point, colors: string[]): void;
  spawnHandDraw(draw: HandDrawRequest): void;
  spawnQuietRemoval(request: QuietRemovalRequest): void;
  quietRemovalPosition(
    objectId: ObjectId, from: Zone, look: QuietRemovalLook, ownerId: PlayerId, libraryPileSeat?: PlayerId,
  ): QuietRemovalPosition | null;
  /** The board column's viewport box, shared with effects that test whether
   *  a source card is unclipped. */
  presentingBounds(): PresentingBounds;
  measureDrawHand(ownerId: PlayerId): ReadonlyMap<ObjectId, CardPose>;
  spawnCastArc(
    snapshot: AnimationImageSnapshot | null,
    mode: CastArcMode,
    timeScale: number,
    board: BoardArcRequest,
  ): void;
  spawnMillReveal(
    cards: MillCard[],
    timing: BatchTiming,
    from: Point,
    to: Point,
    timeScale: number,
  ): void;
  spawnRippleReveal(cards: MillCard[], from: Point, timeScale: number): void;
  spawnMeldForge(forge: MeldForgeRequest): void;
  queuePendingDeath(request: PendingDeathRequest): void;

  showVignette(damageAmount: number): void;
  clearVignette(): void;
  /** A damage hit landing: its sound, number and shake, and for a player the
   *  vignette. The presenter adds its own particles. */
  landDamageHit(position: Point, amount: number, isPlayerTarget: boolean, showNumber?: boolean, shakeAmount?: number): void;

  readonly particles: ParticleEffectsPresenter;
  screenShake(intensity: ScreenShakeIntensity): void;

  objectRect(objectId: number): DOMRect | null;
  snapshotRect(objectId: number): DOMRect | undefined;
  registryRect(objectId: number): DOMRect | undefined;
  objectPosition(objectId: number): Point | null;
  /** Query the actual DOM position of a player's HUD element. */
  playerHudPosition(playerId: PlayerId): Point;
  /** Where a damage event's target is on screen. */
  damageTargetPosition(target: TargetRef, combat: boolean): Point | null;
  center(rect: DOMRect): Point;
  cardElement(objectId: number, combat?: boolean): HTMLElement | null;
  pileRect(pile: "library" | "graveyard", seat: number): DOMRect | null;

  scheduleStepTimeout(callback: () => void, delay: number): void;
}

/** The card VFX layer, read through a ref at presentation time. `present` runs
 *  `classic` itself when a mounted layer declines; it never runs both. */
export interface CardVfxPresenter {
  readonly available: boolean;
  present(spec: CardVfxSpec, classic: () => void, onImpact?: () => void): void;
  /** Present a blow or knockback and return what lands at its impact — the
   *  Classic effect if the layer could not present it. */
  presentBlow(
    spec: DamageBlowSpec | DamageKnockbackSpec,
    classic: () => void,
  ): () => void;
}

export interface ChoreographyContext {
  readonly presentationLifetime?: AbortSignal;
  readonly stepEffects: readonly StepEffect[];
  readonly owningStepMs: number;
  /** Time since the effect was offered, when a presenter declined it late and
   *  Classic presents it afterwards. */
  readonly elapsedMs?: number;
  readonly snapshotSeq: number;
  readonly draw?: DrawPresentation;
  readonly quietRemoval?: { look: QuietRemovalLook; staggerMs: number; pace: number };
  readonly onQuietRemovalLanded?: () => void;
  /** Per-effect quiet departure hook: returns the once-only callback its
   *  presenter calls when the cue ends. */
  readonly trackQuiet?: (effect: StepEffect) => () => void;
  readonly boardTiming?: BoardFlightTiming;
  readonly boardFlight?: CardFlightSpec;
  readonly pace: number;
  readonly vfxQuality: VfxQuality;
  /** `null` while the reduced-motion query has no answer yet. */
  readonly reduceMotion: boolean | null;
  readonly classic: ClassicPresenter;
  readonly cardVfx: CardVfxPresenter;
}

/** One event kind's Classic presentation. The registry only calls it for its
 *  own event type; each module narrows `effect.event` before reading the
 *  payload. */
export type Choreography = (effect: StepEffect, context: ChoreographyContext & { readonly landings: StepLandings }) => void;
