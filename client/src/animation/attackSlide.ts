import { useCallback, useEffect, useLayoutEffect, useState, type RefObject } from "react";

/** How far an attacking creature steps toward the middle of the table. Compact
 * height uses a shorter step so it stays inside its small creature row. */
export function attackSlidePx(isCompactHeight: boolean): number {
  return isCompactHeight ? 12 : 30;
}

const AREA = '[data-testid^="player-area-"]';

/** The first overshoot of the card's y spring (stiffness 300, damping 20): a step of `room` must be aimed this much shorter to stop at it. */
export const ATTACK_SPRING_OVERSHOOT = 1.11;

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

/** The step an attacking card takes: the usual one, or what is free if less.
 * Measured again when the card renders, and, while it attacks, whenever its seat's layout moves: a row wrapping, a pile opening or a
 * seat zooming to fit changes the room without changing the card, so the card's own size is not enough to watch. */
export function useAttackStep(
  card: RefObject<HTMLElement | null>,
  active: boolean,
  direction: 1 | -1,
  full: number,
  turnedDeg: number,
): number {
  const [step, setStep] = useState(full);
  // Whole pixels. The measurement leaves out the step the card has already taken, so re-measuring does not move it again.
  const measure = useCallback(
    () => Math.min(full, Math.floor(freeAttackRoom(card.current, direction, turnedDeg) / ATTACK_SPRING_OVERSHOOT + 0.01)),
    [card, direction, full, turnedDeg],
  );
  // Before the first painted frame of an attack; every later change of layout is seen by the observers below.
  useLayoutEffect(() => {
    if (active) setStep(measure());
  }, [active, measure]);
  useEffect(() => {
    const el = card.current;
    const own = el?.closest(AREA);
    if (!active || !own) return;
    // Sizes change with a resize; positions change with an element's style or class, or with cards coming and going.
    let frame = 0;
    const schedule = () => {
      frame ||= requestAnimationFrame(() => {
        frame = 0;
        setStep(measure());
      });
    };
    const moved = new MutationObserver(schedule);
    moved.observe(own, { subtree: true, childList: true, attributes: true, attributeFilter: ["style", "class"] });
    const resized = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(schedule);
    resized?.observe(own);
    resized?.observe(el!);
    schedule();
    return () => {
      moved.disconnect();
      resized?.disconnect();
      cancelAnimationFrame(frame);
    };
  }, [card, active, measure]);
  return Math.min(step, full);
}
