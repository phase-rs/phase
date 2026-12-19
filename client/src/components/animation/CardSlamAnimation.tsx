import type { CombatStrikeBand } from "../../animation/combatStrike.ts";
import { FIXED_SLAM } from "../../animation/combatStrike.ts";
import { SWING_BOW_PX, swingPoseAt } from "../../animation/swingPath.ts";
import { CARD_SURFACE_IDENTITY_ATTRIBUTES } from "./cardVfx/cardAnchors.ts";

/** Height of the card the swing was drawn on; its pixel distances scale from it. */
const DRAWN_CARD_HEIGHT_PX = 102;
/** Distance of the viewer from the table at that card height, for the pitch's depth. */
const PERSPECTIVE_PX = 600;
/** Spacing of the sampled pitch keyframes, in base milliseconds. */
const PITCH_SAMPLE_MS = 16;

/**
 * The whole swing's pitch as one animation added to the element's own
 * transform. `null` where element animations are unavailable.
 */
function pitchAnimation(
  element: HTMLElement,
  band: CombatStrikeBand,
  speedMultiplier: number,
  axisX: number,
  axisY: number,
  unit: number,
): Animation | null {
  if (typeof element.animate !== "function") return null;
  const totalMs = band.flightMs + band.returnMs;
  const samples = Math.ceil(totalMs / PITCH_SAMPLE_MS);
  const frames = Array.from({ length: samples + 1 }, (_, index) => {
    const { pitch } = swingPoseAt((totalMs * index) / samples, band);
    return {
      transform: `perspective(${PERSPECTIVE_PX * unit}px) rotate3d(${axisX}, ${axisY}, 0, ${pitch.toFixed(2)}deg)`,
    };
  });
  return element.animate(frames, { duration: totalMs * speedMultiplier, composite: "add" });
}

interface ActiveSwing {
  sprite: HTMLElement;
  home?: DOMRect;
  /** Set once the hit has landed: ends the return so the card can swing again. */
  finish?: () => void;
}

/**
 * Elements with a slam or knockback currently in flight. A collapsed identical-
 * permanent group renders one representative card for the whole swarm, so
 * several DamageDealt events in the same combat step resolve to the *same* DOM
 * node. Without this guard each would start its own rAF loop fighting over the
 * element's `translate`/`scale`. We animate it once; callers fall back to a
 * floating number for the rest (so every hit still shows a number).
 */
const activeSlams = new WeakMap<HTMLElement, ActiveSwing | null>();

/** Only the impact mask follows the moving copy. Normal lookups keep the original. */
export function swingSprite(card: HTMLElement): HTMLElement | undefined {
  return activeSlams.get(card)?.sprite;
}

/** An in-place swing moves the real card until its return ends. For a lifted
 * copy the original stays in its row and follows any scrolling there. */
export function swingHome(card: HTMLElement): DOMRect | undefined {
  return activeSlams.get(card)?.home;
}

/** Every lifted swing this module is running, so the presentation can end them
 *  all when it abandons the run. Each entry removes itself on landing or cancel. */
interface LiveSwing {
  cancel: () => void;
}
const liveSwings = new Set<LiveSwing>();

/**
 * Ends every lifted swing now: the copy leaves, its card is shown again and a
 * hit that has not landed is dropped. The animation host owns the run, so it
 * calls this when a presentation is cancelled, a session is replaced or the
 * overlay unmounts, but not when the last step simply ends. A swing whose card leaves the document also ends itself, so a copy
 * can never outlive the card it copies.
 */
export function cancelCardSlams(): void {
  for (const swing of [...liveSwings]) swing.cancel();
}

/** Attributes other surfaces resolve a battlefield card by, from the anchor
 *  module's single list. A lifted copy must not answer for the card it copies. */
const SURFACE_IDENTITY_SELECTOR = CARD_SURFACE_IDENTITY_ATTRIBUTES.map(
  (attribute) => `[${attribute}]`,
).join(",");

/** A card's swing surface: the card itself, or a fixed copy lifted out of a
 *  scroll box that clips it. The crowded-creature grid scrolls its cards, so
 *  the swing has to leave that box to reach its target; a fixed copy escapes
 *  the scroll clip while the card stays in place (hidden) and keeps the grid's
 *  layout intact. The copy is inserted beside the card, so it inherits the same
 *  CSS tokens the card renders with. */
interface SwingSurface {
  element: HTMLElement;
  /** Drops the copy and shows the card again; a no-op on the card itself. */
  release: () => void;
}

/** A scroll box that clips the cards it scrolls. Marked by the layout (the
 *  crowded-creature grid, a scrolling creature row and the zone drawer), so a swing leaving one is lifted
 *  out of it instead of being cut off at its edge. */
const SWING_CLIP_SELECTOR = "[data-card-swing-clip], [data-battlefield-clip]";

/** Keep the copy out of object lookup, but let impact effects follow it. */
export function paintedSwing(card: HTMLElement): HTMLElement {
  return swingSprite(card) ?? card;
}

/** The card's laid-out box, without its own transform (a tapped card is
 *  rotated, which would inflate the bounding box). */
function layoutRect(element: HTMLElement): DOMRect {
  const transform = element.style.transform;
  element.style.transform = "none";
  const rect = element.getBoundingClientRect();
  element.style.transform = transform;
  return rect;
}

function swingSurface(card: HTMLElement): SwingSurface {
  if (card.parentElement?.closest(SWING_CLIP_SELECTOR) == null) {
    return { element: card, release: () => {} };
  }
  const rect = layoutRect(card);
  if (!(rect.width > 0 && rect.height > 0)) return { element: card, release: () => {} };

  const face = card.cloneNode(true) as HTMLElement;
  // Identity is stripped from the whole subtree, not just the root: a host
  // card renders its attachments and the cards it holds in exile as nested
  // surfaces, and every one of them is an anchor a lookup must not hit here.
  for (const node of [face, ...face.querySelectorAll<HTMLElement>(SURFACE_IDENTITY_SELECTOR)]) {
    for (const attribute of CARD_SURFACE_IDENTITY_ATTRIBUTES) node.removeAttribute(attribute);
  }
  // The moving box uses screen pixels. Its contents keep the original
  // seat's layout pixels, including borders, text, badges and attachments.
  const copy = document.createElement("div");
  const zoom = card.currentCSSZoom || 1;
  face.style.zoom = String(zoom);
  face.style.width = `${rect.width / zoom}px`;
  face.style.height = `${rect.height / zoom}px`;
  face.style.margin = "0";
  face.style.position = "absolute";
  face.style.inset = "0";
  copy.style.transform = face.style.transform;
  face.style.transform = "none";
  copy.appendChild(face);
  copy.setAttribute("data-card-swing-surface", "");
  copy.setAttribute("aria-hidden", "true");
  copy.setAttribute("inert", "");
  copy.style.position = "fixed";
  copy.style.margin = "0";
  copy.style.width = `${rect.width}px`;
  copy.style.height = `${rect.height}px`;
  copy.style.pointerEvents = "none";

  // Place it exactly over the card. A fixed element at (0,0) with no transform
  // of its own reports its fixed containing block's origin, so the card's
  // viewport box maps into that block's coordinates by subtraction. The copy's
  // own transform is restored afterwards, so it leans and slides like the card.
  const transform = copy.style.transform;
  copy.style.transform = "none";
  copy.style.left = "0px";
  copy.style.top = "0px";
  // The seat may be zoomed and sits below the slim bar. Use the unzoomed
  // board grid so the flight and its destination share viewport pixels.
  const host = card.closest("[data-board-grid]") ?? document.body;
  const css = getComputedStyle(card);
  for (const variable of ["--card-w", "--card-h", "--art-crop-w", "--art-crop-h", "--deco-scale", "--card-size-scale"]) {
    copy.style.setProperty(variable, css.getPropertyValue(variable));
  }
  host.appendChild(copy);
  const origin = copy.getBoundingClientRect();
  copy.style.left = `${rect.left - origin.left}px`;
  copy.style.top = `${rect.top - origin.top}px`;
  copy.style.transform = transform;

  // React owns inline visibility for the animation and flight veils. A swing
  // must release only its own hide, even if a new veil arrived in flight.
  card.setAttribute("data-swing-original", "");
  return {
    element: copy,
    release: () => {
      copy.remove();
      card.removeAttribute("data-swing-original");
    },
  };
}

/**
 * Arena-style card swing: animates the card's DOM element (or a fixed copy of
 * it when a scroll box would clip the swing) from its battlefield position
 * along one continuous path to the target and back, raising it as it goes.
 *
 * Uses the independent CSS `translate`/`scale`/`rotate`/`filter` properties so
 * the animation composes on top of Framer Motion's `transform` (rotate,
 * opacity, y) without conflict. `rotate` is the sideways lean. The pitch needs
 * perspective, which only `transform` has, so it is added on top of Framer's
 * with a composited animation. `filter` carries the lift's drop shadow; the
 * element's own inline filter is restored exactly when the swing ends.
 *
 * `start` is when the swing begins on the frame clock (`performance.now()`),
 * so an effect given the same start lands on the same frame.
 *
 * `strike` is the combat strike band carried by the effect (a powerful hit
 * raises further and creeps through a heavy wind-up); omitted, the swing is
 * the fixed `CARD_SLAM_FLIGHT_MS` flight and `CARD_SLAM_TOTAL_MS` total.
 *
 * Returns `true` if the swing started (and will fire `onImpact` unless its card
 * leaves the document or the presentation cancels it with `cancelCardSlams`),
 * or `false` if the element is still on its way to a hit (or rocking from one),
 * letting the caller show a floating number instead of dropping the hit
 * entirely. A card that has landed its hit gives up the rest of its return.
 */
export function applyCardSlam(
  element: HTMLElement,
  targetX: number,
  targetY: number,
  speedMultiplier: number,
  onImpact: () => void,
  start: number,
  strike?: CombatStrikeBand,
  onCancel?: () => void,
): boolean {
  activeSlams.get(element)?.finish?.();
  if (activeSlams.has(element) || !element.isConnected) return false;
  const surface = swingSurface(element);
  const sprite = surface.element;
  const band = strike ?? FIXED_SLAM;
  const rect = sprite.getBoundingClientRect();
  const active: ActiveSwing = { sprite, home: sprite === element ? rect : undefined };
  activeSlams.set(element, active);
  const dx = targetX - (rect.x + rect.width / 2);
  const dy = targetY - (rect.y + rect.height / 2);
  const distance = Math.hypot(dx, dy);
  const unit = rect.height > 0 ? rect.height / DRAWN_CARD_HEIGHT_PX : 1;
  // Unit direction toward the target; the bow goes across it.
  const ux = distance > 0 ? dx / distance : 0;
  const uy = distance > 0 ? dy / distance : 0;

  // Impact and total under pace. There is no separate recoil phase: the swing
  // is its flight followed by its return.
  const impactMs = band.flightMs * speedMultiplier;
  const totalMs = (band.flightMs + band.returnMs) * speedMultiplier;

  // Restore every property this animation writes, exactly as it found it.
  const original = {
    translate: sprite.style.translate,
    scale: sprite.style.scale,
    rotate: sprite.style.rotate,
    filter: sprite.style.filter,
    zIndex: sprite.style.zIndex,
  };
  // `none` cannot be composed with a drop shadow; treat it as no filter.
  const ownFilter = original.filter === "none" ? "" : original.filter;
  let impactFired = false;

  // Elevate above other cards during animation. The marker lifts the battlefield row over the player row
  // (the hand and the viewer's plate) while the swing runs, and tells the seat watcher a swing moves no layout.
  sprite.style.zIndex = "100";
  sprite.setAttribute("data-slamming", "");

  // The card pitches about the axis across its direction of travel, so the
  // leading edge dips.
  let pitching: Animation | null = null;
  if (distance > 0) {
    pitching = pitchAnimation(sprite, band, speedMultiplier, -uy, ux, unit);
    if (pitching) pitching.startTime = start;
  }

  // This call owns the lift and the hit from here on. `end` restores every
  // property the swing wrote, drops the lifted copy and clears the busy guard,
  // whether it lands, its card leaves the document, or the presentation
  // abandons the run. A cancelled swing can never fire its impact afterwards.
  let ended = false;
  let swing: LiveSwing | null = null;
  const end = () => {
    if (ended) return;
    ended = true;
    pitching?.cancel();
    sprite.style.translate = original.translate;
    sprite.style.scale = original.scale;
    sprite.style.rotate = original.rotate;
    sprite.style.filter = original.filter;
    sprite.style.zIndex = original.zIndex;
    sprite.removeAttribute("data-slamming");
    surface.release();
    activeSlams.delete(element);
    if (swing) liveSwings.delete(swing);
    if (!impactFired) {
      impactFired = true;
      onCancel?.();
    }
  };
  swing = { cancel: end };
  liveSwings.add(swing);

  const frame = (now: number) => {
    if (ended) return;

    // The card, or the row holding its lifted copy, was removed. End the swing
    // here: no late hit lands on a surface that is no longer there.
    if (!element.isConnected || !sprite.isConnected) {
      end();
      return;
    }

    const elapsed = now - start;

    // A swing already over (a hidden tab) rests without replaying its hit.
    if (elapsed >= totalMs) {
      end();
      return;
    }

    if (!impactFired && elapsed >= impactMs) {
      impactFired = true;
      active.finish = end;
      onImpact();
      // The impact may have ended the run synchronously (a queue clear from a
      // store subscriber); never write the swing back over the card then.
      if (ended) return;
    }

    // The path is authored in base milliseconds; pace stretches all of it.
    const pose = swingPoseAt(elapsed / speedMultiplier, band);
    const bow = SWING_BOW_PX * unit * pose.lift;
    sprite.style.translate = `${dx * pose.s + uy * bow}px ${dy * pose.s - ux * bow}px`;

    const scale = 1 + 0.24 * pose.lift;
    sprite.style.scale = `${scale * (1 + pose.squash * 0.6)} ${scale * (1 - pose.squash)}`;

    sprite.style.rotate = pose.roll !== 0 ? `${pose.roll.toFixed(2)}deg` : original.rotate;

    const shadow =
      pose.lift > 0.02
        ? `drop-shadow(${22 * unit * pose.lift}px ${34 * unit * pose.lift}px ${7 * unit}px rgba(0, 0, 0, ${(0.68 - 0.14 * pose.lift).toFixed(2)}))`
        : "";
    sprite.style.filter = shadow ? (ownFilter ? `${ownFilter} ${shadow}` : shadow) : ownFilter;

    requestAnimationFrame(frame);
  };

  requestAnimationFrame(frame);
  return true;
}

/** How long a struck card takes to rock back to rest, before pace. */
export const CARD_KNOCKBACK_MS = 800;

/**
 * The struck card's knockback: pushed along the blow (`dirX`, `dirY`) and
 * pressed into the table, rocking as it settles back to rest; a bigger hit
 * rocks it further. Uses the independent `translate`/`rotate`/`scale`
 * properties and shares the slam's busy set, so the two never fight over one
 * element. Returns `false` if the element is already busy.
 */
export function applyCardKnockback(
  element: HTMLElement,
  dirX: number,
  dirY: number,
  amount: number,
  speedMultiplier: number,
): boolean {
  if (activeSlams.has(element)) return false;
  activeSlams.set(element, null);

  const length = Math.hypot(dirX, dirY) || 1;
  const ux = dirX / length;
  const uy = dirY / length;
  // A blow from the left rocks the card clockwise first.
  const tiltDeg = (ux >= 0 ? 1 : -1) * Math.min(4 + 1.2 * amount, 11);
  const durationMs = CARD_KNOCKBACK_MS * speedMultiplier;
  const start = performance.now();

  const frame = (now: number) => {
    const elapsed = now - start;
    if (elapsed >= durationMs) {
      element.style.translate = "";
      element.style.rotate = "";
      element.style.scale = "";
      activeSlams.delete(element);
      return;
    }
    const k = elapsed / 1000 / speedMultiplier;
    const push = 9 * (1 - Math.exp(-k * 40)) * Math.exp(-k * 6);
    element.style.translate = `${ux * push}px ${uy * push}px`;
    element.style.rotate = `${tiltDeg * Math.exp(-k * 8) * Math.sin(k * 22)}deg`;
    element.style.scale = `${1 - 0.05 * (1 - Math.exp(-k * 50)) * Math.exp(-k * 9)}`;
    requestAnimationFrame(frame);
  };

  requestAnimationFrame(frame);
  return true;
}
