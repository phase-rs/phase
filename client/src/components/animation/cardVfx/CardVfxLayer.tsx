import { gameSleeveUrlForSeat, useGameSleeveImage } from "../../../services/gameSleeves";
// ─── Card VFX layer ───
// The React side of the shared WebGL overlay: the canvas, the hidden image
// loaders, and the `present` handle through which AnimationOverlay offers each
// event with a card VFX spec. Every `present` ends in exactly one presentation —
// a GL effect, or the Classic effect it was handed — and the animation queue
// never waits on either.
//
// Only types come from three.js and the scene here; the scene module is
// fetched by dynamic import on mount, so three stays out of the entry chunk.

import {
  type CSSProperties,
  forwardRef,
  useEffect,
  useImperativeHandle,
  useRef,
  useState,
} from "react";
import type { Texture } from "three";

import type { ObjectId } from "../../../adapter/types.ts";
import { useCardBackImage } from "../../../hooks/useCardImage.ts";
import type { CardImageSource } from "../../../services/visualPacks/types.ts";
import { type FlightVeilScope, useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { getPlayerId } from "../../../hooks/usePlayerId.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { drawCancelled, trackFlight, trackLandedVeil } from "../../../animation/presentationTail.ts";
import { skipsDrawMotion } from "../../../animation/cardFlightTiming.ts";
import { boardFlightMs } from "../../../animation/boardMotion.ts";
import { holdFlightVeil, releaseFlightVeilOnCommit } from "../../../animation/presenters/flightVeilHold.ts";
import { cancelLaterReturnedQuietRemoval, cancelReturnedQuietRemoval, releaseQuietRemovalVeil, type QuietRemovalVeilOptions } from "../../../animation/presenters/quietRemovalVeil.ts";
import { hasUnclippedAnchor } from "../../../utils/visibleRect.ts";
import { drawFaceWithdrawn } from "../../../animation/cardDrawFlights.ts";
import { type AnimationImageSnapshot, ResolvedAnimationImage } from "../ResolvedAnimationImage.tsx";
import { paintedSwing, swingSprite } from "../CardSlamAnimation.tsx";
import {
  type Aim,
  type CardPose,
  battlefieldSummary,
  createDrawRaiseFollower,
  createHandSettleTracker,
  exileGhostNode,
  isDrawerHandCard,
  measureCardPose,
  measureQuietRemovalCardPose,
  ownPermanentSurface,
  permanentSurface,
  playerHudSurface,
  playerStruckRect,
  resolveAim,
  resolveDrawAim,
  sourceElement,
  zoneSurface,
} from "./cardAnchors.ts";
import type { BoardSurface, CardVfxTier, FlightFlip } from "./cardFlight.ts";
import type { CardFlightRoute, CardFlightSpec, SweepSpec } from "./cardFlightSpecs.ts";
import type { CardVfxScene, CardVfxSceneCallbacks } from "./cardVfxScene.ts";
import type * as CardVfxSceneModule from "./cardVfxScene.ts";
import type {
  BoardEffectSpec,
  CardVfxSpec,
  CounterChangeSpec,
  CounterRippleSpec,
  DamageBlowSpec,
  DamageKnockbackSpec,
  DamageStrikeSpec,
  ExileDissolveSpec,
  LifeChangeSpec,
  PileCardSpec,
} from "./cardVfxSpecs.ts";
import type { LinkAim } from "./exileDissolve.ts";
import { drawSurface, measureSurfaceLayout } from "./surfaceTexture.ts";
import { sweepPath } from "./sweepPath.ts";

const QUIET_REMOVAL_PULSE_MS = 260;

/** An effect whose face has not loaded by this deadline presents Classic. */
export const CARD_FLIGHT_FACE_READY_MAX_MS = 150;
/** The face deadline never exceeds this fraction of the owning step. */
const FACE_READY_STEP_FRACTION = 0.3;
/** Device-pixel-ratio caps: `full` by pointer, `reduced` under either. */
export const PIXEL_RATIO_CAP = { fine: 2, coarse: 1.5, reduced: 1 } as const;

/** Whether the overlay can run at all. three.js requires WebGL 2; checking
 *  the API creates no context, so the check costs no context slot. */
export function cardVfxSupported(): boolean {
  return typeof WebGL2RenderingContext === "function";
}

export interface CardVfxLayerHandle {
  /** Presents `spec` as a GL effect, or runs `classic` instead. Exactly one
   *  of the two happens, once. A GL damage strike runs `onImpact` when its hit
   *  lands; the Classic presentation shows its own impact. */
  present(spec: CardVfxSpec, classic: () => void, onImpact?: () => void): void;
}

interface CardVfxLayerProps {
  tier: CardVfxTier;
}

type LayerState = "idle" | "initializing" | "ready" | "lost" | "failed";

/** A face image the layer is loading. Exactly one of `loaded` and `failed`
 *  runs: `failed` when the image errors, misses its deadline, or the layer
 *  releases its work. */
interface FaceRequest {
  token: number;
  face: AnimationImageSnapshot;
  size: "normal" | "art_crop";
  deadline: ReturnType<typeof setTimeout>;
  loaded(image: HTMLImageElement): void;
  failed(): void;
}

/** The scene runs at most one flight and one board effect per object; each
 *  may hold its veil. */
type VeilSlot = "flight" | "board";
interface VeilHold { holder: number; release: () => void }
type VeilHolds = Record<VeilSlot, VeilHold | null>;
interface QuietFlightWatcher {
  cancelled: () => boolean;
  landed: () => void;
  retire: () => void;
}

/** Whether the snapshot a step animates, or a newer one, has committed. */
function committed(snapshotSeq: number) {
  return useGameStore.getState().lastCommittedSeq >= snapshotSeq;
}

function skipsQuietRemoval(removal: NonNullable<CardFlightSpec["removal"]>) {
  return removal.signal?.aborted || skipsDrawMotion()
    || usePreferencesStore.getState().animationSpeedMultiplier <= 0;
}

/** Tracks a quiet removal from the moment it is offered until its pending
 *  start settles, so a cancel settles the departure before any cue starts. */
function trackQuietOffer(
  snapshotSeq: number,
  removal: NonNullable<CardFlightSpec["removal"]>,
): { cancelled: () => boolean; untrack: () => void } {
  let cancelled = false;
  let untrack = () => {};
  const cancel = () => {
    if (cancelled) return;
    cancelled = true;
    untrack();
    removal.onLanded?.();
  };
  untrack = trackFlight(snapshotSeq, cancel);
  return { cancelled: () => cancelled, untrack: () => untrack() };
}

/** A flight waiting for its face image. Later presents for the same object
 *  join it: one flight from the first source to the last destination. */
interface PendingStart {
  token: number;
  /** Relative delays count from the original offer, however long face loading takes. */
  presentedMs: number;
  spec: CardFlightSpec;
  from: CardPose | null;
  /** The surface `from` was measured on. A joined resolution replaces `spec`,
   *  so the departure surface is kept here. */
  source: HTMLElement | null;
  face: AnimationImageSnapshot;
  stopAbortWatch?: () => void;
  classics: (() => void)[];
  /** The board surface the card rests as while it waits to leave the
   *  battlefield: `undefined` while it loads, `null` to rest as the card. */
  rest: BoardSurface | null | undefined;
  /** The loaded face, while the rest still loads. */
  image: HTMLImageElement | null;
  /** Stops the quiet offer's cancellation tail once the whole start settles. */
  untrackOffer?: () => void;
  /** Whether the quiet offer was cancelled before the start could proceed. */
  offerCancelled?: () => boolean;
}

/** Where a shatter breaks, as fractions of the card: somewhere central. */
function shatterImpact() {
  return { u: 0.3 + Math.random() * 0.4, v: 0.25 + Math.random() * 0.45 };
}

function flipFor({ startFace, endFace }: CardFlightSpec): FlightFlip {
  if (!startFace && endFace) return "toFront";
  if (startFace && !endFace) return "toBack";
  return "none";
}

function faceKey(face: AnimationImageSnapshot): string {
  return JSON.stringify([face.cardName, face.faceIndex, face.oracleId, face.faceName, face.isToken]);
}

function pixelRatioFor(tier: CardVfxTier): number {
  switch (tier) {
    case "full": {
      const coarse = window.matchMedia("(pointer: coarse)").matches;
      return Math.min(window.devicePixelRatio, coarse ? PIXEL_RATIO_CAP.coarse : PIXEL_RATIO_CAP.fine);
    }
    case "reduced":
      return Math.min(window.devicePixelRatio, PIXEL_RATIO_CAP.reduced);
  }
}

function runAll(classics: readonly (() => void)[]) {
  for (const classic of classics) classic();
}

class CardVfxController {
  private state: LayerState = "idle";
  private lifecycle = { disposed: true };
  private canvas: HTMLCanvasElement | null = null;
  private sceneModule: typeof CardVfxSceneModule | null = null;
  /** `undefined` until the back loader settles; `null` when no back loaded. */
  private backImage: HTMLImageElement | null | undefined = undefined;
  private initScheduled = false;
  private initFrame = 0;
  private initTask: ReturnType<typeof setTimeout> | undefined;
  private scene: CardVfxScene | null = null;
  private stopSleeveWatch?: () => void;
  private lastStackPose: CardPose | null = null;
  private nextToken = 0;
  /** Below every object id, so no permanent's effect shares a pile card's slot. */
  private nextPileCard = -1;
  private readonly faceRequests = new Map<number, FaceRequest>();
  private readonly pending = new Map<ObjectId, PendingStart>();
  /** Board effects waiting for their face, each with the covered events' Classics. */
  private readonly pendingBoard = new Map<ObjectId, (() => void)[]>();
  /** Each veiled object's holds: its flight's, its board effect's, or both. */
  private readonly veilHolds = new Map<ObjectId, VeilHolds>();
  /** Each object's running board effect. The scene runs one per object and
   *  silently disposes the one it replaces, so only the latest may hold. */
  private readonly boardEffects = new Map<ObjectId, number>();
  /** Holds released only once their snapshot commits, by holder. */
  private readonly commitWaits = new Map<number, () => void>();
  private readonly quietCancels = new Map<number, () => void>();
  /** When each running sweep reaches its permanents, on the frame clock, by
   *  the step it sweeps: its snapshot, look and members. Destructions a
   *  snapshot reports apart (split by some other event) sweep apart. */
  private readonly sweeps = new Map<string, ReadonlyMap<ObjectId, number>>();
  /** Successful fire copies in the current engine batch, carrying the scorch
   *  point into a later source-free destruction. */
  private fireBatch: { snapshotSeq: number; hits: Map<ObjectId, { impact: { u: number; v: number }; amount: number }> } | null = null;

  constructor(
    private readonly publishRequests: (requests: FaceRequest[]) => void,
    private tier: CardVfxTier,
  ) {}

  // Every mount starts from scratch, so StrictMode's mount → unmount → mount
  // leaves a working layer. The settled back image outlives a remount: its
  // loader stays rendered and will not load again.
  mount(canvas: HTMLCanvasElement) {
    const lifecycle = { disposed: false };
    this.lifecycle = lifecycle;
    this.canvas = canvas;
    this.stopSleeveWatch = useGameSleeveImage.subscribe((current, previous) => {
      const retained = new Set([...Object.values(current.urls), current.legacyViewerUrl]);
      for (const url of [...Object.values(previous.urls), previous.legacyViewerUrl]) {
        if (url && !retained.has(url)) this.scene?.releaseSleeveTexture(url);
      }
    });
    this.setState("idle");
    this.initScheduled = false;
    // Prefetch: fetch, parse and evaluate the scene module now, so the first
    // init pays none of it. Loading it creates no renderer.
    import("./cardVfxScene.ts").then(
      (module) => {
        if (lifecycle.disposed) return;
        this.sceneModule = module;
        this.scheduleInit();
      },
      () => {
        if (!lifecycle.disposed) this.setState("failed");
      },
    );
  }

  unmount() {
    this.lifecycle.disposed = true;
    this.stopSleeveWatch?.();
    this.stopSleeveWatch = undefined;
    cancelAnimationFrame(this.initFrame);
    clearTimeout(this.initTask);
    // The scene first: disposing a strike that has not landed lands it, and
    // releasing then drops the veil that landing takes.
    this.scene?.dispose();
    this.scene = null;
    this.releaseAll();
    this.canvas = null;
    this.setState("idle");
  }

  setTier(tier: CardVfxTier) {
    this.tier = tier;
    this.scene?.setPixelRatio(pixelRatioFor(tier));
  }

  // Publishes readiness, so hit timing and spell announcements follow the
  // presentation this layer will actually give.
  private setState(state: LayerState) {
    this.state = state;
    useAnimationStore.getState().setCardVfxReady(state === "ready");
    // Lets a browser test tell a canvas that can draw from one that fell back to Classic.
    this.canvas?.setAttribute("data-card-vfx-state", state);
  }

  readonly backSettled = (image: HTMLImageElement | null) => {
    if (this.backImage !== undefined) return;
    this.backImage = image;
    this.scheduleInit();
  };

  present(spec: CardVfxSpec, classic: () => void, onImpact: () => void = () => {}) {
    switch (this.state) {
      case "idle":
        // The first effect of a mount presents Classic and starts init.
        classic();
        this.setState("initializing");
        this.scheduleInit();
        return;
      case "initializing":
      case "lost":
      case "failed":
        classic();
        return;
      case "ready":
        if (!this.scene) {
          classic();
          return;
        }
        switch (spec.kind) {
          case "flight":
            this.presentFlight(this.scene, spec, classic);
            return;
          case "damage":
            this.presentDamage(this.scene, spec, classic, onImpact);
            return;
          case "blow":
            this.presentBlow(this.scene, spec, classic, onImpact);
            return;
          case "knockback":
            this.presentKnockback(spec, classic);
            return;
          case "ripple":
            this.presentRipple(this.scene, spec, classic);
            return;
          case "life":
          case "counter":
            this.presentTally(this.scene, spec, classic);
            return;
          case "shatter":
          case "dissolve":
            this.presentBoardEffect(this.scene, spec, classic);
            return;
          case "covered":
            this.presentCovered(spec.objectId, classic);
            return;
          case "pileCard":
            this.presentPileCard(spec, classic);
            return;
        }
    }
  }

  readonly faceReady = (token: number, image: HTMLImageElement) => {
    if (!this.faceRequests.has(token)) return;
    image.decode().then(
      () => this.takeFace(token)?.loaded(image),
      () => this.faceFailed(token),
    );
  };

  readonly faceFailed = (token: number) => {
    this.takeFace(token)?.failed();
  };

  private requestFace(
    face: AnimationImageSnapshot,
    size: FaceRequest["size"],
    owningStepMs: number,
    loaded: (image: HTMLImageElement) => void,
    failed: () => void,
  ): number {
    const token = ++this.nextToken;
    const deadlineMs = Math.min(CARD_FLIGHT_FACE_READY_MAX_MS, FACE_READY_STEP_FRACTION * owningStepMs);
    const deadline = setTimeout(() => this.faceFailed(token), deadlineMs);
    this.faceRequests.set(token, { token, face, size, deadline, loaded, failed });
    this.publish();
    return token;
  }

  private takeFace(token: number): FaceRequest | null {
    const request = this.faceRequests.get(token);
    if (!request) return null;
    clearTimeout(request.deadline);
    this.faceRequests.delete(token);
    this.publish();
    return request;
  }

  private fallBack(objectId: ObjectId, token: number) {
    const pending = this.takePending(objectId, token);
    if (!pending) return;
    pending.rest?.surface.dispose();
    if (pending.offerCancelled?.()) {
      // Covered events still run; the quiet flight's own Classic does not.
      runAll(pending.classics.slice(1));
      return;
    }
    if (pending.spec.draw && drawCancelled(pending.spec.draw)) return;
    runAll(pending.classics);
  }

  private scheduleInit() {
    const { canvas, sceneModule, backImage } = this;
    if (this.state !== "initializing" || this.initScheduled) return;
    if (!canvas || !sceneModule || backImage === undefined) return;
    this.initScheduled = true;
    const callbacks = this.sceneCallbacks(backImage);
    // After the next paint: a task posted straight from `present` would run
    // before the Classic presentation's first frame paints.
    this.initFrame = requestAnimationFrame(() => {
      this.initTask = setTimeout(sceneModule.initCardVfxScene, 0, canvas, callbacks);
    });
  }

  private sceneCallbacks(backImage: HTMLImageElement | null): CardVfxSceneCallbacks {
    const { lifecycle } = this;
    return {
      backImage,
      onReady: (scene) => {
        if (lifecycle.disposed) {
          scene.dispose();
          return;
        }
        this.scene = scene;
        scene.setPixelRatio(pixelRatioFor(this.tier));
        this.setState("ready");
      },
      onFailed: () => {
        if (!lifecycle.disposed) this.setState("failed");
      },
      onContextLost: () => {
        if (lifecycle.disposed) return;
        this.setState("lost");
        this.releaseAll();
      },
      onContextRestored: () => {
        if (!lifecycle.disposed) this.setState("initializing");
      },
    };
  }

  private presentFlight(scene: CardVfxScene, spec: CardFlightSpec, presentClassic: () => void) {
    const { objectId } = spec;
    if (spec.board?.signal.aborted || (spec.draw && drawCancelled(spec.draw))) return;
    if (spec.removal && skipsQuietRemoval(spec.removal)) {
      spec.removal.onLanded?.();
      return;
    }
    // Classic owns clipped opponent rows and modal hands above the canvas; an opponent's row
    // passes under the life plate there, which the canvas above the board cannot do.
    if ((spec.draw && (!spec.draw.anchors.from || spec.draw.anchors.layer !== "board" || spec.draw.anchors.opponentRow))
      || spec.board?.opponentRow) {
      presentClassic();
      return;
    }
    // A Classic presentation supersedes X's earlier landing, so it ends that
    // flight's reveal first. Dropping at the top of `presentReady` instead would
    // expose the unloaded own node while a GL flight waits for its face; on the
    // GL path `startCardFlight` disposes the released flight as the new one starts.
    const classic = () => {
      scene.dropReleasedFlight(objectId);
      presentClassic();
    };
    // A committed change of visible face needs the DOM renderer's separate
    // departure and arrival images; a GL flight has one face texture.
    if (spec.board && spec.startFace && spec.endFace && faceKey(spec.startFace) !== faceKey(spec.endFace)) {
      classic();
      return;
    }
    const pending = this.pending.get(objectId);
    if (pending && (pending.spec.board || spec.board)) {
      this.fallBack(objectId, pending.token);
    } else if (pending) {
      if (pending.spec.removal || spec.removal) {
        this.fallBack(objectId, pending.token);
        classic();
        return;
      }
      this.join(scene, pending, spec, classic);
      return;
    }
    const presentedMs = performance.now();
    const sweptAtMs = this.sweepArrivalMs(scene, spec);
    if (sweptAtMs !== null) spec = { ...spec, delayMs: spec.delayMs + Math.max(0, sweptAtMs - presentedMs) };
    const face = spec.endFace ?? spec.startFace;
    if ((flipFor(spec) !== "none" || !face) && !scene.hasBack()) {
      classic();
      return;
    }
    const source = spec.board || spec.draw ? null : sourceElement(spec.route, spec.sourceId);
    if (source && isDrawerHandCard(source)) {
      classic();
      return;
    }
    const from = this.measureSource(spec, source);
    if (spec.drain && (!from || !this.canvas
      || this.quietGraveyardAim(spec.route, objectId, this.canvas.getBoundingClientRect()).kind === "hold")) {
      classic();
      return;
    }
    if (!from && (spec.removal || !scene.hasFlight(objectId))) {
      classic();
      return;
    }
    if (!face) {
      // Back only: nothing to load, so the flight starts now.
      this.start(scene, spec, presentedMs, from, null, null, [classic]);
      return;
    }
    // The quiet offer stays tracked until the whole start settles, including
    // its battlefield tile, so a cancel during the tile wait still lands it.
    const offer = spec.removal ? trackQuietOffer(spec.snapshotSeq, spec.removal) : null;
    let token = 0;
    token = this.requestFace(
      face,
      "normal",
      spec.board ? boardFlightMs(spec.board.mode) * spec.pace : spec.owningStepMs,
      (image) => {
        this.finishPending(objectId, token, image);
      },
      () => {
        this.fallBack(objectId, token);
      },
    );
    // A card waiting to leave the battlefield rests as its tile until it goes.
    const tile = !spec.board && spec.route.from === "Battlefield" && spec.delayMs > 0 ? ownPermanentSurface(objectId) : null;
    const waiting: PendingStart = {
      token,
      presentedMs,
      spec,
      from,
      source,
      face,
      classics: [classic],
      rest: tile ? undefined : null,
      image: null,
      ...(offer && { untrackOffer: offer.untrack, offerCancelled: offer.cancelled }),
    };
    this.pending.set(objectId, waiting);
    if (spec.board) {
      const { signal } = spec.board;
      const abort = () => { this.takePending(objectId, token)?.rest?.surface.dispose(); };
      signal.addEventListener("abort", abort, { once: true });
      waiting.stopAbortWatch = () => signal.removeEventListener("abort", abort);
    }
    if (!tile) return;
    const settle = (rest: BoardSurface | null) => {
      if (this.pending.get(objectId) !== waiting) {
        rest?.surface.dispose();
        return;
      }
      waiting.rest = rest;
      if (waiting.image) this.finishPending(objectId, token, waiting.image);
    };
    this.withBoardSurface(tile, spec.startFace, spec.owningStepMs, (_, board) => settle(board), () => settle(null));
  }

  // The permanent's surface is measured now, while it is still on the board;
  // its face loads in the size the board shows, and the surface is redrawn
  // from both so the first GL frame matches the card it replaces. Exactly one
  // of `ready` and `classic` runs.
  private withBoardSurface(
    el: HTMLElement,
    face: AnimationImageSnapshot | null,
    owningStepMs: number,
    ready: (scene: CardVfxScene, board: BoardSurface) => void,
    classic: () => void,
  ) {
    const layout = measureSurfaceLayout(el);
    if (!layout || !face || !this.canvas) {
      classic();
      return;
    }
    const pose = measureCardPose(el, this.canvas.getBoundingClientRect());
    // The board shows art crops except for tokens, whose art-crop tiles use the full image.
    const artCrop = usePreferencesStore.getState().battlefieldCardDisplay === "art_crop" && !face.isToken;
    this.requestFace(
      face,
      artCrop ? "art_crop" : "normal",
      owningStepMs,
      (image) => {
        const { scene } = this;
        if (this.state !== "ready" || !scene) {
          classic();
          return;
        }
        const surface = scene.uploadFace(drawSurface(layout, image, pixelRatioFor(this.tier)));
        ready(scene, { pose, surface, radius: layout.radius });
      },
      classic,
    );
  }

  private presentBoardEffect(scene: CardVfxScene, spec: BoardEffectSpec, classic: () => void) {
    const { objectId } = spec;
    const removal = spec.kind === "dissolve" ? spec.removal : undefined;
    if (removal && skipsQuietRemoval(removal)) {
      removal.onLanded?.();
      return;
    }
    const offeredMs = removal ? performance.now() : 0;
    const el = ownPermanentSurface(objectId);
    if (!el || (removal && (!this.canvas
      || !hasUnclippedAnchor(el, removal.bounds ?? this.canvas.getBoundingClientRect())))) {
      classic();
      return;
    }
    const sweptAtMs = spec.kind === "shatter" ? this.sweepArrivalMs(scene, spec) : null;
    // Covered events wait on this effect while its face loads.
    const covered: (() => void)[] = [];
    this.pendingBoard.set(objectId, covered);
    const settle = () => {
      if (this.pendingBoard.get(objectId) === covered) this.pendingBoard.delete(objectId);
    };
    const offer = removal ? trackQuietOffer(spec.snapshotSeq, removal) : null;
    this.withBoardSurface(
      el,
      spec.face,
      spec.owningStepMs,
      (scene, surface) => {
        offer?.untrack();
        settle();
        if (offer?.cancelled()) {
          surface.surface.dispose();
          runAll(covered);
          return;
        }
        if (removal && skipsQuietRemoval(removal)) {
          surface.surface.dispose();
          removal.onLanded?.();
          return;
        }
        const board = { ...surface, objectId, tier: this.tier, pace: spec.pace };
        const holder = this.startBoardEffect(objectId);
        const release = () => this.releaseAfterCommit(objectId, "board", holder, spec.snapshotSeq);
        // A held exile dissolve must also hide the ghost under its holder, as main's object-wide hold did.
        const scope = spec.kind === "dissolve" && spec.holderId !== null ? "all" : removal?.departingSurface ?? "all";
        this.hold(objectId, "board", holder, scope);
        switch (spec.kind) {
          case "shatter": {
            // A face that loads after the front has passed breaks from its first crack.
            const startMs = sweptAtMs === null ? null : Math.max(sweptAtMs, performance.now());
            const fire = spec.destroyerId === null && this.fireBatch?.snapshotSeq === spec.snapshotSeq
              ? this.fireBatch.hits.get(objectId) : undefined;
            this.fireBatch?.hits.delete(objectId);
            if (fire) scene.startBurn({ ...board, ...fire, startMs, onDone: release });
            else scene.startShatter({ ...board, impact: shatterImpact(), startMs, onDone: release });
            break;
          }
          case "dissolve": {
            const lifetime = removal && this.watchQuietRemoval(objectId, "board", holder, spec.snapshotSeq, removal);
            scene.startDissolve({
              ...board, look: spec.look, link: this.linkAimFor(spec),
              delayMs: removal && Math.max(0, offeredMs + removal.delayMs - performance.now()),
              cancelled: lifetime?.cancelled,
              onArrive: () => {
                if (lifetime?.cancelled()) return;
                lifetime?.landed();
                this.releaseAfterCommit(objectId, "board", holder, spec.snapshotSeq,
                  removal && { ...removal, look: "exile", retire: lifetime?.retire });
              },
            });
            break;
          }
        }
      },
      () => {
        offer?.untrack();
        settle();
        if (offer?.cancelled()) {
          runAll(covered);
          return;
        }
        classic();
        runAll(covered);
      },
    );
  }

  // The card slides as a DOM copy while its face loads here; its owner then
  // starts the break where the slide ended. It stands for no permanent, so it
  // veils nothing and replaces no other card's effect.
  private presentPileCard({ look, source, face, pace, owningStepMs, ready }: PileCardSpec, classic: () => void) {
    this.withBoardSurface(source, face, owningStepMs, (loaded, { surface, pose: at, radius }) => {
      ready((pose, { keepClear, onDone, ...hooks }) => {
        const { canvas } = this;
        // The context can be lost, or the layer unmounted, during the slide.
        if (this.state !== "ready" || this.scene !== loaded || !canvas) {
          surface.dispose();
          return false;
        }
        const origin = canvas.getBoundingClientRect();
        const card = {
          objectId: this.nextPileCard--,
          pose: { ...pose, x: pose.x - origin.left, y: pose.y - origin.top },
          surface, radius: radius * (pose.w / at.w), tier: this.tier, pace, ...hooks,
          ...(keepClear && { keepClear: { boxes: keepClear, canvas } }),
        };
        if (look === "shatter") loaded.startShatter({ ...card, impact: shatterImpact(), startMs: null, onDone });
        else loaded.startDissolve({ ...card, look, link: null, onArrive: onDone });
        return true;
      }, () => surface.dispose());
    }, classic);
  }

  // A covered event's move is still loading: its Classic runs if the move
  // falls back. A move that is running holds the object's veil. With neither,
  // the move presented Classic, and so does the covered event.
  private presentCovered(objectId: ObjectId, classic: () => void) {
    const waiting = this.pending.get(objectId)?.classics ?? this.pendingBoard.get(objectId);
    if (waiting) waiting.push(classic);
    else if (!this.veilHolds.has(objectId)) classic();
  }

  // Source and target are measured now: the source's stack entry leaves the
  // board when the engine commit lands. A struck permanent is veiled from the
  // impact until its copy has rocked back to rest.
  private presentDamage(scene: CardVfxScene, spec: DamageStrikeSpec, classic: () => void, onImpact: () => void) {
    const { origin, target } = spec;
    const source = zoneSurface(origin.zone, origin.objectId, origin.ownerId);
    const targetEl =
      target.kind === "player"
        ? playerHudSurface(target.playerId)
        : ownPermanentSurface(target.objectId);
    if (!source || !targetEl || !this.canvas) {
      classic();
      return;
    }
    const canvasRect = this.canvas.getBoundingClientRect();
    const to = measureCardPose(targetEl, canvasRect);
    if (target.kind === "player") {
      // A split seat's life readout can scroll behind the band edge: land the
      // strike where Classic does, on the visible part, while keeping the HUD
      // pose's dimensions for the effect size.
      const struck = playerStruckRect(target.playerId);
      if (struck) {
        to.x = struck.left + struck.width / 2 - canvasRect.left;
        to.y = struck.top + struck.height / 2 - canvasRect.top;
      }
    }
    const strike = {
      cause: spec.cause,
      from: measureCardPose(source, canvasRect),
      to,
      amount: spec.amount,
      tier: this.tier,
      pace: spec.pace,
      awaited: spec.awaited,
    };
    if (target.kind === "player") {
      scene.startDamageStrike({ ...strike, hit: null, onImpact });
      return;
    }
    const { objectId } = target;
    this.withBoardSurface(
      targetEl,
      target.face,
      spec.owningStepMs,
      (liveScene, surface) => {
        // A board effect this hit replaces never completes. While its hold
        // stands, until the hit's impact takes it over, the hit shows the
        // permanent in its place.
        const atRest = this.veilHolds.get(objectId)?.board != null;
        const holder = this.startBoardEffect(objectId);
        const impact = liveScene.startDamageStrike({
          ...strike,
          hit: { ...surface, objectId, atRest, onDone: () => this.release(objectId, "board", holder) },
          onImpact: () => {
            // A hit already replaced has no copy left to hold for.
            if (this.boardEffects.get(objectId) === holder) this.hold(objectId, "board", holder);
            if (spec.cause === "fire") {
              if (this.fireBatch?.snapshotSeq !== spec.snapshotSeq) {
                this.fireBatch = { snapshotSeq: spec.snapshotSeq, hits: new Map() };
              }
              this.fireBatch.hits.set(objectId, { impact, amount: spec.amount });
            }
            onImpact();
          },
        });
      },
      classic,
    );
  }

  // Both surfaces are measured now, before the slam moves its creature.
  private presentBlow(scene: CardVfxScene, spec: DamageBlowSpec, classic: () => void, onImpact: () => void) {
    const { target, sourceId } = spec;
    const targetEl = "Player" in target ? playerHudSurface(target.Player)
      : permanentSurface(target.Object) ?? battlefieldSummary(target.Object);
    if (!targetEl || !this.canvas || spec.pace <= 0) {
      classic();
      return;
    }
    const canvasRect = this.canvas.getBoundingClientRect();
    const sourceEl = sourceId === null ? null : permanentSurface(sourceId);
    const to = measureCardPose(targetEl, canvasRect);
    if (spec.impactPosition) {
      to.x = spec.impactPosition.x - canvasRect.left;
      to.y = spec.impactPosition.y - canvasRect.top;
    }
    scene.startDamageBlow({
      from: sourceEl && measureCardPose(sourceEl, canvasRect),
      to,
      amount: spec.amount,
      tier: this.tier,
      pace: spec.pace,
      startMs: spec.startMs,
      impactS: spec.impactDelayMs / 1000 / spec.pace,
      onImpact,
      awaited: spec.awaited,
    });
  }

  // The struck permanent is measured now, before the slam reaches it. Its copy
  // hides it only from the impact on; the slamming creature, which the DOM
  // still draws, lies over it, so the copy leaves out wherever it covers it.
  private presentKnockback(spec: DamageKnockbackSpec, classic: () => void) {
    const { objectId, sourceId } = spec;
    const el = ownPermanentSurface(objectId);
    // A second blocker can hit during the first swing's return. The DOM
    // knockback already declines a busy card; never veil a moving target.
    if (!el || !this.canvas || swingSprite(el)) {
      classic();
      return;
    }
    const attacker = permanentSurface(sourceId);
    const from = attacker && measureCardPose(attacker, this.canvas.getBoundingClientRect());
    const attackerRadius = (attacker && measureSurfaceLayout(attacker)?.radius) ?? 0;
    const occluder =
      attacker &&
      ((origin: DOMRectReadOnly) => {
        const sprite = paintedSwing(attacker);
        const pose = measureCardPose(sprite, origin);
        // The radius is in the card's layout pixels; a lifted copy is sized in screen pixels.
        return { pose, radius: (attackerRadius * pose.w) / (attacker.offsetWidth || pose.w) };
      });
    this.withBoardSurface(
      el,
      spec.face,
      spec.owningStepMs,
      (scene, surface) => {
        if (swingSprite(el)) {
          surface.surface.dispose();
          classic();
          return;
        }
        const atRest = this.veilHolds.get(objectId)?.board != null;
        const holder = this.startBoardEffect(objectId);
        scene.startDamageKnockback({
          objectId,
          atRest,
          hit: { ...surface, onDone: () => this.release(objectId, "board", holder) },
          from,
          occluder,
          amount: spec.amount,
          pace: spec.pace,
          startMs: spec.startMs,
          impactS: spec.impactDelayMs / 1000 / spec.pace,
          onImpact: () => {
            // A copy already replaced has nothing left to hold for.
            if (this.boardEffects.get(objectId) === holder) this.hold(objectId, "board", holder);
          },
        });
      },
      classic,
    );
  }

  // Both stack entries are measured now: the commit takes them off the stack.
  private presentRipple(scene: CardVfxScene, spec: CounterRippleSpec, classic: () => void) {
    const { origin } = spec;
    const source = zoneSurface(origin.zone, origin.objectId, origin.ownerId);
    const target = zoneSurface("Stack", spec.targetId, origin.ownerId);
    if (!source || !target || !this.canvas) {
      classic();
      return;
    }
    const canvasRect = this.canvas.getBoundingClientRect();
    scene.startCounterRipple({
      from: measureCardPose(source, canvasRect),
      to: measureCardPose(target, canvasRect),
      look: spec.look,
      tier: this.tier,
      pace: spec.pace,
    });
  }

  // A life or counter change plays over its HUD or permanent where it is now.
  private presentTally(scene: CardVfxScene, spec: LifeChangeSpec | CounterChangeSpec, classic: () => void) {
    const el = spec.kind === "life" ? playerHudSurface(spec.playerId) : permanentSurface(spec.objectId);
    if (!el || !this.canvas || spec.pace <= 0) {
      classic();
      return;
    }
    const at = measureCardPose(el, this.canvas.getBoundingClientRect());
    const { tier } = this;
    switch (spec.kind) {
      case "life":
        scene.startLifeChange({ at, amount: spec.amount, tier, pace: spec.pace });
        return;
      case "counter":
        scene.startCounterChange({ at, counterType: spec.counterType, change: spec.change, count: spec.count, tier, pace: spec.pace });
        return;
    }
  }

  // A cast and its resolution can share one step, so the resolution may
  // arrive while the cast still waits for its face: one flight carries both.
  private join(scene: CardVfxScene, pending: PendingStart, spec: CardFlightSpec, classic: () => void) {
    pending.classics.push(classic);
    const merged = { ...spec, startFace: pending.spec.startFace, startBack: pending.spec.startBack };
    const face = merged.endFace ?? merged.startFace;
    const sameFace = face !== null && faceKey(face) === faceKey(pending.face);
    if (!sameFace || (flipFor(merged) !== "none" && !scene.hasBack())) {
      this.fallBack(spec.objectId, pending.token);
      return;
    }
    pending.spec = merged;
  }

  /** When the front of `spec`'s sweep reaches its permanent, on the frame
   *  clock; `null` when it has no sweep. The step's first swept permanent to
   *  present measures every member where it lies now and sets the front out;
   *  the rest take their times from it. Fewer than two members still on the
   *  board make no front, and each then breaks or leaves at once. */
  private sweepArrivalMs(
    scene: CardVfxScene,
    { objectId, sweep, snapshotSeq, pace }: { objectId: ObjectId; sweep: SweepSpec | null; snapshotSeq: number; pace: number },
  ): number | null {
    if (!sweep || !this.canvas) return null;
    const key = `${snapshotSeq}:${sweep.look}:${sweep.memberIds.join(",")}`;
    let arrivals = this.sweeps.get(key);
    if (!arrivals) {
      const origin = this.canvas.getBoundingClientRect();
      const members = new Map(
        sweep.memberIds.flatMap((id) => {
          const el = ownPermanentSurface(id);
          return el ? [[id, measureCardPose(el, origin)] as const] : [];
        }),
      );
      arrivals = new Map();
      if (members.size >= 2) {
        const hud = playerHudSurface(sweep.casterId);
        const path = sweepPath(hud && measureCardPose(hud, origin), members);
        const startMs = performance.now();
        scene.startBoardSweep({ path, look: sweep.look, tier: this.tier, pace, startMs });
        arrivals = new Map(path.hits.map((hit) => [hit.objectId, startMs + hit.atS * 1000 * pace]));
      }
      // Only the step being animated can still present a member.
      for (const other of this.sweeps.keys()) {
        if (!other.startsWith(`${snapshotSeq}:`)) this.sweeps.delete(other);
      }
      this.sweeps.set(key, arrivals);
    }
    return arrivals.get(objectId) ?? null;
  }

  /** Where a held card's flakes go: its ghost under its holder, measured each frame. */
  private linkAimFor({ objectId, holderId }: ExileDissolveSpec) {
    if (holderId === null) return null;
    const measure = (el: HTMLElement | null, origin: DOMRectReadOnly) => el && measureCardPose(el, origin);
    return (origin: DOMRectReadOnly): LinkAim => ({
      ghost: measure(exileGhostNode(objectId), origin),
      holder: measure(ownPermanentSurface(holderId), origin),
    });
  }

  private finishPending(objectId: ObjectId, token: number, image: HTMLImageElement) {
    const waiting = this.pending.get(objectId);
    if (waiting?.token === token && waiting.rest === undefined) {
      waiting.image = image;
      return;
    }
    const pending = this.takePending(objectId, token);
    if (!pending) return;
    if (pending.offerCancelled?.()) {
      pending.rest?.surface.dispose();
      // Covered events still run; the quiet flight's own Classic does not.
      runAll(pending.classics.slice(1));
      return;
    }
    if (pending.spec.removal && skipsQuietRemoval(pending.spec.removal)) {
      pending.rest?.surface.dispose();
      pending.spec.removal.onLanded?.();
      return;
    }
    if (pending.spec.draw && (drawCancelled(pending.spec.draw) || skipsDrawMotion()
        || usePreferencesStore.getState().animationSpeedMultiplier <= 0)) {
      pending.rest?.surface.dispose();
      return;
    }
    if (this.state !== "ready" || !this.scene) {
      pending.rest?.surface.dispose();
      runAll(pending.classics);
      return;
    }
    const { spec, presentedMs, source, rest, classics } = pending;
    // A released card is still settling while its face loads, so take over from
    // where that same hand or wing card is now. Everything else (a gone card, a
    // collapsing stack, a tile frozen where it rests) keeps the offered pose.
    const carried = !rest && source?.matches("[data-hand-card], [data-zone-fan-card]");
    let from = pending.from;
    if (carried && source?.isConnected && source.offsetWidth > 0 && this.canvas) {
      const origin = this.canvas.getBoundingClientRect();
      from = spec.removal
        ? measureQuietRemovalCardPose(source, origin, spec.route.from, spec.removal.bounds ?? origin)
        : measureCardPose(source, origin);
      if (!from && spec.removal) {
        runAll(classics);
        return;
      }
    }
    this.start(this.scene, spec, presentedMs, from, this.scene.uploadFace(image), rest ?? null, classics);
  }

  private takePending(objectId: ObjectId, token: number): PendingStart | null {
    const pending = this.pending.get(objectId);
    if (pending?.token !== token) return null;
    pending.untrackOffer?.();
    this.takeFace(token);
    pending.stopAbortWatch?.();
    this.pending.delete(objectId);
    return pending;
  }

  private start(
    scene: CardVfxScene,
    spec: CardFlightSpec,
    presentedMs: number,
    from: CardPose | null,
    front: Texture | null,
    rest: BoardSurface | null,
    classics: readonly (() => void)[],
  ) {
    const { objectId, route, snapshotSeq, board, draw, removal, drain } = spec;
    if (draw && drawCancelled(draw)) {
      front?.dispose();
      rest?.surface.dispose();
      return;
    }
    const projection = draw && { objectId, snapshotSeq, projectionEpoch: draw.projectionEpoch };
    const fan = draw && createHandSettleTracker(route.ownerId);
    const raiseNow = draw ? createDrawRaiseFollower(route.ownerId) : undefined;
    const holder = this.nextToken++;
    const spectator = useMultiplayerStore.getState().isSpectator || useGameStore.getState().gameMode === "spectate";
    const viewer = spectator ? null : getPlayerId();
    const { showOpponentsSleeves } = usePreferencesStore.getState();
    const localImages = useGameSleeveImage.getState();
    const { gameId } = useGameStore.getState();
    let stopped = false;
    let landed = false;
    let releaseDraw = () => {};
    let finishTail = () => {};
    const finishDraw = () => {
      if (stopped) return;
      stopped = true;
      draw?.signal?.removeEventListener("abort", finishDraw);
      releaseDraw();
      finishTail();
    };
    if (draw) releaseDraw = useAnimationStore.getState().holdDrawVeil(objectId);
    const now = performance.now();
    const remainingDelay = Math.max(0, presentedMs + (drain?.delayMs ?? spec.delayMs) - now);
    const renderedDrain = drain && { ...drain, delayMs: remainingDelay };
    let quiet: QuietFlightWatcher | undefined;
    let started: boolean;
    try {
      started = scene.startCardFlight({
        onContextLost: board ? () => runAll(classics) : undefined,
        departureLocalImage: gameSleeveUrlForSeat(localImages, gameId, spec.startBack?.seat, viewer),
        arrivalLocalImage: gameSleeveUrlForSeat(localImages, gameId, spec.endBack?.seat, viewer),
        departureBack: spec.startBack,
        arrivalBack: spec.endBack,
        viewer,
        showOpponentsSleeves,
        objectId,
        route,
        from,
        front,
        flip: flipFor(spec),
        pace: spec.pace,
        delayMs: remainingDelay + (drain ? spec.delayMs - drain.delayMs : 0),
        wash: board?.timing?.wash ?? null,
        drain: renderedDrain,
        board,
        cancelled: removal && (() => quiet?.cancelled() ?? false),
        rest,
        tier: this.tier,
        landingColors: spec.endColors,
        aim: (origin) => {
          if (board) {
            const pose = board.aim();
            return pose ? { kind: "provisional", el: null, pose: { ...pose, x: pose.x - origin.left, y: pose.y - origin.top } }
              : { kind: "hold" };
          }
          if (draw) return resolveDrawAim(route, objectId, origin, committed(snapshotSeq), draw.anchors.to, fan, raiseNow?.());
          return drain ? this.quietGraveyardAim(route, objectId, origin) : this.aim(route, objectId, origin);
        },
        committed: () => committed(snapshotSeq),
        // A pile stands in for its card before the commit moves it there, so
        // the card's old surface stays veiled until then.
        onRelease: (reason) => {
          // The commit owner holds the object-wide veil for the flight and
          // releases it at landing, never waiting for later dispose work.
          if (board) {
            if (reason === "land") board.complete();
            return;
          }
          if (quiet?.cancelled()) return;
          if (!draw) {
            if (drain && reason === "land") this.pulseGraveyardLanding(route, objectId, spec.pace, snapshotSeq);
            quiet?.landed();
            this.releaseAfterCommit(objectId, "flight", holder, snapshotSeq, removal && {
              ...removal,
              look: drain ? "graveyard" : "exile",
              retire: quiet?.retire,
            });
          } else {
            landed = true;
            releaseDraw();
          }
        },
        ...(projection && { draw: {
          cancelled: () => stopped,
          faceWithdrawn: () => drawFaceWithdrawn(useGameStore.getState(), projection),
          dispose: (cancelled: boolean) => {
            if (!cancelled || landed || stopped) {
              finishDraw();
              return;
            }
            // Context loss is reported just after the scene disposes its effects.
            queueMicrotask(() => {
              if (!stopped && this.state === "lost") runAll(classics);
              finishDraw();
            });
          },
        } }),
      });
    } catch (error) {
      releaseDraw();
      throw error;
    }
    if (!started) {
      releaseDraw();
      front?.dispose();
      rest?.surface.dispose();
      runAll(classics);
      return;
    }
    if (draw || board) {
      // The scene can replace an earlier flight without its release callback.
      // Draws and committed board flights already have their own veil owner.
      const previous = this.veilHolds.get(objectId)?.flight;
      if (previous != null) {
        this.cancelCommitWait(previous.holder);
        this.quietCancels.get(previous.holder)?.();
        this.release(objectId, "flight", previous.holder);
      }
      // A flight disposed synchronously inside startCardFlight already finished
      // this draw and released its veil; nothing is left to track or wait for.
      if (draw && !stopped) {
        if (drawCancelled(draw)) finishDraw();
        else {
          finishTail = trackFlight(snapshotSeq, finishDraw, true);
          draw.signal?.addEventListener("abort", finishDraw, { once: true });
        }
      }
    } else {
      // Only a quiet removal hides its source surface; main's card flights
      // keep the object-wide hold that also hides the destination until landing.
      // A flight into Exile keeps it too: the card's ghost under a holder mounts
      // at commit, and the flight is still carrying the card.
      const surface: FlightVeilScope = route.to === "Exile" ? "all" : removal?.departingSurface ?? "all";
      this.hold(objectId, "flight", holder, surface);
      if (removal) quiet = this.watchQuietRemoval(objectId, "flight", holder, snapshotSeq, removal);
    }
  }

  private startBoardEffect(objectId: ObjectId) {
    const holder = this.nextToken++;
    this.boardEffects.set(objectId, holder);
    return holder;
  }

  // An object stays veiled while any of its holds stands, and each slot's
  // hold covers its own scope: the union of live scopes applies, and a hold on
  // an arrival surface survives a quiet hold scoped to a departed zone. A new
  // effect in a slot takes over its predecessor's hold, and any commit wait it
  // was held under: a handoff, with no unveil in between.
  private hold(objectId: ObjectId, slot: VeilSlot, holder: number, surface: FlightVeilScope = "all") {
    let holds = this.veilHolds.get(objectId);
    if (!holds) {
      holds = { flight: null, board: null };
      this.veilHolds.set(objectId, holds);
    }
    const next = { holder, release: holdFlightVeil(objectId, surface) };
    const previous = holds[slot];
    holds[slot] = next;
    if (previous !== null) {
      this.cancelCommitWait(previous.holder);
      this.quietCancels.get(previous.holder)?.();
      previous.release();
    }
  }

  private watchQuietRemoval(
    objectId: ObjectId,
    slot: VeilSlot,
    holder: number,
    snapshotSeq: number,
    removal: NonNullable<CardFlightSpec["removal"]>,
  ): QuietFlightWatcher {
    const { signal, onLanded, returnedToZone, departingSurface, departingIncarnation } = removal;
    let cancelled = false;
    let landed = false;
    let finishLandedVeil: (() => void) | undefined;
    let cancelReturnWait: (() => void) | undefined;
    let cancelLaterReturnWait: (() => void) | undefined;
    const retire = () => {
      signal?.removeEventListener("abort", cancel);
      this.quietCancels.delete(holder);
      finishTail();
      finishLandedVeil?.();
      cancelReturnWait?.();
      cancelReturnWait = undefined;
      cancelLaterReturnWait?.();
      cancelLaterReturnWait = undefined;
    };
    const cancel = () => {
      if (cancelled) return;
      cancelled = true;
      retire();
      this.cancelCommitWait(holder);
      this.release(objectId, slot, holder);
      if (!landed) onLanded?.();
    };
    const finishTail = trackFlight(snapshotSeq, cancel);
    this.quietCancels.set(holder, cancel);
    signal?.addEventListener("abort", cancel, { once: true });
    cancelReturnWait = cancelReturnedQuietRemoval(snapshotSeq, cancel, { returnedToZone, signal });
    // A later board update can return the object to the zone it left while
    // the effect is still playing. Release the hold and stop the effect now;
    // waiting for onArrive would keep the returned card hidden for the rest
    // of the animation.
    cancelLaterReturnWait = cancelLaterReturnedQuietRemoval(objectId, snapshotSeq, cancel, {
      departingSurface, departingIncarnation,
    });
    if (cancelled) {
      cancelReturnWait?.();
      cancelLaterReturnWait?.();
    }
    return {
      cancelled: () => {
        if (!cancelled && skipsQuietRemoval(removal)) cancel();
        return cancelled || signal?.aborted === true;
      },
      retire,
      landed: () => {
        if (landed) return;
        landed = true;
        finishLandedVeil = trackLandedVeil(snapshotSeq, cancel);
        finishTail();
        onLanded?.();
      },
    };
  }

  /** A landed effect must not expose the pre-commit surface again. */
  private releaseAfterCommit(
    objectId: ObjectId, slot: VeilSlot, holder: number, snapshotSeq: number,
    quiet?: QuietRemovalVeilOptions & { look: "graveyard" | "exile"; retire?: () => void },
  ) {
    if (this.veilHolds.get(objectId)?.[slot]?.holder !== holder) return;
    let released = false;
    const release = () => {
      released = true;
      this.commitWaits.delete(holder);
      quiet?.retire?.();
      this.release(objectId, slot, holder);
    };
    const cancel = quiet
      ? releaseQuietRemovalVeil(objectId, quiet.look, snapshotSeq, release, quiet)
      : releaseFlightVeilOnCommit(snapshotSeq, release);
    if (!released) this.commitWaits.set(holder, cancel);
  }

  private cancelCommitWait(holder: number) {
    this.commitWaits.get(holder)?.();
    this.commitWaits.delete(holder);
  }

  private measureSource(spec: CardFlightSpec, source: HTMLElement | null): CardPose | null {
    if (!this.canvas) return null;
    const origin = this.canvas.getBoundingClientRect();
    if (spec.board) {
      const { from } = spec.board;
      return { ...from, x: from.x - origin.left, y: from.y - origin.top };
    }
    if (spec.draw) {
      const { from } = spec.draw.anchors;
      return from && { ...from, x: from.x - origin.left, y: from.y - origin.top };
    }
    if (!source) return null;
    const pose = spec.removal
      ? measureQuietRemovalCardPose(source, origin, spec.route.from, spec.removal.bounds ?? origin)
      : measureCardPose(source, origin);
    if (pose && spec.route.from === "Stack") this.lastStackPose = pose;
    return pose;
  }

  private aim(route: CardFlightRoute, objectId: ObjectId, origin: DOMRectReadOnly): Aim {
    const aim = resolveAim(route, objectId, origin, this.lastStackPose);
    if (route.to === "Stack" && aim.kind !== "hold" && aim.el) this.lastStackPose = aim.pose;
    return aim;
  }

  private quietGraveyardAim(route: CardFlightRoute, objectId: ObjectId, origin: DOMRectReadOnly): Aim {
    const aim = this.aim(route, objectId, origin);
    if (aim.kind !== "hold"
      && aim.pose.x >= 0 && aim.pose.x <= origin.width
      && aim.pose.y >= 0 && aim.pose.y <= origin.height) return aim;
    for (const seat of document.querySelectorAll<HTMLElement>(`[data-player-hud="${route.ownerId}"]`)) {
      const pose = measureCardPose(seat, origin);
      if (pose.w > 0 && pose.h > 0 && pose.x >= 0 && pose.x <= origin.width && pose.y >= 0 && pose.y <= origin.height) {
        return { kind: "provisional", el: seat, pose };
      }
    }
    return { kind: "hold" };
  }

  private pulseGraveyardLanding(route: CardFlightRoute, objectId: ObjectId, pace: number, snapshotSeq: number) {
    if (!this.canvas) return;
    const aim = this.quietGraveyardAim(route, objectId, this.canvas.getBoundingClientRect());
    if (aim.kind === "hold" || !aim.el || typeof aim.el.animate !== "function") return;
    const pulse = aim.el.animate([
      { boxShadow: "0 0 18px 5px rgba(199,204,214,0.6)" },
      { boxShadow: "0 0 0 0 rgba(199,204,214,0)" },
    ], { duration: QUIET_REMOVAL_PULSE_MS * pace, easing: "ease-out" });
    const finish = trackFlight(snapshotSeq, () => pulse.cancel());
    void pulse.finished.then(finish, finish);
  }

  /** Releases `holder`'s hold, if it still has it, and unveils the object
   *  once nothing holds it. */
  private release(objectId: ObjectId, slot: VeilSlot, holder: number) {
    if (slot === "board" && this.boardEffects.get(objectId) === holder) this.boardEffects.delete(objectId);
    const holds = this.veilHolds.get(objectId);
    const held = holds?.[slot];
    if (!held || held.holder !== holder) return;
    holds[slot] = null;
    held.release();
    if (holds.flight !== null || holds.board !== null) return;
    this.veilHolds.delete(objectId);
  }

  // Context loss and unmount: every waiting event presents Classic, and every
  // veil this layer holds is released.
  private releaseAll() {
    const waiting = [...this.faceRequests.values()];
    for (const request of waiting) clearTimeout(request.deadline);
    this.faceRequests.clear();
    this.publish();
    for (const request of waiting) request.failed();
    for (const cancel of this.quietCancels.values()) cancel();
    for (const stop of this.commitWaits.values()) stop();
    this.commitWaits.clear();
    for (const holds of this.veilHolds.values()) {
      holds.flight?.release();
      holds.board?.release();
    }
    this.veilHolds.clear();
    this.boardEffects.clear();
    this.sweeps.clear();
    this.fireBatch = null;
  }

  private publish() {
    this.publishRequests([...this.faceRequests.values()]);
  }
}

const CANVAS_STYLE: CSSProperties = {
  position: "fixed",
  inset: 0,
  width: "100%",
  height: "100%",
  pointerEvents: "none",
  // Above the board grid's stacking context (hand and stack), below modals.
  zIndex: 45,
  visibility: "hidden",
};

export const CORS_ONLY_SEARCH_PARAM = "cors";

/** The URL the layer requests for a card back. The app's plain `<img>`s of a
 *  remote back's URL leave a response without CORS headers in the HTTP cache,
 *  which a CORS request for the same URL would reuse and fail on. A remote back
 *  is therefore requested under a query parameter no other code requests, and
 *  the CDN serves the same bytes with CORS headers. Installed pack sources are
 *  local and pass through unchanged. */
export function corsOnlySrc(source: Extract<CardImageSource, { src: string }>): string {
  if (source.kind !== "remote") return source.src;
  const url = new URL(source.src);
  url.searchParams.set(CORS_ONLY_SEARCH_PARAM, "1");
  return url.toString();
}

/** Loads the card back the DOM shows, through `corsOnlySrc`, and reports it
 *  once: the loaded image, or `null` when every source failed. */
function CardBackLoader({ onSettled }: { onSettled: (image: HTMLImageElement | null) => void }) {
  const { src, source, isLoading, advanceFailedSource } = useCardBackImage();

  useEffect(() => {
    if (!isLoading && !src) onSettled(null);
  }, [isLoading, onSettled, src]);

  if (!source || source.kind === "fallback") return null;
  return (
    <img
      src={corsOnlySrc(source)}
      alt=""
      crossOrigin="anonymous"
      onLoad={(event) => onSettled(event.currentTarget)}
      // The ladder advances on the source's own URL, not the rewritten one.
      onError={() => advanceFailedSource?.(source.src)}
    />
  );
}

export const CardVfxLayer = forwardRef<CardVfxLayerHandle, CardVfxLayerProps>(
  function CardVfxLayer({ tier }, ref) {
    const canvasRef = useRef<HTMLCanvasElement>(null);
    const [faceRequests, setFaceRequests] = useState<FaceRequest[]>([]);
    const [controller] = useState(() => new CardVfxController(setFaceRequests, tier));

    useImperativeHandle(ref, () => ({
      present: (spec, classic, onImpact) => controller.present(spec, classic, onImpact),
    }), [controller]);

    useEffect(() => {
      const canvas = canvasRef.current;
      if (!canvas) return;
      controller.mount(canvas);
      return () => controller.unmount();
    }, [controller]);

    useEffect(() => {
      controller.setTier(tier);
    }, [controller, tier]);

    return (
      <>
        <canvas ref={canvasRef} data-card-vfx aria-hidden="true" style={CANVAS_STYLE} />
        <div hidden aria-hidden="true">
          <CardBackLoader onSettled={controller.backSettled} />
          {faceRequests.map(({ token, face, size }) => (
            <ResolvedAnimationImage
              key={token}
              snapshot={face}
              size={size}
              alt=""
              fallback={null}
              crossOrigin="anonymous"
              onReady={(image) => controller.faceReady(token, image)}
              onExhausted={() => controller.faceFailed(token)}
            />
          ))}
        </div>
      </>
    );
  },
);
