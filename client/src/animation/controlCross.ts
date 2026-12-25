/**
 * A permanent that changes controller: its card lifts off its old side, crosses
 * to its new one and lands under one glow in that player's seat colour.
 */
import { cubicBezier } from "framer-motion";

import { faceImages, measureSurface, viewportCardPose, type CardPose } from "../components/animation/cardVfx/cardAnchors.ts";
import { combatCardCopy } from "../components/animation/CardSlamAnimation.tsx";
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
const ease = cubicBezier(0.45, 0, 0.55, 1);

/** What the effect's times are multiplied by, or null when nothing may play now. */
export function crossPace(): number | null {
  const { animationSpeedMultiplier, pacingMultipliers } = usePreferencesStore.getState();
  const pace = animationSpeedMultiplier * pacingMultipliers.effects;
  return !(pace > 0) || skipsDrawMotion() || document.visibilityState === "hidden" ? null : pace;
}

/** Where a tile on screen stands. */
export function tilePose(tile: HTMLElement): CardPose | null {
  const pose = viewportCardPose(tile);
  // The tile's own angle: a tap turn may be part way through.
  return pose && { ...pose, angleDeg: Number(tile.dataset.tapAngle ?? 0) };
}

/** An inert picture of the card a tile paints now; it holds nothing that was not on screen. */
export interface CardPicture {
  element: HTMLElement;
  width: number;
  height: number;
}

/**
 * How strongly a tile paints its card. A held seat (a fitting trial's still copy is up) is unpainted;
 * its zero is that of the seat, not of the card.
 */
export function paintedOpacity(tile: HTMLElement): number {
  return measureSurface(tile, { left: 0, top: 0 } as DOMRectReadOnly, (node) => node.hasAttribute("data-seat-held")).opacity;
}

export function pictureOf(tile: HTMLElement, crosses: (id: number) => boolean = () => true): CardPicture {
  const element = combatCardCopy(tile);
  const copies = element.querySelectorAll("*");
  const whole = (tile.dataset.groupedIds?.split(" ") ?? []).every((id) => crosses(Number(id)));
  tile.querySelectorAll("*").forEach((part, index) => {
    // A pile's counted status counts its members, so it goes along only with the whole pile.
    const counted = !whole && part.matches(".permanent-status-pill") && part.querySelector(".permanent-status-count");
    if (part.matches(STAYS) || counted) copies[index].remove();
  });
  const { offsetWidth: width, offsetHeight: height } = tile;
  Object.assign(element.style, {
    position: "absolute", left: "0", top: "0", margin: "0", width: `${width}px`, height: `${height}px`,
    transform: "none", translate: "none", rotate: "none", scale: "none", zoom: "1", visibility: "visible",
    opacity: String(paintedOpacity(tile)),
  });
  return { element, width, height };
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
