/**
 * A permanent that changes controller: its card lifts off its old side, crosses
 * to its new one and lands under one glow in that player's seat colour.
 */
import { cubicBezier } from "framer-motion";

import { faceImages, shownCardPose, type CardPose } from "../components/animation/cardVfx/cardAnchors.ts";
import { rekeyCardPicture } from "../components/animation/CardSlamAnimation.tsx";
import { usePreferencesStore } from "../stores/preferencesStore.ts";
import { skipsDrawMotion } from "./cardFlightTiming.ts";

export const CROSS_MS = 460;
export const CROSS_GLOW_MS = 700;
export const CROSS_LIFT = 1.16;
/** The longest the copy waits at the landing for the tile's picture, in real time. */
export const CROSS_PICTURE_WAIT_MS = 1500;
/** Set on a tile while its card is in the air; `index.css` stops it painting. */
export const CROSSING_ATTRIBUTE = "data-control-crossing";
/** Set on the arriving tile; `index.css` keeps it, and what is attached to it, in place through the board's own glide. */
export const STILL_ATTRIBUTE = "data-control-still";
/** What a tile paints that does not travel: its pile's count and ring, its arrow, a passing flash. */
const STAYS = "[data-permanent-count], [data-pile-ring], [data-attack-arrow], [data-tap-flash]";
// The board normally supplies these above the card. The face, keyword
// strip and status lane carry their own containers and selector context.
// Both the board and flight inherit the document's unitless line-height.
// Copying its resolved pixel value would fix it across descendant font sizes.
const BOARD_PAINT = [
  "--card-w", "--card-h", "--art-crop-w", "--art-crop-h", "--card-radius",
  "--screen-scale", "--card-size-scale", "--deco-scale", "--seat-zoom", "--row-zoom", "--paint-row-zoom",
  "--count-clearance", "--count-card-block-clearance", "--count-tilt-sin",
  "--permanent-count-face-h", "--permanent-count-sword-left",
  "color", "font-family", "font-size", "font-weight", "font-style", "font-stretch",
  "letter-spacing", "text-align", "text-transform", "direction",
];
// These data attributes select paint rules inside the clone. Leave live
// board anchors, interaction markers and animation veils on the live card.
const PAINT_DATA = new Set([
  "data-tap-angle", "data-keyword-min-cells", "data-status-display", "data-status-fit",
  "data-card-foil", "data-foil-motion",
]);
const FLIGHT_STYLE = new Set([
  "position", "inset", "top", "left", "width", "height", "visibility", "opacity",
  "transform", "transform-origin", "translate", "rotate", "scale", "zoom", "z-index",
]);
const KEYFRAME_METADATA = new Set(["offset", "computedOffset", "easing", "composite"]);
const ease = cubicBezier(0.45, 0, 0.55, 1);

/** What the effect's times are multiplied by, or null when nothing may play now. */
export function crossPace(): number | null {
  const { animationSpeedMultiplier, pacingMultipliers } = usePreferencesStore.getState();
  const pace = animationSpeedMultiplier * pacingMultipliers.effects;
  return !(pace > 0) || skipsDrawMotion() || document.visibilityState === "hidden" ? null : pace;
}

/** Where a tile stands if it shows through its scrollports. */
export function tilePose(tile: HTMLElement): CardPose | null {
  const pose = shownCardPose(tile);
  // The tile's own angle: a tap turn may be part way through.
  return pose && { ...pose, angleDeg: Number(tile.dataset.tapAngle ?? 0) };
}

/** An inert picture of the card a tile paints now; it holds nothing that was not on screen. */
export interface CardPicture {
  element: HTMLElement;
  width: number;
  height: number;
  key: string | null;
}

/**
 * How strongly a tile paints its card. A held seat (a fitting trial's still copy is up) is unpainted;
 * its zero is that of the seat, not of the card.
 */
export function paintedOpacity(tile: HTMLElement): number {
  let opacity = 1;
  for (let node: HTMLElement | null = tile; node; node = node.parentElement) {
    if (!node.hasAttribute("data-seat-held")) opacity *= Number(getComputedStyle(node).opacity || 1);
  }
  return opacity;
}

type Paint = Array<[property: string, value: string]>;

/** Read only the values that the detached picture cannot get from its own markup. */
export function readPicture(tile: HTMLElement, opacity = paintedOpacity(tile)) {
  const { offsetWidth: width, offsetHeight: height } = tile;
  const css = getComputedStyle(tile);
  const context: Paint = BOARD_PAINT.map((property) => [property, css.getPropertyValue(property)]);
  const frozen = new Map<Element, Paint>();
  const freeze = (part: Element, property: string, value: string) => {
    const styles = frozen.get(part) ?? [];
    styles.push([property, value]);
    frozen.set(part, styles);
  };
  const parts = [tile, ...tile.querySelectorAll<HTMLElement | SVGElement>("*")];
  // The landing's still rule overrides Motion's inline projection on attachments too.
  for (const part of parts.slice(1)) {
    if (part.matches("[data-permanent-card]")) freeze(part, "transform", getComputedStyle(part).transform);
  }
  for (const animation of tile.getAnimations?.({ subtree: true }) ?? []) {
    const effect = animation.effect;
    if (!(effect instanceof KeyframeEffect) || !effect.target || effect.target.closest(STAYS)) continue;
    const part = effect.target;
    const pseudo = effect.pseudoElement;
    if (pseudo) {
      // A pseudo-element has no inline style to copy. Hold its single CSS
      // animation at the sampled phase using a negative delay.
      if ((pseudo === "::before" || pseudo === "::after") && typeof animation.currentTime === "number") {
        freeze(part, `--control-picture-${pseudo.slice(2)}-delay`, `${-animation.currentTime}ms`);
      }
      continue;
    }
    const computed = getComputedStyle(part);
    const properties = new Set(effect.getKeyframes().flatMap(Object.keys));
    for (const name of properties) {
      if (KEYFRAME_METADATA.has(name)) continue;
      const property = name.startsWith("--") ? name : name.replace(/[A-Z]/g, (letter) => `-${letter.toLowerCase()}`);
      if (part !== tile || !FLIGHT_STYLE.has(property)) freeze(part, property, computed.getPropertyValue(property));
    }
  }
  // Compare what would actually be cloned, excluding root motion and live
  // identities. Use DOM data so a matching landing does not need a clone.
  const keyOf = (part: Node): unknown => {
    if (!(part instanceof HTMLElement || part instanceof SVGElement)) return part.textContent;
    if (part.matches(STAYS)) return null;
    const attributes = Array.from(part.attributes)
      .filter(({ name }) => name !== "style" && name !== "title" && (!name.startsWith("data-") || PAINT_DATA.has(name)))
      .map(({ name, value }) => [name, value]).sort(([a], [b]) => a < b ? -1 : Number(a > b));
    const style = part === tile
      ? Array.from({ length: part.style.length }, (_, index) => part.style.item(index))
        .filter((name) => !FLIGHT_STYLE.has(name) && !name.startsWith("margin"))
        .map((name) => [name, part.style.getPropertyValue(name), part.style.getPropertyPriority(name)])
      : part.getAttribute("style");
    const image = part instanceof HTMLImageElement ? [part.currentSrc, part.complete, part.naturalWidth] : null;
    return [part.tagName, attributes, style, frozen.get(part), image,
      Array.from(part.childNodes, keyOf).filter((child) => child !== null)];
  };
  const key = JSON.stringify([width, height, context, keyOf(tile)]);
  return { tile, parts, context, frozen, width, height, opacity, key };
}

export function pictureOf({ tile, parts, context, frozen, width, height, opacity, key }: ReturnType<typeof readPicture>): CardPicture {
  const element = tile.cloneNode(true) as HTMLElement;
  const copies = [element, ...element.querySelectorAll<HTMLElement | SVGElement>("*")];
  parts.forEach((part, index) => {
    const copy = copies[index];
    if (part.matches(STAYS)) {
      copy.remove();
      return;
    }
    for (const { name } of Array.from(copy.attributes)) {
      if (name.startsWith("data-") && !PAINT_DATA.has(name)) copy.removeAttribute(name);
    }
    for (const [property, value] of frozen.get(part) ?? []) copy.style.setProperty(property, value);
  });
  rekeyCardPicture(element);
  element.setAttribute("data-control-picture", "");
  for (const [property, value] of context) element.style.setProperty(property, value);
  Object.assign(element.style, {
    position: "absolute", left: "0", top: "0", margin: "0", width: `${width}px`, height: `${height}px`,
    transform: "none", translate: "none", rotate: "none", scale: "none", zoom: "1", visibility: "visible",
    opacity: String(opacity),
  });
  return { element, width, height, key };
}

export function copyPileMember(picture: CardPicture): CardPicture {
  const element = picture.element.cloneNode(true) as HTMLElement;
  rekeyCardPicture(element);
  let key = picture.key;
  for (const pill of element.querySelectorAll(".permanent-status-pill")) {
    if (pill.querySelector(".permanent-status-count")) {
      pill.remove();
      key = null;
    }
  }
  return { ...picture, element, key };
}

/** Whether the tile and the cards attached to it have their pictures. */
export function pictured(tile: HTMLElement): boolean {
  return [tile, ...tile.querySelectorAll<HTMLElement>("[data-permanent-card]")].every((card) => {
    const faces = faceImages(card);
    return faces.length > 0 && faces.every((image) => image.complete && image.naturalWidth > 0);
  });
}

/** Whether the board's own glide of the tile and its attached cards is over. */
export function glided(tile: HTMLElement): boolean {
  return [tile, ...tile.querySelectorAll<HTMLElement>("[data-permanent-card]")]
    .every((card) => !card.style.transform.includes("translate3d"));
}

const mix = (from: number, to: number, at: number) => from + (to - from) * at;

/** The card `t` of the way across: two eased halves, the largest between them. */
export function crossFrame(from: CardPose, to: CardPose, t: number) {
  const second = t >= 0.5;
  const half = ease(second ? 2 * t - 1 : 2 * t);
  const progress = (second ? 1 + half : half) / 2;
  return {
    x: mix(from.x, to.x, progress),
    y: mix(from.y, to.y, progress),
    angleDeg: mix(from.angleDeg, to.angleDeg, progress),
    /** The card's width on screen. */
    width: to.w * (second ? mix(CROSS_LIFT, 1, half) : mix(from.w / to.w, CROSS_LIFT, half)),
  };
}
