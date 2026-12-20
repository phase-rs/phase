// ─── Classic presenter ───
// The DOM and particle presentation the overlay has always owned: floating
// numbers, reveals, arcs, mills, ripple fans, forge-and-flips, death clones,
// pending death images, shake and the step's timers. The presenter holds no
// React state; it writes through the setters the host hands it, and the
// elements' identity lives in the host's records, not here.

import { audioManager } from "../../audio/AudioManager.ts";
import { applyScreenShake } from "../../components/animation/ScreenShake.tsx";
import { swingHome, travellingCard } from "../../components/animation/CardSlamAnimation.tsx";
import { battlefieldSummary, creaturePileButton, isDrawerHandCard, measureDrawHand, measureQuietRemovalCardPose, permanentSurface, playerHudSurface, playerStruckRect, zoneSurface } from "../../components/animation/cardVfx/cardAnchors.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import type { ParticleCanvasHandle } from "../../components/animation/ParticleCanvas.tsx";
import { currentSnapshot } from "../../hooks/useGameDispatch.ts";
import type { VfxQuality } from "../types.ts";
import { type PresentingBounds, visibleRect } from "../../utils/visibleRect.ts";
import { resolvePileSeat } from "../../viewmodel/gameStateView.ts";
import type {
  ActiveCastArc,
  ActiveFloat,
  ActiveMeldForge,
  ActiveMillReveal,
  ActiveReveal,
  ActiveRippleReveal,
  ClassicPresenter,
  DeathClone,
  HandDrawRequest,
  MeldForgeRequest,
  PendingDeath,
  PendingDeathRequest,
  Point,
  QuietRemovalRequest,
  ScreenShakeIntensity,
} from "./types.ts";

let floatIdCounter = 0;
let revealIdCounter = 0;
let shatterIdCounter = 0;
let deathCloneIdCounter = 0;
let castArcIdCounter = 0;
let millRevealIdCounter = 0;
let rippleRevealIdCounter = 0;
let meldForgeIdCounter = 0;

/** The next id for a death effect: a struck card's clone and a ready image's
 *  shatter share one sequence, as they did before the presenters split. */
export function nextDeathCloneId(): number {
  return ++deathCloneIdCounter;
}

/**
 * Resolve the rendered card element for an object id. Collapsed identical-
 * permanent groups (GroupedPermanent collapsed mode) render only their
 * representative card, which carries `data-grouped-ids` listing every id it
 * stands in for — so a non-rendered swarm member falls back to that
 * representative instead of resolving to nothing (no slam, no impact FX).
 */
function findCardElement(objectId: number): HTMLElement | null {
  return (
    document.querySelector<HTMLElement>(`[data-object-id="${objectId}"]`) ??
    document.querySelector<HTMLElement>(`[data-grouped-ids~="${objectId}"]`)
  );
}

/** A stable structural reference; the host owns the actual ref. */
export interface ElementRef<T> {
  readonly current: T | null;
}

export interface ClassicPresenterDeps {
  containerRef: ElementRef<HTMLDivElement>;
  particleRef: ElementRef<ParticleCanvasHandle>;
  pace: number;
  vfxQuality: VfxQuality;
  /** `null` while the reduced-motion query has no answer yet. */
  reduceMotion: boolean | null;
  getPosition: (objectId: number) => DOMRect | undefined;
  setFloats: (update: (previous: ActiveFloat[]) => ActiveFloat[]) => void;
  setDeathClones: (update: (previous: DeathClone[]) => DeathClone[]) => void;
  setReveals: (update: (previous: ActiveReveal[]) => ActiveReveal[]) => void;
  setCastArcs: (update: (previous: ActiveCastArc[]) => ActiveCastArc[]) => void;
  spawnHandDraw: (draw: HandDrawRequest) => void;
  spawnQuietRemoval: (request: QuietRemovalRequest) => void;
  setMillReveals: (update: (previous: ActiveMillReveal[]) => ActiveMillReveal[]) => void;
  setRippleReveals: (update: (previous: ActiveRippleReveal[]) => ActiveRippleReveal[]) => void;
  setMeldForges: (update: (previous: ActiveMeldForge[]) => ActiveMeldForge[]) => void;
  setVignette: (vignette: { damageAmount: number } | null) => void;
  addPendingDeath: (pending: PendingDeath) => void;
  scheduleStepTimeout: (callback: () => void, delay: number) => void;
}

export function createClassicPresenter(deps: ClassicPresenterDeps): ClassicPresenter {
  const objectRect = (objectId: number): DOMRect | null =>
    currentSnapshot.get(objectId) ??
    deps.getPosition(objectId) ??
    findCardElement(objectId)?.getBoundingClientRect() ??
    null;
  const objectPosition = (objectId: number): Point | null => {
    const rect = objectRect(objectId);
    return rect ? { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 } : null;
  };

  /** Query the actual DOM position of a player's HUD element. */
  const playerHudPosition = (playerId: number): Point => {
    const el = playerHudSurface(playerId);
    if (el) {
      // A seat tab scrolled partly out of the split band is aimed at in the part that shows.
      const rect = visibleRect(el);
      return { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 };
    }
    // Fallback: center of screen
    return { x: window.innerWidth / 2, y: window.innerHeight / 2 };
  };

  const screenShake = (intensity: ScreenShakeIntensity): void => {
    // Reduced motion leaves the board still; the hit's number, sound and
    // vignette carry the impact instead.
    if (deps.reduceMotion === true) return;
    const element = deps.containerRef.current;
    if (element) applyScreenShake(element, intensity, deps.pace);
  };

  /** The area a fixed surface may paint in: the board column, a paint
   *  container, or the window when the column has no measured box yet. */
  const presentingBounds = (): PresentingBounds => {
    const board = deps.containerRef.current?.getBoundingClientRect();
    return board && board.width > 0 && board.height > 0
      ? { left: board.left, top: board.top, right: board.right, bottom: board.bottom }
      : { left: 0, top: 0, right: window.innerWidth, bottom: window.innerHeight };
  };

  /** The centre of the part of `rect` that `clip` shows, or null where nothing
   *  of it shows. */
  const visibleCentre = (
    rect: DOMRect,
    clip: { left: number; top: number; right: number; bottom: number },
  ): Point | null => {
    const left = Math.max(rect.left, clip.left);
    const top = Math.max(rect.top, clip.top);
    const right = Math.min(rect.right, clip.right);
    const bottom = Math.min(rect.bottom, clip.bottom);
    return right > left && bottom > top
      ? { x: (left + right) / 2, y: (top + bottom) / 2 }
      : null;
  };

  /** The rendered stack, aimed at the part of it that is actually on screen.
   *  `objectId`'s own entry wins when the stack shows all of it, so a cast
   *  lands on its slot; otherwise the panel's visible part is the anchor. A
   *  collapsed stack translates its panel (and its cards) off its docked edge
   *  while they stay laid out, and a tall pile scrolls entries out of its
   *  scroller, so neither a laid-out rect nor its centre is a visible aim on
   *  its own. Flex Layout and a docked log move the panel too. Today's point is
   *  the last fallback. */
  const stackPosition = (objectId?: number): Point => {
    const bounds = presentingBounds();
    const entry = objectId == null ? null : zoneSurface("Stack", objectId, 0);
    const scroller = document.querySelector<HTMLElement>("[data-stack-pile-scroller]");
    const panel = document.querySelector<HTMLElement>('[data-testid="stack-panel"]');
    const scrollerRect = scroller?.getBoundingClientRect();

    if (entry) {
      const clip = scrollerRect
        ? {
            left: Math.max(bounds.left, scrollerRect.left),
            top: Math.max(bounds.top, scrollerRect.top),
            right: Math.min(bounds.right, scrollerRect.right),
            bottom: Math.min(bounds.bottom, scrollerRect.bottom),
          }
        : bounds;
      const rect = entry.getBoundingClientRect();
      // Only a wholly shown entry is a target; a collapsed or scrolled-away
      // one would put the aim on a sliver or on nothing at all.
      if (
        rect.left >= clip.left &&
        rect.right <= clip.right &&
        rect.top >= clip.top &&
        rect.bottom <= clip.bottom
      ) {
        return { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 };
      }
    }

    const anchor = panel ?? scroller;
    if (anchor) {
      const centre = visibleCentre(anchor.getBoundingClientRect(), bounds);
      if (centre) return centre;
    }

    return { x: window.innerWidth * 0.75, y: window.innerHeight * 0.4 };
  };

  const quietRemovalPosition: ClassicPresenter["quietRemovalPosition"] = (
    id, from, look, owner, libraryPileSeat,
  ) => {
    const bounds = presentingBounds();
    const state = useGameStore.getState().gameState;
    const source = from === "Library" ? null : zoneSurface(from, id, owner);
    const pose = source && measureQuietRemovalCardPose(source, { left: 0, top: 0 } as DOMRectReadOnly, from, bounds);
    if (pose && pose.w > 0 && pose.h > 0) {
      const { x, y, w, h, angleDeg } = pose;
      // Only a box actually departing from the drawer card paints above the drawer.
      const layer: "drawer" | undefined = source && isDrawerHandCard(source) ? "drawer" : undefined;
      return { x: x - w / 2, y: y - h / 2, width: w, height: h, angleDeg, ...(layer && { layer }) };
    }
    const visibleAnchor = (selector: string) => {
      for (const el of document.querySelectorAll(selector)) {
        const point = visibleCentre(visibleRect(el), bounds);
        if (point) return point;
      }
      return null;
    };
    const hud = `[data-player-hud="${owner}"]`;
    const graveyardPile = `[data-graveyard-pile="${resolvePileSeat(state, "graveyard", owner)}"]`;
    const destinationPile = look === "graveyard" ? graveyardPile : `[data-exile-pile="${owner}"]`;
    const origin = from === "Graveyard" ? visibleAnchor(graveyardPile)
      : from === "Library" ? visibleAnchor(`[data-library-pile="${libraryPileSeat ?? resolvePileSeat(state, "library", owner)}"]`)
      : from === "Stack" ? visibleAnchor('[data-testid="stack-panel"]')
      : null;
    // A clipped source aims at its owner's HUD, else its destination pile.
    const point = source
      ? visibleAnchor(hud) ?? visibleAnchor(destinationPile)
      : origin ?? visibleAnchor(destinationPile) ?? visibleAnchor(hud);
    return point ? { x: point.x - 40, y: point.y - 56, width: 80, height: 112 } : null;
  };

  const particles: ClassicPresenter["particles"] = {
    explosion: (x, y, color) => deps.particleRef.current?.explosion(x, y, color),
    spellImpact: (x, y, color) => deps.particleRef.current?.spellImpact(x, y, color),
    playerDamage: (x, y, amount) => deps.particleRef.current?.playerDamage(x, y, amount),
    healEffect: (x, y, amount) => deps.particleRef.current?.healEffect(x, y, amount),
    summonBurst: (x, y, color) => deps.particleRef.current?.summonBurst(x, y, color),
    slamImpact: (x, y, amount) => deps.particleRef.current?.slamImpact(x, y, amount),
    forgeStrike: (x, y, strength) => deps.particleRef.current?.forgeStrike(x, y, strength),
    forgeHeat: (x, y, durationMs) => deps.particleRef.current?.forgeHeat(x, y, durationMs),
    damageFlurry: (fromPoints, to, hitCount, totalDamage, durationMs) =>
      deps.particleRef.current?.damageFlurry(
        fromPoints,
        to,
        hitCount,
        totalDamage,
        durationMs,
      ),
  };

  return {
    spawnFloat: (position, value, color) => {
      const id = ++floatIdCounter;
      deps.setFloats((prev) => [...prev, { id, value, position, color }]);
    },

    spawnDeathClone: (position, cardName) => {
      const id = nextDeathCloneId();
      deps.setDeathClones((previous) => [...previous, { id, position, cardName }]);
    },

    spawnReveal: (position, colors) => {
      const id = ++revealIdCounter;
      deps.setReveals((prev) => [...prev, { id, position, colors }]);
    },

    spawnCastArc: (from, to, snapshot, mode, timeScale) => {
      const id = ++castArcIdCounter;
      deps.setCastArcs((previous) => [
        ...previous,
        { id, from, to, snapshot, mode, timeScale },
      ]);
    },

    spawnHandDraw: deps.spawnHandDraw,
    spawnQuietRemoval: deps.spawnQuietRemoval,
    quietRemovalPosition,
    presentingBounds,
    measureDrawHand,

    spawnMillReveal: (cards, timing, from, to, timeScale) => {
      const id = ++millRevealIdCounter;
      deps.setMillReveals((prev) => [
        ...prev,
        { id, cards, timing, from, to, timeScale },
      ]);
    },

    spawnRippleReveal: (cards, from, timeScale) => {
      const id = ++rippleRevealIdCounter;
      // The fan lays itself out inside the presenting layer's own box: the
      // board column, which a docked log narrows and a short screen shortens.
      // A box with no area yet is no frame; the fan then reads the window.
      const box = deps.containerRef.current?.getBoundingClientRect();
      const frame =
        box && box.width > 0 && box.height > 0
          ? { left: box.left, top: box.top, width: box.width, height: box.height }
          : null;
      deps.setRippleReveals((prev) => [...prev, { id, cards, from, frame, timeScale }]);
    },

    spawnMeldForge: (forge: MeldForgeRequest) => {
      const id = ++meldForgeIdCounter;
      deps.setMeldForges((previous) => [...previous, { id, ...forge }]);
    },

    queuePendingDeath: (request: PendingDeathRequest) => {
      deps.addPendingDeath({
        id: ++shatterIdCounter,
        generation: request.generation,
        snapshot: request.snapshot,
        position: request.position,
        readinessDeadlineMs: request.readinessDeadlineMs,
        timeScale: request.timeScale,
      });
    },

    showVignette: (damageAmount) => deps.setVignette({ damageAmount }),
    clearVignette: () => deps.setVignette(null),

    /** A damage hit landing: its sound, number and shake, and for a player the
     *  vignette. The presenter adds its own particles. */
    landDamageHit: (position, amount, isPlayerTarget, showNumber = true, shakeAmount = amount) => {
      audioManager.playSfx("DamageDealt");
      if (showNumber) {
        const id = ++floatIdCounter;
        deps.setFloats((prev) => [
          ...prev,
          { id, value: -amount, position, color: "#ef4444" },
        ]);
      }

      if (deps.vfxQuality === "full" && deps.containerRef.current) {
        const intensity = shakeAmount >= 7 ? "heavy" : shakeAmount >= 4 ? "medium" : "light";
        screenShake(intensity);
      }

      if (isPlayerTarget) {
        deps.setVignette({ damageAmount: amount });
        setTimeout(() => deps.setVignette(null), 500 * deps.pace);
      }
    },

    particles,
    screenShake,

    objectRect,
    snapshotRect: (objectId) => currentSnapshot.get(objectId),
    registryRect: (objectId) => deps.getPosition(objectId),
    objectPosition,
    playerHudPosition,
    stackPosition,
    damageTargetPosition: (target, combat) => {
      if ("Player" in target) {
        const rect = playerStruckRect(target.Player);
        if (!rect) return playerHudPosition(target.Player);
        return { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 };
      }
      const id = target.Object;
      if (!combat) return objectPosition(id) ?? { x: window.innerWidth / 2, y: window.innerHeight / 2 };
      // A card in flight is hit where it is, not where it left.
      const moving = travellingCard(id);
      if (moving) return { x: moving.x, y: moving.y };
      // Focused multiplayer mounts only one opponent's board. The other
      // creatures still belong to their controllers' visible seat tabs.
      const bounds = presentingBounds();
      const surface = permanentSurface(id);
      if (surface) {
        // A return hit or another blocker's strike can arrive mid-swing.
        const point = visibleCentre(visibleRect(surface, swingHome(surface)), bounds);
        if (point) return point;
      }
      const summary = battlefieldSummary(id);
      if (summary) {
        const point = visibleCentre(visibleRect(summary), bounds);
        if (point) return point;
      }
      const controller = useGameStore.getState().gameState?.objects[id]?.controller;
      const seat = controller == null ? null : playerHudSurface(controller);
      if (!seat) return null;
      // A crowded split board scrolls its seat headers with their panes.
      const rect = visibleRect(seat);
      const centre = visibleCentre(rect, bounds);
      if (!centre) return null;
      // Life changes (including simultaneous lifelink) use the seat centre.
      // Put the creature's damage by the left edge of the visible tab.
      return { x: Math.min(centre.x, Math.max(bounds.left, rect.left) + 4), y: centre.y };
    },
    center: (rect) => ({ x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 }),
    cardElement: (id, combat) => {
      if (!combat) return findCardElement(id);
      // A pile's members behind its front card swing from the pile's button.
      const card = permanentSurface(id) ?? creaturePileButton(id);
      return card && visibleCentre(visibleRect(card, swingHome(card)), presentingBounds()) ? card : null;
    },
    pileRect: (pile, seat) =>
      document.querySelector<HTMLElement>(`[data-${pile}-pile="${seat}"]`)?.getBoundingClientRect() ??
      null,

    scheduleStepTimeout: deps.scheduleStepTimeout,
  };
}
