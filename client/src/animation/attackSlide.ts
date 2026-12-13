import { useCallback, useEffect, useLayoutEffect, useState, type RefObject } from "react";

import { PERMANENT_SPRING, springPeakMultiplier } from "../components/board/permanentSpring.ts";
import type { CardLunge } from "./attackLungeLedger.ts";

/** How far an attacking creature steps toward the middle of the table. Compact
 * height uses a shorter step so it stays inside its small creature row. */
export function attackSlidePx(isCompactHeight: boolean): number {
  return isCompactHeight ? 12 : 30;
}

const AREA = '[data-testid^="player-area-"]';

/** The first swing of the card's y spring past its target: a step of `room` must be aimed this much shorter to stop at it. */
export const ATTACK_SPRING_OVERSHOOT = springPeakMultiplier(PERMANENT_SPRING);

/** The resting step in `room`: the usual one, or what is free if less. Whole pixels, rounded down. */
export function attackStepPx(room: number, full: number): number {
  return Math.min(full, Math.floor(room / ATTACK_SPRING_OVERSHOOT));
}

/** A card's half height once it is turned `turnedDeg`, in its own CSS pixels. */
export function turnedHalfHeight(card: HTMLElement | null, turnedDeg: number): number {
  const turned = turnedDeg * Math.PI / 180;
  return card ? (card.offsetWidth * Math.sin(turned) + card.offsetHeight * Math.cos(turned)) / 2 : 0;
}

/** A lunge's peak scale grows the card about its centre, past the leading edge even with no thrust: no more than the room holds. */
export function attackPeakScale(peakScale: number, room: number, halfHeight: number): number {
  return halfHeight > 0 ? Math.min(peakScale, 1 + Math.max(0, room) / halfHeight) : peakScale;
}

/** How far, in the card's own pixels, a lunge may thrust: what its band asks for, but its peak scale (about the centre) also grows the
 * leading edge by (peakScale - 1) of the half height, so that much of the room is kept back. */
export function attackThrustPx(step: number, thrust: number, room: number, peakScale: number, halfHeight: number): number {
  return Math.max(0, Math.min(step * thrust, room - (peakScale - 1) * halfHeight));
}

/**
 * A running lunge held inside the room there is now: forward travel and peak scale shrink to fit, its timing does not change, and the
 * pull back (away from the line) is untouched. The same object when everything already fits (to within a pixel).
 */
export function fitLunge(lunge: CardLunge, direction: 1 | -1, room: number, halfHeight: number): CardLunge {
  const peak = attackPeakScale(Math.max(...lunge.scaleKeyframes), room / 2, halfHeight);
  const reach = Math.max(0, room - (peak - 1) * halfHeight);
  const last = lunge.yKeyframes.length - 1;
  let changed = false;
  const yKeyframes = lunge.yKeyframes.map((y, index) => {
    const limit = index === last ? Math.min(reach, room / ATTACK_SPRING_OVERSHOOT) : reach;
    if (y * direction <= limit + 1) return y;
    changed = true;
    return direction * limit;
  });
  const scaleKeyframes = lunge.scaleKeyframes.map((scale) => {
    if ((scale - peak) * halfHeight <= 1) return scale;
    changed = true;
    return peak;
  });
  return changed ? { ...lunge, yKeyframes, scaleKeyframes } : lunge;
}

/**
 * How far, in the card's own CSS pixels, it can step up (-1) or down (1) before
 * it leaves its own area, whose edge on that side is the line between the seats.
 * No room is reserved for the step, so rows keep their card size and the step
 * shortens instead. `turnedDeg` is the angle the card rests at while attacking: the card's
 * layout box is measured and turned here, so a tap still in flight changes
 * nothing. Infinity when nothing is in the way.
 */
export function freeAttackRoom(card: HTMLElement | null, direction: 1 | -1, turnedDeg = 0): number {
  const own = card?.closest(AREA);
  if (!card || !own || !card.offsetWidth) return Infinity;
  let zoom = 1;
  for (let node: Element | null = card; node; node = node.parentElement) zoom *= Number(getComputedStyle(node).zoom) || 1;
  const painted = card.getBoundingClientRect();
  const transform = getComputedStyle(card).transform;
  const shifted = transform && transform !== "none" ? new DOMMatrixReadOnly(transform).m42 : 0;
  const halfHeight = turnedHalfHeight(card, turnedDeg) * zoom;
  const centre = painted.top + painted.height / 2 - shifted * zoom;
  const front = centre + direction * halfHeight;
  // The attacker stays on its own side of the table: its area's edge in the direction of the step is the line between the seats.
  const edge = own.getBoundingClientRect();
  let room = direction > 0 ? edge.bottom - front : front - edge.top;
  // No other card of the seat is stepped over either: a card in a line in front of this one (the next line of a wrapped row or an open
  // pile; its centre more than half this card's height ahead) with any horizontal overlap ends the room where its painted box begins,
  // and leaves none if the two already meet. It is taken where its own layout puts it, so a neighbour that steps forward itself does
  // not shorten the room by the step it takes.
  for (const other of own.querySelectorAll<HTMLElement>("[data-permanent-card]")) {
    if (other === card || other.contains(card) || card.contains(other)) continue;
    const box = other.getBoundingClientRect();
    if (!box.width || Math.min(box.right, painted.right) - Math.max(box.left, painted.left) < 1) continue;
    const moved = other.style.transform || getComputedStyle(other).transform;
    const lift = moved && moved !== "none" ? new DOMMatrixReadOnly(getComputedStyle(other).transform).m42 * zoom : 0;
    if (direction * (box.top + box.height / 2 - lift - centre) <= halfHeight) continue;
    room = Math.min(room, Math.max(0, direction > 0 ? box.top - lift - front : front - (box.bottom - lift)));
  }
  return Math.max(0, room / zoom);
}

/** Whether a mutation can move a card's layout. Cards sliding and scaling (`translate`, `scale` inside `transform`) change nothing the
 * measurement reads: it takes every card where its layout puts it. */
function movesLayout(record: MutationRecord): boolean {
  if (record.type !== "attributes" || record.attributeName !== "style") return true;
  const still = (style: string | null) => (style ?? "")
    .replace(/(?<![\w-])(translate(X|Y|Z|3d)?|scale(X|Y|Z|3d)?)\([^)]*\)\s*/g, "")
    .replace(/(?<![\w-])transform:\s*(none)?\s*(;|$)/g, "")
    .replace(/\s+/g, "");
  return still(record.oldValue) !== still((record.target as Element).getAttribute("style"));
}

interface SeatWatch {
  listeners: Set<() => void>;
  resized: ResizeObserver | null;
  schedule: () => void;
  stop: () => void;
}

const seats = new Map<Element, SeatWatch>();

function watchArea(area: Element): SeatWatch {
  const listeners = new Set<() => void>();
  let frame = 0;
  const schedule = () => {
    frame ||= requestAnimationFrame(() => {
      frame = 0;
      for (const listener of listeners) listener();
    });
  };
  const moved = new MutationObserver((records) => {
    if (records.some(movesLayout)) schedule();
  });
  moved.observe(area, { subtree: true, childList: true, attributes: true, attributeOldValue: true, attributeFilter: ["style", "class"] });
  const resized = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(schedule);
  resized?.observe(area);
  return {
    listeners,
    resized,
    schedule,
    stop: () => {
      moved.disconnect();
      resized?.disconnect();
      cancelAnimationFrame(frame);
    },
  };
}

/** One watcher per seat, however many of its cards attack: `listener` runs, at most once a frame, after anything that can move a card. */
function watchSeat(area: Element, card: Element, listener: () => void): () => void {
  const seat = seats.get(area) ?? watchArea(area);
  seats.set(area, seat);
  seat.listeners.add(listener);
  seat.resized?.observe(card);
  seat.schedule();
  return () => {
    seat.listeners.delete(listener);
    seat.resized?.unobserve(card);
    if (seat.listeners.size) return;
    seat.stop();
    seats.delete(area);
  };
}

/** The room an attacking card has toward the line, in whole pixels of its own (Infinity until there is something to measure).
 * Measured before the first painted frame of an attack, and again whenever its seat's layout moves: a row wrapping, a pile opening or
 * a seat zooming to fit changes the room without changing the card. */
export function useAttackRoom(card: RefObject<HTMLElement | null>, active: boolean, direction: 1 | -1, turnedDeg: number): number {
  const [room, setRoom] = useState(Infinity);
  const measure = useCallback(() => Math.floor(freeAttackRoom(card.current, direction, turnedDeg) + 0.01), [card, direction, turnedDeg]);
  useLayoutEffect(() => {
    if (active) setRoom(measure());
  }, [active, measure]);
  useEffect(() => {
    const el = card.current;
    const area = el?.closest(AREA);
    if (!active || !el || !area) return;
    return watchSeat(area, el, () => setRoom(measure()));
  }, [card, active, measure]);
  return room;
}
