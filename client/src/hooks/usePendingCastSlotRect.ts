import { useEffect, useLayoutEffect, useRef, useState } from "react";

import type { ObjectId } from "../adapter/types.ts";
import { type PendingCastSlot, pendingCastHoldSlot, pendingCastHoldSlotElement } from "../animation/stackAnchor.ts";

const STABLE_FRAMES = 10;
const STACK_CONTAINER_SELECTOR = '[data-testid="stack-panel"]';
const STACK_PANEL_HOST_SELECTOR = '[data-flex-zone="stackPanel"]';
const BOARD_COLUMN_SELECTOR = "[data-game-board-column]";
const GAME_LOG_PANEL_SELECTOR = "[data-game-log-panel]";
const HAND_LIFT_SELECTOR = "[data-hand-lift]";

/** The stack panel's clipping inner shell (StackDisplay.tsx:948): its only
 *  child when expanded; the collapsed tab button takes its place. */
function clippingShell(panel: Element | null): Element | null {
  const child = panel?.firstElementChild;
  return child?.tagName === "DIV" ? child : null;
}

function sameRect(previous: DOMRect, next: DOMRect): boolean {
  return Math.abs(previous.left - next.left) <= 0.5
    && Math.abs(previous.top - next.top) <= 0.5
    && Math.abs(previous.width - next.width) <= 0.5
    && Math.abs(previous.height - next.height) <= 0.5;
}

function sameSlot(previous: PendingCastSlot | null, next: PendingCastSlot | null): boolean {
  if (previous === null || next === null) return previous === next;
  return previous.mode === next.mode
    && sameRect(previous.rect, next.rect)
    && sameRect(previous.panel, next.panel);
}

/** The pending cast hold's fitted stack slot (or clamped fallback): reads
 *  before the first paint, polls each frame until ten frames hold still, and
 *  wakes again on resize, scroll, the stack's child list or panel-host style
 *  changing, a size change of the observed slot, stack panel/shell, board
 *  column, game log panel or hand lift container, a style/raise change on the
 *  hand lift container, or a change of `revision` (the prompt identity:
 *  waitingFor and pending_cast). State changes only past half a pixel on any
 *  edge of the drawn box or panel box, or when the mode flips. */
export function usePendingCastSlotRect(id: ObjectId | null, revision?: unknown): PendingCastSlot | null {
  const [rect, setRect] = useState<PendingCastSlot | null>(null);
  const previous = useRef<PendingCastSlot | null>(null);
  const wakeRef = useRef<(() => void) | null>(null);

  useLayoutEffect(() => {
    wakeRef.current = null;
    if (id === null) {
      previous.current = null;
      setRect((prev) => (prev === null ? prev : null));
      return;
    }

    const slotId = id;
    let frame = 0;
    let stable = 0;
    let observedPanel: Element | null = null;
    let observedHost: Element | null = null;
    let observedHandLift: Element | null = null;
    let observedSizes: Element[] = [];
    let mutations: MutationObserver | null = null;
    let hostMutations: MutationObserver | null = null;
    let handMutations: MutationObserver | null = null;
    const resized = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(() => wake());

    function wake() {
      stable = 0;
      if (frame === 0) frame = requestAnimationFrame(tick);
    }
    wakeRef.current = wake;

    function syncSizeObservers(targets: Array<Element | null>) {
      if (resized === null) return;
      const next = targets.filter((element, index): element is Element =>
        element !== null && targets.indexOf(element) === index);
      if (next.length === observedSizes.length
        && next.every((element, index) => element === observedSizes[index])) return;
      resized.disconnect();
      observedSizes = next;
      for (const element of next) resized.observe(element);
    }

    function syncObservers() {
      const nextAnchor = pendingCastHoldSlotElement(slotId);
      const nextPanel = document.querySelector(STACK_CONTAINER_SELECTOR);
      const nextHost = document.querySelector(STACK_PANEL_HOST_SELECTOR);
      const nextHandLift = document.querySelector(HAND_LIFT_SELECTOR);
      // Size-only signals: the panel and its shell move/resize with the board,
      // the board column + log panel change size when the log toggles
      // (GamePage.tsx:1904), and the hand lift container resizes.
      syncSizeObservers([
        nextAnchor,
        nextPanel,
        clippingShell(nextPanel),
        document.querySelector(BOARD_COLUMN_SELECTOR),
        document.querySelector(GAME_LOG_PANEL_SELECTOR),
        nextHandLift,
      ]);
      if (typeof MutationObserver === "undefined") return;
      if (nextPanel !== observedPanel) {
        const previousPanel = observedPanel;
        observedPanel = nextPanel;
        if (nextPanel) {
          mutations ??= new MutationObserver(wake);
          if (previousPanel) mutations.disconnect();
          // Child nodes only: the stack entry mounting or moving is a child-list
          // change, and style/class churn elsewhere must not wake the poll.
          mutations.observe(nextPanel, { childList: true, subtree: true });
        } else {
          mutations?.disconnect();
        }
      }
      if (nextHost !== observedHost) {
        const previousHost = observedHost;
        observedHost = nextHost;
        if (nextHost) {
          hostMutations ??= new MutationObserver(wake);
          if (previousHost) hostMutations.disconnect();
          // The panel host takes its `top`/`left`/`right` from panelAnchorStyle:
          // a move with no resize or child change still wakes the bounded poll.
          hostMutations.observe(nextHost, { attributes: true, attributeFilter: ["style"] });
        } else {
          hostMutations?.disconnect();
        }
      }
      if (nextHandLift !== observedHandLift) {
        const previousHandLift = observedHandLift;
        observedHandLift = nextHandLift;
        if (nextHandLift) {
          handMutations ??= new MutationObserver(wake);
          if (previousHandLift) handMutations.disconnect();
          // Framer writes the lift transform on this one container; the slim
          // layout raises its cards via `data-hand-raise` on the same node.
          // Observing its attributes follows the hand without observing every
          // card or the body.
          handMutations.observe(nextHandLift, { attributes: true, attributeFilter: ["style", "data-hand-raise"] });
        } else {
          handMutations?.disconnect();
        }
      }
    }

    function read(): boolean {
      syncObservers();
      const next = pendingCastHoldSlot(slotId);
      if (sameSlot(previous.current, next)) return false;
      previous.current = next;
      setRect(next);
      return true;
    }

    function tick() {
      frame = 0;
      if (read()) stable = 0;
      else stable++;
      if (stable < STABLE_FRAMES) frame = requestAnimationFrame(tick);
    }

    // Schedule the poll, then read before the first paint so the held copy
    // never starts a frame behind. A wake during the read coalesces into it.
    frame = requestAnimationFrame(tick);
    read();

    window.addEventListener("resize", wake);
    window.visualViewport?.addEventListener("resize", wake);
    // Capture-phase `scroll` catches inner scroll containers (the stack scroller)
    // where the slot moves but `resize` never fires.
    window.addEventListener("scroll", wake, true);

    return () => {
      wakeRef.current = null;
      if (frame !== 0) cancelAnimationFrame(frame);
      window.removeEventListener("resize", wake);
      window.visualViewport?.removeEventListener("resize", wake);
      window.removeEventListener("scroll", wake, true);
      mutations?.disconnect();
      hostMutations?.disconnect();
      handMutations?.disconnect();
      resized?.disconnect();
    };
  }, [id]);

  useEffect(() => {
    wakeRef.current?.();
  }, [revision]);

  return rect;
}
