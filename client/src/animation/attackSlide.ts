import type { Easing } from "framer-motion";
import { useCallback, useEffect, useLayoutEffect, useState, type RefObject } from "react";

import { PERMANENT_SPRING, springPeakMultiplier } from "../components/board/permanentSpring.ts";
import { SCROLLPORT } from "../components/board/useTiltClearance.ts";
import { scrollportRect } from "../utils/visibleRect.ts";
import { sampleLunge } from "./attackLunge.ts";
import type { CardLunge, LungeIntent } from "./attackLungeLedger.ts";

/** How far an attacking creature steps toward the middle of the table. Compact
 * height uses a shorter step so it stays inside its small creature row. */
export function attackSlidePx(isCompactHeight: boolean): number {
  return isCompactHeight ? 12 : 30;
}

const AREA = '[data-testid^="player-area-"]';
/** What a card's room is watched in: its seat's area, or the scrolling grid of an open pile, which lies outside every seat. */
const watchedArea = (card: Element | null | undefined) => card?.closest(AREA) ?? card?.closest(SCROLLPORT) ?? null;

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

/** Fraction of the lunge at which the wind-up position is reached. */
const LUNGE_ARRIVAL = 0.18;
/** Hold-to-thrust gap for the hanging bands; short next to the hold. */
const LUNGE_SNAP = 0.12;
/** Per-segment easing for a hanging lunge: pull out, hold, snap in, settle. */
const LUNGE_HANG_EASE: Easing[] = ["easeOut", "linear", "easeIn", "easeOut"];

/**
 * The run of an attack in the geometry there is now: `room` toward the line, the card's `half` height as turned and the `full`
 * resting step. Nothing of an earlier shape is carried over, so room that comes back, or a card that changes size, is used in full.
 * At every frame the leading edge, the card's travel plus what its scale grows it by, stays within `room`, the frames that start
 * forward of the card's slot included: a card picked again while still forward starts from as far as the room allows and winds up
 * from there. The pull back (away from the line) keeps its full length, so a card
 * with little room still reads as striking forward.
 */
export function shapeLunge(intent: LungeIntent, room: number, half: number, full: number): CardLunge {
  const { band, direction, from, durationMs } = intent;
  // The room goes to travel first: the scale takes at most half of it.
  const peak = attackPeakScale(band.peakScale, room / 2, half);
  const magnitude = Math.min(full, room / ATTACK_SPRING_OVERSHOOT);
  const start = from * direction > room ? direction * Math.max(0, room) : from;
  const windUp = start - direction * full * band.windUp;
  const thrust = direction * attackThrustPx(magnitude, band.thrust, room, peak, half);
  // The run ends on the very step the card rests at afterwards.
  const rest = direction * attackStepPx(room, full);
  const run: CardLunge = {
    ...(band.hang > 0
      ? {
        // A hanging band repeats the wind-up frame with explicit times, then snaps to the thrust over a short, accelerating segment.
        yKeyframes: [start, windUp, windUp, thrust, rest],
        scaleKeyframes: [1, band.windUpScale, band.windUpScale, peak, 1],
        times: [0, LUNGE_ARRIVAL, LUNGE_ARRIVAL + band.hang, LUNGE_ARRIVAL + band.hang + LUNGE_SNAP, 1],
        ease: LUNGE_HANG_EASE,
      }
      : { ...sampleLunge([start, windUp, thrust, rest], [1, band.windUpScale, peak, 1]), ease: "linear" as const }),
    durationMs,
    elapsedMs: 0,
  };
  // Only forward travel is held: a frame pulled back past the slot is left where it is.
  const yKeyframes = run.yKeyframes.map((y, index) => {
    const limit = Math.max(0, room - Math.max(0, run.scaleKeyframes[index] - 1) * half);
    return y * direction <= limit ? y : direction * limit;
  });
  return { ...run, yKeyframes };
}

/** A card of a seat as laid out: its painted box, and what its own transform moves and grows it by. */
export interface SeatCard {
  element: HTMLElement;
  box: DOMRect;
  matrix: DOMMatrixReadOnly | null;
  /** The box's width without the card's own scale, about the same centre. */
  width: number;
  height: number;
}

function readCard(element: HTMLElement): SeatCard {
  const box = element.getBoundingClientRect();
  // A counted pile steps and turns on its own wrapper; the card inside it stands still.
  const mover = element.closest<HTMLElement>("[data-group-visual]") ?? element;
  const moved = mover.style.transform || getComputedStyle(mover).transform;
  const matrix = moved && moved !== "none" ? new DOMMatrixReadOnly(getComputedStyle(mover).transform) : null;
  const scale = (matrix && Math.hypot(matrix.a, matrix.b)) || 1;
  return { element, box, matrix, width: box.width / scale, height: box.height / scale };
}

/** Every card of an area, read once however many of them attack. */
export function readSeat(area: Element): SeatCard[] {
  return Array.from(area.querySelectorAll<HTMLElement>("[data-permanent-card]"), readCard);
}

const readings = new Map<Element, SeatCard[]>();

/** A seat's reading for measurements taken outside its watcher: attackers that start together (every one picked at once) measure in
 * one go, before anything can move, and share it. */
export function seatNow(card: Element | null): SeatCard[] | undefined {
  const area = card?.closest(AREA);
  if (!area) return undefined;
  const known = readings.get(area);
  if (known) return known;
  if (!readings.size) queueMicrotask(() => readings.clear());
  const cards = readSeat(area);
  readings.set(area, cards);
  return cards;
}

/** The room as it is acted on: to a tenth of the card's own pixel, so a lunge shaped when it is picked and one shaped from a later
 * reading of the same layout are the same run. */
export function attackRoomPx(card: HTMLElement | null, direction: 1 | -1, turnedDeg: number, seat?: SeatCard[]): number {
  return Math.floor(freeAttackRoom(card, direction, turnedDeg, seat) * 10 + 0.01) / 10;
}

/**
 * How far, in the card's own CSS pixels, it can step up (-1) or down (1) before
 * it leaves its own area, whose edge on that side is the line between the seats,
 * or the row it is in where that scrolls and cuts it off sooner. An open pile's
 * drawer lies outside every area: only its scrolling edge counts there.
 * No room is reserved for the step, so rows keep their card size and the step
 * shortens instead. `turnedDeg` is the angle the card rests at while attacking: the card's
 * layout box is measured and turned here, so a tap still in flight changes
 * nothing. Infinity when nothing is in the way.
 */
export function freeAttackRoom(card: HTMLElement | null, direction: 1 | -1, turnedDeg = 0, seat?: SeatCard[]): number {
  const own = card?.closest(AREA);
  const scroller = card?.closest(SCROLLPORT);
  if (!card || !(own || scroller) || !card.offsetWidth) return Infinity;
  let zoom = 1;
  for (let node: Element | null = card; node; node = node.parentElement) zoom *= Number(getComputedStyle(node).zoom) || 1;
  const cards = seat ?? (own ? readSeat(own) : []);
  const { box: painted, matrix: moved, width: ownWidth } = cards.find((entry) => entry.element === card) ?? readCard(card);
  const across = painted.left + painted.width / 2;
  // Its own lunge scale is taken off its width too: the answer must not depend on the frame it was asked in.
  const reachX = ownWidth / 2;
  const halfHeight = turnedHalfHeight(card, turnedDeg) * zoom;
  const centre = painted.top + painted.height / 2 - (moved?.m42 ?? 0) * zoom;
  const front = centre + direction * halfHeight;
  // The attacker stays on its own side of the table: its area's edge in the direction of the step is the line between the seats.
  let room = Infinity;
  for (const edge of [own?.getBoundingClientRect(), scroller && scrollportRect(scroller)]) {
    if (edge) room = Math.min(room, direction > 0 ? edge.bottom - front : front - edge.top);
  }
  // No other card of the seat is stepped over either: a card in a line in front of this one (the next line of a wrapped row or an open
  // pile; its centre more than half this card's height ahead) with any horizontal overlap ends the room where its painted box begins,
  // and leaves none if the two already meet. It is taken where its own layout puts it, so a neighbour that steps forward itself does
  // not shorten the room by the step it takes.
  // Its own step and lunge scale are undone: a neighbour that is attacking shortens nothing by moving.
  // An open pile's drawer has no such limit: its cards may step over each other.
  for (const { element: other, box, matrix, width, height } of own ? cards : []) {
    if (other === card || other.contains(card) || card.contains(other)) continue;
    if (!box.width) continue;
    const middle = box.left + box.width / 2;
    if (Math.min(middle + width / 2, across + reachX) - Math.max(middle - width / 2, across - reachX) < 1) continue;
    const mid = box.top + box.height / 2 - (matrix ? matrix.m42 * zoom : 0);
    if (direction * (mid - centre) <= halfHeight) continue;
    room = Math.min(room, Math.max(0, direction * (mid - front) - height / 2));
  }
  return Math.max(0, room / zoom);
}

/** A card mid-swing, or rocking from a blow: painted off its layout until it comes back. */
const MOVING_IN_PLACE = "[data-slamming], [data-combat-recoil]";

/** Whether a mutation can change what the measurement reads. The attack chevrons hang off their card and move nothing. A card
 * sliding up or down or growing in place (`translateY`, and on a card `scale`, inside `transform`: the attack step and lunge) cannot
 * either: every card is taken where its layout puts it, at its own size. An uneven `scale(x, y)` is a layout animation, and counts. */
function movesLayout(record: MutationRecord): boolean {
  const target = record.target as Element;
  if (target.closest?.("[data-attack-arrow]")) return false;
  // A combat swing writes `translate`/`scale`/`rotate`/`filter` every frame and restores them all when it lands: it moves no layout,
  // and measuring the swinging card mid-flight would read it past the line and take its attack step away.
  if (record.type === "attributes" && record.attributeName === "style" && target.closest?.(MOVING_IN_PLACE)) return false;
  if (record.type !== "attributes" || record.attributeName !== "style") return true;
  const own = target.hasAttribute("data-permanent-card") || target.hasAttribute("data-group-visual") ? /(?<![\w-])(translateY\([^)]*\)|scale\([^,)]*\))\s*/g : /(?<![\w-])translateY\([^)]*\)\s*/g;
  const still = (style: string | null) => (style ?? "")
    .replace(own, "")
    .replace(/(?<![\w-])transform:\s*(none)?\s*(;|$)/g, "")
    .replace(/\s+/g, "");
  return still(record.oldValue) !== still((record.target as Element).getAttribute("style"));
}

interface SeatWatch {
  listeners: Set<(cards: SeatCard[]) => void>;
  resized: ResizeObserver | null;
  schedule: () => void;
  stop: () => void;
}

const seats = new Map<Element, SeatWatch>();

/** How long a drawer's scroll has to rest before it is read again. */
const DRAWER_SCROLL_REST_MS = 120;

function watchArea(area: Element): SeatWatch {
  const listeners = new Set<(cards: SeatCard[]) => void>();
  let frame = 0;
  const read = () => {
    // A swing paints its card off its layout (`translate`/`scale`) until it lands, which the reading would take for where the card
    // stands: a change while one runs is read once every swing in the seat has landed.
    if (area.querySelector(MOVING_IN_PLACE)) {
      frame = requestAnimationFrame(read);
      return;
    }
    frame = 0;
    const cards = readSeat(area);
    for (const listener of listeners) listener(cards);
  };
  const schedule = () => {
    frame ||= requestAnimationFrame(read);
  };
  const moved = new MutationObserver((records) => {
    if (records.some(movesLayout)) schedule();
  });
  moved.observe(area, { subtree: true, childList: true, attributes: true, attributeOldValue: true, attributeFilter: ["style", "class"] });
  const resized = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(schedule);
  resized?.observe(area);
  // Scrolling a crowded creature grid moves its cards toward or away from the line without changing any of them. An open pile's drawer
  // is read once its scroll rests: read every frame, each attacker in it is drawn again every frame, which a long pile cannot afford.
  let rest = 0;
  const scrolled = area.matches(AREA) ? schedule : () => {
    window.clearTimeout(rest);
    rest = window.setTimeout(schedule, DRAWER_SCROLL_REST_MS);
  };
  area.addEventListener("scroll", scrolled, true);
  return {
    listeners,
    resized,
    schedule,
    stop: () => {
      moved.disconnect();
      resized?.disconnect();
      area.removeEventListener("scroll", scrolled, true);
      window.clearTimeout(rest);
      cancelAnimationFrame(frame);
    },
  };
}

/** One watcher per seat, however many of its cards attack: `listener` runs, at most once a frame, after anything that can move a card,
 * with that one reading of the seat. */
function watchSeat(area: Element, card: Element, listener: (cards: SeatCard[]) => void): () => void {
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

/** The room an attacking card has toward the line, to a tenth of its own pixels (Infinity until there is something to measure), and
 * its half height as turned. Measured before the first painted frame of an attack, and again whenever its seat's layout moves: a row
 * wrapping, a pile opening or a seat zooming to fit changes the room without changing the card. */
export function useAttackRoom(card: RefObject<HTMLElement | null>, active: boolean, direction: 1 | -1, turnedDeg: number): { room: number; half: number } {
  const [measured, setMeasured] = useState({ room: Infinity, half: 0 });
  const measure = useCallback((cards?: SeatCard[]) => {
    const room = attackRoomPx(card.current, direction, turnedDeg, cards);
    const half = turnedHalfHeight(card.current, turnedDeg);
    setMeasured((was) => (was.room === room && was.half === half ? was : { room, half }));
  }, [card, direction, turnedDeg]);
  useLayoutEffect(() => {
    if (active) measure(seatNow(card.current));
  }, [card, active, measure]);
  useEffect(() => {
    const el = card.current;
    const area = watchedArea(el);
    if (!active || !el || !area) return;
    return watchSeat(area, el, measure);
  }, [card, active, measure]);
  return measured;
}
