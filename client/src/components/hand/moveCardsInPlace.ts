import { animate, frame, visualElementStore } from "framer-motion";
import type { MotionValue } from "framer-motion";
import { flushSync } from "react-dom";

import { HAND_REORDER_SELECTOR } from "./handInsertionSlot.ts";

/** How the hand's cards make room for a held card, and close up once it is dropped. */
export const HAND_GAP_SPRING = { type: "spring", stiffness: 550, damping: 70 } as const;

/** Where a card stands in the layout, without the transform that carries it. */
function slotLeft(element: HTMLElement): number {
  let left = 0;
  for (let node: Element | null = element; node instanceof HTMLElement; node = node.offsetParent) left += node.offsetLeft;
  return left;
}

const motionOf = (element: Element | null, axis: "x" | "y") =>
  (element === null ? undefined : visualElementStore.get(element as HTMLElement)?.getValue(axis)) as MotionValue<number> | undefined;

/** `shift` px along the row, in the coordinates inside a tilted face. */
function insideTilt(face: Element | null, shift: number): { x: number; y: number } {
  const transform = face === null ? "none" : getComputedStyle(face).transform;
  if (transform === "none") return { x: shift, y: 0 };
  const { a, b, c, d } = new DOMMatrixReadOnly(transform);
  const size = a * d - b * c;
  return size === 0 ? { x: shift, y: 0 } : { x: shift * d / size, y: -shift * b / size };
}

/**
 * Commit a new order and leave every card where it is painted, now measured from its new slot. Each has
 * one movement from there: the dropped card's way home is its gesture's, and in the others the shift
 * joins the gap they still hold open, so both close together. `gapClosed`: no newer drag holds one open.
 */
export function moveCardsInPlace(row: HTMLElement, droppedId: number, commit: () => void, gapClosed: () => boolean): void {
  const cards = [...row.querySelectorAll<HTMLElement>(HAND_REORDER_SELECTOR)].map((card) => {
    return {
      card,
      dropped: card.dataset.objectId === String(droppedId),
      projection: visualElementStore.get(card)?.projection,
      before: slotLeft(card),
    };
  });
  // Motion would slide each card over from its old slot on top of this. As in its own drags, it leaves
  // them alone while blocked. It looks at the new layout in a microtask the commit queues, and only that
  // look is blocked: a refused order can take the cards back within the same frame.
  for (const { projection } of cards) if (projection) projection.isAnimationBlocked = true;
  try {
    flushSync(commit);
  } finally {
    queueMicrotask(() => { for (const { projection } of cards) if (projection) projection.isAnimationBlocked = false; });
  }
  for (const { card, dropped, before } of cards) {
    const shift = before - slotLeft(card);
    if (dropped) {
      const x = motionOf(card, "x");
      x?.jump(x.get() + shift);
      continue;
    }
    const face = card.querySelector("[data-draw-hand-card]");
    const [x, y] = [motionOf(face, "x"), motionOf(face, "y")];
    if (!x || !y) continue;
    const inside = insideTilt(card.querySelector("[data-card-carry]"), shift);
    x.jump(x.get() + inside.x);
    y.jump(y.get() + inside.y);
    // The commit's work fills this frame, and Motion would count it towards the movement.
    frame.postRender(() => {
      if (gapClosed()) animate(x, 0, HAND_GAP_SPRING);
      animate(y, 0, HAND_GAP_SPRING);
    });
  }
}
