import type { CombatStrikeBand } from "../../animation/combatStrike.ts";
import { FIXED_SLAM } from "../../animation/combatStrike.ts";
import { SWING_BOW_PX, swingPoseAt, touchPoint, windUpPeak } from "../../animation/swingPath.ts";
import { CARD_SURFACE_IDENTITY_ATTRIBUTES, measureSurface, viewportVector, type CardPose } from "./cardVfx/cardAnchors.ts";
import { GAME_Z } from "../../constants/ui.ts";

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

/** Register finite combat motion with the overlay's existing cancellation owner. */
export function ownCombatMotion(dispose: () => void, signal?: AbortSignal): () => void {
  let stopped = false;
  const swing = {
    cancel: () => {
      if (stopped) return;
      stopped = true;
      signal?.removeEventListener("abort", swing.cancel);
      liveSwings.delete(swing);
      dispose();
    },
  };
  liveSwings.add(swing);
  signal?.addEventListener("abort", swing.cancel, { once: true });
  if (signal?.aborted) swing.cancel();
  return swing.cancel;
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

/** How much the raised card grows at a full raise. */
const RAISE_SCALE = 0.24;

/** Room a card takes at contact beyond its resting size: the last of the raise, the pitch and the squash. */
const CONTACT_REACH = 1.06;

/**
 * The share of the wind-up there is room for, 0 to 1. A card draws back by a
 * fraction of the whole line to its target, so a far target would pull a card at
 * the edge of the board off the screen, into its corner. A card with the room
 * keeps the whole wind-up.
 */
function windUpRoom(card: HTMLElement, box: DOMRectReadOnly, dx: number, dy: number, band: CombatStrikeBand): number {
  const grid = card.closest("[data-board-grid]")?.getBoundingClientRect();
  const board = grid && grid.width > 0 && grid.height > 0 ? grid : new DOMRect(0, 0, window.innerWidth, window.innerHeight);
  const peak = windUpPeak(band);
  const grown = (RAISE_SCALE * swingPoseAt(peak.atMs, band).lift) / 2;
  const share = (pull: number, room: number) => (pull > 0 ? Math.max(0, room) / pull : 1);
  const pullX = dx * peak.s;
  const pullY = dy * peak.s;
  return Math.min(
    1,
    share(-pullX, box.left - box.width * grown - Math.max(0, board.left)),
    share(pullX, Math.min(window.innerWidth, board.right) - box.right - box.width * grown),
    share(-pullY, box.top - box.height * grown - Math.max(0, board.top)),
    share(pullY, Math.min(window.innerHeight, board.bottom) - box.bottom - box.height * grown),
  );
}

/** How far an attacker's arrow stands out past its card, on the side that faces the target (`dy` down or up). */
function arrowReach(card: HTMLElement, dy: number): number {
  const arrow = card.querySelector("[data-attack-arrow]")?.getBoundingClientRect();
  if (!arrow) return 0;
  const box = card.getBoundingClientRect();
  return Math.max(0, dy > 0 ? arrow.bottom - box.bottom : box.top - arrow.top);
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
 * `stopAt` is a box the card must not cover (a life total that is about to
 * change): the card stops with its leading edge against it, not on its middle.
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
  stopAt?: DOMRectReadOnly | null,
): boolean {
  activeSlams.get(element)?.finish?.();
  if (activeSlams.has(element) || !element.isConnected) return false;
  const surface = swingSurface(element);
  const sprite = surface.element;
  const band = strike ?? FIXED_SLAM;
  const rect = sprite.getBoundingClientRect();
  const active: ActiveSwing = { sprite, home: sprite === element ? rect : undefined };
  activeSlams.set(element, active);
  const from = { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 };
  const to = stopAt
    ? touchPoint(
      from,
      stopAt,
      (rect.width / 2) * CONTACT_REACH,
      (rect.height / 2) * CONTACT_REACH + arrowReach(sprite, targetY - from.y),
    )
    : { x: targetX, y: targetY };
  const dx = to.x - from.x;
  const dy = to.y - from.y;
  const distance = Math.hypot(dx, dy);
  const unit = rect.height > 0 ? rect.height / DRAWN_CARD_HEIGHT_PX : 1;
  // Unit direction toward the target; the bow goes across it.
  const ux = distance > 0 ? dx / distance : 0;
  const uy = distance > 0 ? dy / distance : 0;
  // The path is authored in viewport pixels and moves the element through its
  // own translate property, so convert its vectors into the element's axes:
  // a fitted seat's zoom or a transformed row otherwise scales the travel and
  // stops the card short.
  const travel = viewportVector(sprite, dx, dy);
  const across = viewportVector(sprite, uy, -ux);

  const windUp = windUpRoom(element, rect, dx, dy, band);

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

  // Paint the path at a base-time sample. The visible swing is sampled on the
  // frame clock, but contact has its own exact sample below.
  const paint = (baseMs: number) => {
    const pose = swingPoseAt(baseMs, band);
    const s = pose.s < 0 ? pose.s * windUp : pose.s;
    const bow = SWING_BOW_PX * unit * pose.lift;
    sprite.style.translate = `${travel.x * s + across.x * bow}px ${travel.y * s + across.y * bow}px`;

    const scale = 1 + RAISE_SCALE * pose.lift;
    sprite.style.scale = `${scale * (1 + pose.squash * 0.6)} ${scale * (1 - pose.squash)}`;

    sprite.style.rotate = pose.roll !== 0 ? `${pose.roll.toFixed(2)}deg` : original.rotate;

    const shadow =
      pose.lift > 0.02
        ? `drop-shadow(${22 * unit * pose.lift}px ${34 * unit * pose.lift}px ${7 * unit}px rgba(0, 0, 0, ${(0.68 - 0.14 * pose.lift).toFixed(2)}))`
        : "";
    sprite.style.filter = shadow ? (ownFilter ? `${ownFilter} ${shadow}` : shadow) : ownFilter;
  };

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
      // Paint the exact contact sample, as the copied combat swing does at its
      // contact timer. Drawing only the rAF samples leaves s < 1 on both sides
      // of flightMs, so the card stops short of the target before returning.
      paint(band.flightMs);
      onImpact();
      // The impact may have ended the run synchronously (a queue clear from a
      // store subscriber); never write the swing back over the card then.
      if (ended) return;
      requestAnimationFrame(frame);
      return;
    }

    // The path is authored in base milliseconds; pace stretches all of it.
    paint(elapsed / speedMultiplier);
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

const travellingCards = new Map<number, CardPose[]>();
/** Swings in flight per card. The card is hidden by an attribute of their own, as in `swingSurface`: React owns its inline visibility. */
const combatVeils = new WeakMap<HTMLElement, number>();
let combatCopySequence = 0;

export function travellingCard(id: number): CardPose | undefined {
  return travellingCards.get(id)?.at(-1);
}

/** Capture inherited type, badges and filters without borrowing live identities. */
export function combatCardCopy(source: HTMLElement): HTMLElement {
  const copy = source.cloneNode(true) as HTMLElement;
  const originals = [source, ...source.querySelectorAll<HTMLElement>("*")];
  const copies = [copy, ...copy.querySelectorAll<HTMLElement>("*")];
  originals.forEach((node, index) => {
    const clone = copies[index];
    const style = getComputedStyle(node);
    for (let i = 0; i < style.length; i++) {
      const property = style.item(i);
      clone.style.setProperty(property, style.getPropertyValue(property));
    }
    for (const attribute of [...clone.attributes]) {
      if (attribute.name.startsWith("data-")) clone.removeAttribute(attribute.name);
    }
    clone.style.animation = "none";
    clone.style.transition = "none";
    clone.style.pointerEvents = "none";
  });
  rekeyCardPicture(copy);
  return copy;
}

/** Give each picture its own SVG gradients and clips. */
export function rekeyCardPicture(copy: HTMLElement): void {
  const nodes = [copy, ...copy.querySelectorAll<HTMLElement>("*")];
  const prefix = `combat-copy-${++combatCopySequence}-`;
  const ids = new Map<string, string>();
  for (const node of nodes) {
    if (!node.id) continue;
    const id = prefix + node.id;
    ids.set(node.id, id);
    node.id = id;
  }
  // Preserve SVG gradients and clips locally, including references in inline CSS.
  for (const clone of nodes) for (const attribute of [...clone.attributes]) {
    if ((attribute.name === "href" || attribute.name === "xlink:href") && attribute.value.startsWith("#")) {
      const id = ids.get(attribute.value.slice(1));
      if (id) clone.setAttribute(attribute.name, `#${id}`);
    } else if (attribute.value.includes("url(")) {
      clone.setAttribute(attribute.name, attribute.value.replace(/url\(([^)]*)\)/g, (url: string) => {
        const id = /#([^"'()\s]+)/.exec(url)?.[1];
        return id && ids.has(id) ? url.replace(`#${id}`, `#${ids.get(id)}`) : url;
      }));
    }
  }
}

/** The card in `launcher`'s row that stands for `objectId`, if any. A
 *  counted pile's front card carries every id it stands for in
 *  `data-grouped-ids`; a fitted row can instead put other groups behind the
 *  same launcher, whose first card must not be borrowed for those members. */
function representedCardInRow(launcher: HTMLElement, objectId: number): HTMLElement | null {
  const row = launcher.closest("[data-battlefield-row]");
  if (!row) return null;
  const id = String(objectId);
  for (const card of row.querySelectorAll<HTMLElement>("[data-permanent-card]")) {
    if (card.getAttribute("data-permanent-card") === id) return card;
    const grouped = card.getAttribute("data-grouped-ids");
    if (grouped != null && grouped.split(/\s+/).includes(id)) return card;
  }
  return null;
}

/** A complete member swings in viewport space, outside clipped or turned piles.
 * The original keeps its layout; concurrent members of a counted pile do not
 * hide the representative that still stands for its remaining members.
 * `stopAt` is a box the card stops against instead of covering, as in `applyCardSlam`. */
export function applyCombatSlam(
  element: HTMLElement,
  objectId: number,
  targetX: number,
  targetY: number,
  pace: number,
  band: CombatStrikeBand,
  onImpact: () => void,
  signal?: AbortSignal,
  stopAt?: DOMRectReadOnly | null,
): (() => void) | null {
  // `null`: no swing started, so the caller lands the hit itself.
  if (signal?.aborted || !element.isConnected || !(pace > 0)) return null;
  // A counted launcher supplies the origin, not the image: borrow only a card
  // that actually represents this member, leaving both the card and button in
  // place. Otherwise no card swings and the hit lands on its own clock.
  const source = element.hasAttribute("data-creature-pile-launcher")
    ? representedCardInRow(element, objectId)
    : element;
  if (!source) return null;
  const { pose, opacity } = measureSurface(source, { left: 0, top: 0 } as DOMRectReadOnly);
  if (source !== element) {
    const origin = element.getBoundingClientRect();
    pose.x = origin.left + origin.width / 2;
    pose.y = origin.top + origin.height / 2;
  }
  if (!(pose.w > 0 && pose.h > 0)) return null;
  const layoutW = source.offsetWidth || pose.w;
  const layoutH = source.offsetHeight || pose.h;
  const { w, h } = pose;
  const unit = h / DRAWN_CARD_HEIGHT_PX;
  // A turned card reaches as far as its turned box does.
  const turned = (pose.angleDeg * Math.PI) / 180;
  const reach = (along: number, across: number) =>
    ((Math.abs(along * Math.cos(turned)) + Math.abs(across * Math.sin(turned))) / 2) * CONTACT_REACH;
  const to = stopAt ? touchPoint(pose, stopAt, reach(w, h), reach(h, w) + arrowReach(source, targetY - pose.y)) : { x: targetX, y: targetY };
  const dx = to.x - pose.x, dy = to.y - pose.y;
  const length = Math.hypot(dx, dy) || 1;
  const ux = dx / length, uy = dy / length;
  const windUp = windUpRoom(element, element.getBoundingClientRect(), dx, dy, band);
  const layer = document.createElement("div");
  layer.dataset.combatStrike = String(objectId);
  layer.setAttribute("aria-hidden", "true");
  layer.setAttribute("inert", "");
  Object.assign(layer.style, { position: "fixed", inset: "0", pointerEvents: "none", zIndex: String(GAME_Z.handDrag) });
  const shadow = document.createElement("div");
  const motion = document.createElement("div");
  for (const node of [shadow, motion]) {
    Object.assign(node.style, { position: "absolute", width: `${w}px`, height: `${h}px`, left: `${pose.x - w / 2}px`, top: `${pose.y - h / 2}px`, borderRadius: "7px" });
  }
  Object.assign(shadow.style, { background: "#000", filter: `blur(${7 * unit}px)`, opacity: "0" });
  const turn = document.createElement("div");
  Object.assign(turn.style, { width: "100%", height: "100%", transform: `rotate(${pose.angleDeg}deg)` });
  const alreadyHidden = combatVeils.has(source);
  if (alreadyHidden) source.removeAttribute("data-swing-original");
  const copy = combatCardCopy(source);
  if (alreadyHidden) source.setAttribute("data-swing-original", "");
  const filters: string[] = [];
  for (let node: HTMLElement | null = source; node; node = node.parentElement) {
    const filter = getComputedStyle(node).filter;
    if (filter && filter !== "none") filters.push(filter);
  }
  Object.assign(copy.style, {
    position: "relative", left: "auto", top: "auto", margin: "0", width: `${layoutW}px`, height: `${layoutH}px`,
    transform: `scale(${w / layoutW}, ${h / layoutH})`, transformOrigin: "top left",
    translate: "none", rotate: "none", scale: "none", zoom: "1", visibility: "visible",
    opacity: String(opacity), filter: filters.join(" ") || "none",
  });
  turn.append(copy);
  motion.append(turn);
  layer.append(shadow, motion);
  motion.setAttribute("data-slamming", "");
  document.body.append(layer);
  const shared = source !== element || (element.dataset.groupedIds ?? "").trim().includes(" ");
  if (!shared) {
    combatVeils.set(element, (combatVeils.get(element) ?? 0) + 1);
    element.setAttribute("data-swing-original", "");
  }
  const visible = { ...pose };
  const travelling = travellingCards.get(objectId) ?? [];
  travelling.push(visible);
  travellingCards.set(objectId, travelling);
  const start = performance.now();
  let frameId = 0;
  let stopped = false;
  // The hit lands once, however the swing ends: a card that leaves the page or a hidden tab must not strand it.
  let landed = false;
  const land = () => {
    if (landed) return;
    landed = true;
    onImpact();
  };
  const draw = (t: number) => {
    const p = swingPoseAt(t, band, true);
    const bow = SWING_BOW_PX * unit * p.lift;
    const s = p.s < 0 ? p.s * windUp : p.s;
    const x = dx * s + uy * bow, y = dy * s - ux * bow;
    const scale = 1 + RAISE_SCALE * p.lift;
    motion.style.translate = `${x}px ${y}px`;
    motion.style.transform = `perspective(${PERSPECTIVE_PX * unit}px) rotate3d(${-uy}, ${ux}, 0, ${p.pitch}deg) rotate(${p.roll}deg) scale(${scale * (1 + p.squash * .6)}, ${scale * (1 - p.squash)})`;
    shadow.style.translate = `${x + 22 * unit * p.lift}px ${y + 34 * unit * p.lift}px`;
    shadow.style.transform = `scale(${1 + .12 * p.lift})`;
    shadow.style.opacity = p.lift > .02 ? String(.68 - .14 * p.lift) : "0";
    Object.assign(visible, { x: pose.x + x, y: pose.y + y, w: w * scale * (1 + p.squash * .6), h: h * scale * (1 - p.squash), angleDeg: pose.angleDeg + p.roll });
  };
  // Contact has its own clock so a stalled frame cannot drop a visible hit.
  const contact = window.setTimeout(() => {
    if (stopped) return;
    if (element.isConnected && document.visibilityState !== "hidden") draw(band.flightMs);
    land();
  }, band.flightMs * pace);
  // A background tab can suspend RAF indefinitely; the veil still has a deadline.
  const deadline = window.setTimeout(() => stop(), (band.flightMs + band.returnMs) * pace);
  const stop = ownCombatMotion(() => {
    stopped = true;
    clearTimeout(contact);
    clearTimeout(deadline);
    cancelAnimationFrame(frameId);
    motion.removeAttribute("data-slamming");
    layer.remove();
    travelling.splice(travelling.indexOf(visible), 1);

    if (!travelling.length) travellingCards.delete(objectId);
    if (!shared) {
      const left = (combatVeils.get(element) ?? 1) - 1;
      if (left > 0) combatVeils.set(element, left);
      else {
        combatVeils.delete(element);
        element.removeAttribute("data-swing-original");
      }
    }
  }, signal);
  const frame = (now: number) => {
    if (stopped) return;
    const elapsed = (now - start) / pace;
    if (!element.isConnected) { stop(); land(); return; }
    // A frame that arrives after the whole swing (a stalled thread) still lands the hit its overdue contact timer would have.
    if (elapsed >= band.flightMs + band.returnMs) { stop(); land(); return; }
    draw(elapsed);
    frameId = requestAnimationFrame(frame);
  };
  frameId = requestAnimationFrame(frame);
  return stop;
}

interface RecoilPart { x: number; y: number; rock: number; press: number }
const recoils = new WeakMap<HTMLElement, {
  original: { translate: string; rotate: string; scale: string };
  parts: Set<RecoilPart>;
}>();

/** Concurrent blows compose on one defender in its parent's turned axes. */
export function applyCombatKnockback(
  element: HTMLElement,
  dirX: number,
  dirY: number,
  band: CombatStrikeBand,
  pace: number,
  signal?: AbortSignal,
): () => void {
  if (signal?.aborted || !element.isConnected || !(pace > 0)) return () => {};
  element = element.closest<HTMLElement>("[data-group-visual]") ?? element;
  const surface = recoils.get(element) ?? {
    original: { translate: element.style.translate, rotate: element.style.rotate, scale: element.style.scale },
    parts: new Set<RecoilPart>(),
  };
  recoils.set(element, surface);
  // Tells the seat watcher that this card is rocking in place, not being laid out elsewhere.
  element.setAttribute("data-combat-recoil", "");
  const length = Math.hypot(dirX, dirY) || 1;
  const { x: ux, y: uy } = viewportVector(element, dirX / length, dirY / length);
  const weight = band.arc <= .4 ? .25 : band.arc <= .6 ? .5 : band.arc <= .85 ? .75 : 1;
  const part: RecoilPart = { x: 0, y: 0, rock: 0, press: 1 };
  surface.parts.add(part);
  const paint = () => {
    let x = 0, y = 0, rock = 0, press = 1;
    for (const p of surface.parts) { x += p.x; y += p.y; rock += p.rock; press *= p.press; }
    const base = surface.original.translate === "none" ? "" : surface.original.translate;
    element.style.translate = `calc(${base.split(" ")[0] || "0px"} + ${x}px) calc(${base.split(" ")[1] || "0px"} + ${y}px)`;
    element.style.rotate = `calc(${surface.original.rotate && surface.original.rotate !== "none" ? surface.original.rotate : "0deg"} + ${rock}deg)`;
    const [bx = 1, by = bx] = (surface.original.scale && surface.original.scale !== "none" ? surface.original.scale : "1").split(" ").map(Number);
    element.style.scale = `${bx * press} ${by * press}`;
  };
  const start = performance.now();
  let frameId = 0;
  let stopped = false;
  const deadline = window.setTimeout(() => stop(), CARD_KNOCKBACK_MS * pace);
  const stop = ownCombatMotion(() => {
    stopped = true;
    clearTimeout(deadline);
    cancelAnimationFrame(frameId);
    surface.parts.delete(part);
    if (surface.parts.size) paint();
    else {
      Object.assign(element.style, surface.original);
      element.removeAttribute("data-combat-recoil");
      recoils.delete(element);
    }
  }, signal);
  const frame = (now: number) => {
    if (stopped) return;
    const k = (now - start) / pace / 1000;
    if (!element.isConnected || k >= .8) { stop(); return; }
    const push = (7 + 8 * weight) * (1 - Math.exp(-k * 40)) * Math.exp(-k * 6);
    part.x = ux * push;
    part.y = uy * push;
    part.rock = (4 + 7 * weight) * Math.exp(-k * 8) * Math.sin(k * 22);
    part.press = 1 - .05 * (1 - Math.exp(-k * 50)) * Math.exp(-k * 9);
    paint();
    frameId = requestAnimationFrame(frame);
  };
  frameId = requestAnimationFrame(frame);
  return stop;
}
