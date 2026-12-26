import { animate, frame, visualElementStore } from "framer-motion";
import type { MotionValue } from "framer-motion";
import { flushSync } from "react-dom";

import { moveLetGoCard } from "../../hooks/useCardGesture.ts";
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

function tiltOf(face: Element | null): Pick<DOMMatrixReadOnly, "a" | "b" | "c" | "d"> | null {
  const transform = face === null ? "none" : getComputedStyle(face).transform;
  return transform === "none" ? null : new DOMMatrixReadOnly(transform);
}

/** `shift` px along the row, in the coordinates inside a tilted face. */
function insideTilt(face: Element | null, shift: number): { x: number; y: number } {
  const tilt = tiltOf(face);
  if (tilt === null) return { x: shift, y: 0 };
  const { a, b, c, d } = tilt;
  const size = a * d - b * c;
  return size === 0 ? { x: shift, y: 0 } : { x: shift * d / size, y: -shift * b / size };
}

/** The way back: an offset inside a tilted face, in the coordinates of the row. */
function outsideTilt(face: Element | null, x: number, y: number): { x: number; y: number } {
  const tilt = tiltOf(face);
  return tilt === null ? { x, y } : { x: tilt.a * x + tilt.c * y, y: tilt.b * x + tilt.d * y };
}

/**
 * Commit a new order and leave every card where it is painted, now measured from its new slot. Each has
 * one movement from there: the dropped card's way home is its gesture's, and so is that of a card dropped
 * before it that is not home yet. In the others the shift joins the gap they still hold open, so both
 * close together. `gapClosed`: no newer drag holds one open.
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
    const tilted = card.querySelector("[data-card-carry]");
    const [homeX, homeY] = [motionOf(card, "x"), motionOf(card, "y")];
    // Its way home takes over the gap it still holds open too: a second movement could turn it round.
    if (moveLetGoCard(card, () => {
      const gap = outsideTilt(tilted, x.get(), y.get());
      homeX?.jump(homeX.get() + shift + gap.x);
      homeY?.jump(homeY.get() + gap.y);
      x.jump(0);
      y.jump(0);
    })) continue;
    const inside = insideTilt(tilted, shift);
    x.jump(x.get() + inside.x);
    y.jump(y.get() + inside.y);
    // The commit's work fills this frame, and Motion would count it towards the movement.
    frame.postRender(() => {
      if (gapClosed()) animate(x, 0, HAND_GAP_SPRING);
      animate(y, 0, HAND_GAP_SPRING);
    });
  }
}
