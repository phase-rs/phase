import { useLayoutEffect, useRef, useState, useSyncExternalStore, type FocusEvent, type KeyboardEvent, type PointerEvent as ReactPointerEvent, type ReactNode, type RefObject } from "react";
import { createPortal } from "react-dom";
import { motion, useIsPresent, useReducedMotion } from "framer-motion";

import { isMouseHovering, subscribeMouseHovering } from "./hoveringMouse.ts";
import { isOnMovingCallout, movingCalloutAt, registerMovingCallout, swallowPress } from "./calloutPress.ts";
import { stackCalloutArea, stackCalloutSideRoom } from "./stackCalloutArea.ts";
import { stackCalloutVariants } from "./stackCalloutMotion.ts";
import { STACK_CALLOUT_GAP_PX, STACK_CALLOUT_MIN_WIDTH_PX } from "./stackLayout.ts";
const TAIL_INSET_PX = 14;
/** Frames the placement must hold before the follow loop rests (about half a second). */
const SETTLED_FRAMES = 30;
/** Frames the placement must hold before the bubble takes the pointer again. */
const POINTER_REST_FRAMES = 5;
/** What one line of a wheel that counts in lines scrolls. */
const WHEEL_LINE_PX = 16;
/** The tail is a rotated square half outside the bubble, bordered on its two outer sides. */
const TAIL_CLASS = {
  left: "-left-[7px] border-b border-l",
  right: "-right-[7px] border-r border-t",
  top: "-top-[7px] border-l border-t",
  bottom: "-bottom-[7px] border-b border-r",
} as const;
/** The bubble grows from, and shrinks back to, its tail: the point that touches its card. */
const TAIL_ORIGIN = {
  left: (at: number) => `0px ${at}px`,
  right: (at: number) => `100% ${at}px`,
  top: (at: number) => `${at}px 0px`,
  bottom: (at: number) => `${at}px 100%`,
} as const;

interface CalloutPlacement {
  left: number;
  top: number;
  width: number;
  /** The tail's centre along its edge: from the bubble's top on a side edge, from its left on the top or bottom edge. */
  tailAt: number;
  /** Which edge of the bubble the tail sits on: the one facing the panel, or facing the card
   *  when the bubble has to sit above or below it. */
  tailEdge: "left" | "right" | "top" | "bottom";
  /** The board's corner in the viewport: the bubble is fixed inside the board, whose paint
   *  containment makes it the bubble's containing block. Zero when it falls back to <body>. */
  originLeft: number;
  originTop: number;
  /** The content's height cap when the bubble is taller than the board: it scrolls inside. */
  maxContentHeight: number | null;
}

interface StackCalloutProps {
  id: string;
  /** The stack entry's card, which the tail points at. */
  anchorRef: RefObject<HTMLElement | null>;
  /** Where on the card the tail points, in px from the card's top. */
  anchorOffsetPx: number;
  /** The panel's side the bubble prefers: its board side. */
  side: "left" | "right";
  preferredWidthPx: number;
  ariaLabel: string;
  calloutRef: RefObject<HTMLDivElement | null>;
  onKeyDown?: (event: KeyboardEvent<HTMLDivElement>) => void;
  onFocus?: (event: FocusEvent<HTMLDivElement>) => void;
  onMouseLeave?: () => void;
  children: ReactNode;
}

// The bubbles open now (not leaving), by id: one bubble shows at a time, so a leaving bubble
// whose place another has taken (the next entry's, as the stack resolves) hides at once instead
// of lingering beside it while its card's exit plays.
const openCallouts = new Set<string>();
const openCalloutListeners = new Set<() => void>();
function setCalloutOpen(id: string, open: boolean) {
  if (open === openCallouts.has(id)) return;
  if (open) openCallouts.add(id);
  else openCallouts.delete(id);
  for (const listener of openCalloutListeners) listener();
}
function subscribeOpenCallouts(listener: () => void) {
  openCalloutListeners.add(listener);
  return () => {
    openCalloutListeners.delete(listener);
  };
}

function samePlacement(a: CalloutPlacement | null, b: CalloutPlacement): boolean {
  return a !== null && a.left === b.left && a.top === b.top && a.width === b.width
    && a.tailAt === b.tailAt && a.tailEdge === b.tailEdge
    && a.originLeft === b.originLeft && a.originTop === b.originTop && a.maxContentHeight === b.maxContentHeight;
}

/**
 * A speech bubble beside the stack panel that holds an ability's text and controls, so
 * nothing covers the card itself. It is portaled to the game board (the panel's
 * `.contain-paint` ancestor) to escape the panel's clipped, transformed pile while staying in
 * the board's own layer: above the panel, under the board's menus and every overlay above the
 * board. It follows its card every frame while open (fan, scroll, drag, resize).
 * The panel stays its usual width; the bubble sits over the board's edge on the board side,
 * or on the other side when the board side has no room. When neither side has room for a
 * readable bubble (a narrow phone with large cards), it opens only when asked for, and sits
 * below the panel or above it across the board's width, or failing both, by the card.
 */
export function StackCallout({
  id, anchorRef, anchorOffsetPx, side, preferredWidthPx, ariaLabel, calloutRef, onKeyDown, onFocus, onMouseLeave, children,
}: StackCalloutProps) {
  const [placement, setPlacement] = useState<CalloutPlacement | null>(null);
  const placementRef = useRef<CalloutPlacement | null>(null);
  // Animation frames the place has held, reset by every move (not by re-renders).
  const pointerHeldFramesRef = useRef(0);
  // Whether its entrance has played: until then it is still growing, whatever its place does.
  const enteredRef = useRef(false);
  const [takesPointer, setTakesPointer] = useState(false);
  // Starts the follow loop again, which also settles whether the bubble takes the pointer.
  const wakeRef = useRef(() => {});
  // The pointers inside it: a finger that lifts does not take the mouse out.
  const pointersInsideRef = useRef(new Set<number>());
  // The pointers that pressed inside it and are still down, wherever they have gone.
  const pressesInsideRef = useRef(new Set<number>());
  const mouseHovers = useSyncExternalStore(subscribeMouseHovering, isMouseHovering);
  // The board the bubble is drawn in. The bubble renders inside its card, whose ref attaches
  // after this component's layout effects, so the follow loop finds the board once the card is in.
  const [host, setHost] = useState<HTMLElement | null>(null);
  const contentRef = useRef<HTMLDivElement>(null);
  // False while AnimatePresence (in StackEntry) plays the exit.
  const isPresent = useIsPresent();
  const shouldReduceMotion = useReducedMotion();
  useLayoutEffect(() => {
    if (!isPresent) return;
    setCalloutOpen(id, true);
    return () => setCalloutOpen(id, false);
  }, [id, isPresent]);
  // Leaving while another bubble is open: replaced, so hidden at once (it still unmounts when
  // its exit ends). Leaving with none open, it fades out. Once replaced it stays hidden for the
  // rest of its exit, even if the bubble that replaced it shuts in the meantime.
  const anotherOpen = useSyncExternalStore(
    subscribeOpenCallouts,
    () => !isPresent && [...openCallouts].some((open) => open !== id),
  );
  const [replaced, setReplaced] = useState(false);
  if (anotherOpen && !replaced) setReplaced(true);
  if (isPresent && replaced) setReplaced(false);

  // A bubble sliding over a still mouse takes the hover from the card beneath and gives it
  // back: while its place or its entrance moves it takes no pointer, unless the pointer is
  // already inside it or was pressed there and is still down (taking it away would close the
  // bubble under someone using it, or lose the release on its button);
  // once it has entered and its place has held for a few frames, it takes the pointer again.
  // Leaving never takes one. Only a mouse has a hover to keep: with none over the page, as on
  // a phone, the bubble takes its own taps and scrolling from the first.
  const syncTakesPointer = () => {
    const atRest = enteredRef.current && pointerHeldFramesRef.current >= POINTER_REST_FRAMES;
    setTakesPointer(isPresent && (pointersInsideRef.current.size > 0 || pressesInsideRef.current.size > 0 || atRest || !mouseHovers));
  };
  const pressInside = ({ pointerId }: ReactPointerEvent) => {
    pressesInsideRef.current.add(pointerId);
    const listening = new AbortController();
    const letGo = (event: PointerEvent) => {
      if (event.pointerId !== pointerId) return;
      pressesInsideRef.current.delete(pointerId);
      listening.abort();
      wakeRef.current();
    };
    for (const type of ["pointerup", "pointercancel"] as const) {
      window.addEventListener(type, letGo, { capture: true, signal: listening.signal });
    }
  };
  const pointerEnter = (event: ReactPointerEvent) => {
    pointersInsideRef.current.add(event.pointerId);
    syncTakesPointer();
  };
  const pointerLeave = (event: ReactPointerEvent) => {
    pointersInsideRef.current.delete(event.pointerId);
    syncTakesPointer();
  };

  useLayoutEffect(() => {
    if (!isPresent || takesPointer) return;
    const unregister = registerMovingCallout(calloutRef);
    const onPointerDown = (event: PointerEvent) => {
      if (isOnMovingCallout(event.clientX, event.clientY)) swallowPress(event);
    };
    // The wheel turns the text it is over, too: the browser would turn what is beneath.
    const onWheel = (event: WheelEvent) => {
      const over = event.ctrlKey ? null : movingCalloutAt(event.clientX, event.clientY);
      if (!over) return;
      event.preventDefault();
      event.stopPropagation();
      // The innermost box under it that scrolls. The bubble's boxes contain their scrolling
      // (`overscroll-contain`), so at its end nothing around it goes on.
      let box: Element | null = over;
      while (box && calloutRef.current?.contains(box)) {
        if (box.scrollHeight > box.clientHeight && /auto|scroll/.test(getComputedStyle(box).overflowY)) break;
        box = box.parentElement;
      }
      if (!box || !calloutRef.current?.contains(box)) return;
      const unit = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? WHEEL_LINE_PX
        : event.deltaMode === WheelEvent.DOM_DELTA_PAGE ? box.clientHeight : 1;
      box.scrollTop += event.deltaY * unit;
    };
    document.addEventListener("pointerdown", onPointerDown, true);
    document.addEventListener("wheel", onWheel, { capture: true, passive: false });
    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true);
      document.removeEventListener("wheel", onWheel, true);
      unregister();
    };
  }, [isPresent, takesPointer, calloutRef]);

  useLayoutEffect(() => {
    let frame = 0;
    let stableFrames = 0;
    if (!isPresent) {
      pointersInsideRef.current.clear();
      enteredRef.current = false;
    }
    // Follow the card while it moves (entrance, fan and panel springs, drag, scroll), then
    // rest; scrolling, resizing, pointer movement and every render wake it again.
    const wake = () => {
      stableFrames = 0;
      if (frame === 0) frame = requestAnimationFrame(onFrame);
    };
    const onFrame = () => place(true);
    wakeRef.current = wake;
    const place = (countsAsFrame: boolean) => {
      frame = 0;
      const card = anchorRef.current;
      const boardElement = card ? card.closest<HTMLElement>(".contain-paint") ?? document.body : null;
      if (boardElement && boardElement !== host) {
        // Draw it in this board; this effect runs again once it is there.
        setHost(boardElement);
        return;
      }
      const bubble = calloutRef.current;
      if (card && bubble && host) {
        const cardBox = card.getBoundingClientRect();
        // Beside the panel; a card drawn outside one is its own edge.
        const panelBox = (card.closest<HTMLElement>('[data-testid="stack-panel"]') ?? card).getBoundingClientRect();
        // Its natural height, whether or not its content is capped (the content scrolls when capped).
        const content = contentRef.current;
        const naturalHeight = bubble.offsetHeight + (content ? content.scrollHeight - content.clientHeight : 0);
        // On the board, which clips it: a board too short for the bubble caps its content.
        const board = stackCalloutArea(card);
        const areaLeft = board.left;
        const areaRight = board.right;
        const areaTop = board.top;
        const areaBottom = board.bottom;
        const fitsBoard = areaBottom - areaTop >= naturalHeight;
        const height = fitsBoard ? naturalHeight : areaBottom - areaTop;
        const frameHeight = bubble.offsetHeight - (content?.clientHeight ?? 0);
        const maxContentHeight = fitsBoard ? null : Math.max(0, Math.floor(height - frameHeight));
        const hostBox = host && host !== document.body ? host.getBoundingClientRect() : null;
        // The board (contain: paint) is the bubble's containing block, so the bubble moves with
        // the board's scrolled content: a board scrolled by focus, though it hides its overflow,
        // would otherwise draw the bubble that far off, over the panel.
        const originLeft = hostBox ? hostBox.left + host!.clientLeft - host!.scrollLeft : 0;
        const originTop = hostBox ? hostBox.top + host!.clientTop - host!.scrollTop : 0;
        const { left: roomLeft, right: roomRight } = stackCalloutSideRoom(panelBox, board);
        let next: CalloutPlacement;
        if (Math.max(roomLeft, roomRight) >= STACK_CALLOUT_MIN_WIDTH_PX) {
          const onLeft = side === "left"
            ? roomLeft >= STACK_CALLOUT_MIN_WIDTH_PX
            : roomRight < STACK_CALLOUT_MIN_WIDTH_PX;
          const width = Math.round(Math.min(preferredWidthPx, onLeft ? roomLeft : roomRight));
          const left = Math.round(onLeft ? panelBox.left - STACK_CALLOUT_GAP_PX - width : panelBox.right + STACK_CALLOUT_GAP_PX);
          const anchorY = cardBox.top + anchorOffsetPx;
          const top = Math.round(Math.max(areaTop, Math.min(anchorY - TAIL_INSET_PX - 8, areaBottom - height)));
          const tailAt = Math.round(Math.max(TAIL_INSET_PX, Math.min(anchorY - top, height - TAIL_INSET_PX)));
          next = { left, top, width, tailAt, tailEdge: onLeft ? "right" : "left", originLeft, originTop, maxContentHeight };
        } else {
          // No room beside the panel (it opened because it was asked for): below the panel or
          // above it, clear of every row, else below the card or above it.
          const width = Math.round(Math.min(preferredWidthPx, areaRight - areaLeft));
          const anchorX = cardBox.left + cardBox.width / 2;
          const left = Math.round(Math.max(areaLeft, Math.min(anchorX - width / 2, areaRight - width)));
          const belowPanel = panelBox.bottom + STACK_CALLOUT_GAP_PX;
          const abovePanel = panelBox.top - STACK_CALLOUT_GAP_PX - height;
          const belowCard = cardBox.bottom + STACK_CALLOUT_GAP_PX;
          let top: number;
          let below: boolean;
          if (belowPanel + height <= areaBottom) {
            [top, below] = [belowPanel, true];
          } else if (abovePanel >= areaTop) {
            [top, below] = [abovePanel, false];
          } else if (belowCard + height <= areaBottom) {
            [top, below] = [belowCard, true];
          } else {
            [top, below] = [Math.max(areaTop, cardBox.top - STACK_CALLOUT_GAP_PX - height), false];
          }
          // On the board whatever the card's place: a card scrolled out of the pile (an older
          // entry kept focused) would otherwise take the bubble off it.
          top = Math.max(areaTop, Math.min(top, areaBottom - height));
          const tailAt = Math.round(Math.max(TAIL_INSET_PX, Math.min(anchorX - left, width - TAIL_INSET_PX)));
          next = { left, top: Math.round(top), width, tailAt, tailEdge: below ? "top" : "bottom", originLeft, originTop, maxContentHeight };
        }
        if (samePlacement(placementRef.current, next)) {
          stableFrames += 1;
          if (countsAsFrame) pointerHeldFramesRef.current += 1;
        } else {
          stableFrames = 0;
          pointerHeldFramesRef.current = 0;
          placementRef.current = next;
          setPlacement(next);
        }
        syncTakesPointer();
      }
      if (stableFrames < SETTLED_FRAMES) frame = requestAnimationFrame(onFrame);
    };
    // Place it before the first paint, so it never shows unplaced, then follow by frames.
    place(false);
    window.addEventListener("resize", wake);
    window.addEventListener("scroll", wake, true);
    window.addEventListener("pointermove", wake, { passive: true });
    return () => {
      cancelAnimationFrame(frame);
      // A press let go after the bubble is gone must not start the loop again.
      wakeRef.current = () => {};
      window.removeEventListener("resize", wake);
      window.removeEventListener("scroll", wake, true);
      window.removeEventListener("pointermove", wake);
    };
  });

  if (!host) return null;
  return createPortal(
    <motion.div
      ref={calloutRef}
      id={id}
      role="group"
      aria-label={ariaLabel}
      // While it fades out (another entry's bubble may already be fading in), it is gone
      // for every purpose but the eye: not read, focused, clicked or found as the bubble.
      aria-hidden={isPresent ? undefined : true}
      inert={!isPresent}
      data-stack-callout
      data-testid={isPresent ? "stack-callout" : "stack-callout-leaving"}
      // The bubble is a React child of its card: keep its pointer and click events from
      // reaching the card's own handlers (inspect, choose as a target, long-press).
      onPointerDown={(event) => event.stopPropagation()}
      // Before its own buttons, which keep their presses to themselves.
      onPointerDownCapture={pressInside}
      onClick={(event) => event.stopPropagation()}
      onKeyDown={onKeyDown}
      onFocus={onFocus}
      onMouseLeave={onMouseLeave}
      onPointerEnter={pointerEnter}
      onPointerLeave={pointerLeave}
      className={`fixed z-[36] rounded-[10px] border border-violet-300/55 bg-slate-900/[0.97] shadow-[0_6px_18px_rgba(0,0,0,0.6)] ${isPresent && takesPointer ? "" : "pointer-events-none"}`}
      // Appears and disappears like the board's other hover bubbles (AvatarHoverPreview).
      variants={stackCalloutVariants(Boolean(shouldReduceMotion))}
      initial="hidden"
      animate="shown"
      exit="gone"
      onAnimationComplete={(played) => {
        if (played !== "shown") return;
        enteredRef.current = true;
        syncTakesPointer();
      }}
      transition={{ duration: 0.18, ease: [0.22, 0.61, 0.36, 1] }}
      style={{
        left: placement ? placement.left - placement.originLeft : -9999,
        top: placement ? placement.top - placement.originTop : 0,
        width: placement?.width ?? preferredWidthPx,
        visibility: placement && !replaced ? "visible" : "hidden",
        transformOrigin: placement ? TAIL_ORIGIN[placement.tailEdge](placement.tailAt) : "50% 50%",
      }}
    >
      {placement && (
        <span
          aria-hidden="true"
          className={`pointer-events-none absolute h-3 w-3 rotate-45 border-violet-300/55 bg-slate-900 ${TAIL_CLASS[placement.tailEdge]}`}
          style={placement.tailEdge === "left" || placement.tailEdge === "right"
            ? { top: placement.tailAt - 6 }
            : { left: placement.tailAt - 6 }}
        />
      )}
      <div
        ref={contentRef}
        data-testid="stack-callout-content"
        // Capped, it scrolls: in the tab order (first, through the card's Tab bridge), so the
        // keyboard can scroll to its end.
        tabIndex={placement?.maxContentHeight == null ? undefined : 0}
        className={placement?.maxContentHeight == null
          ? undefined
          : "overflow-y-auto overscroll-contain rounded-sm focus-visible:outline focus-visible:outline-2 focus-visible:outline-purple-300"}
        style={placement?.maxContentHeight == null ? undefined : { maxHeight: placement.maxContentHeight }}
      >
        {children}
      </div>
      {/* A browser looks again at what a still mouse is over when the layout changes, and not
          when only pointer-events does: this empty box makes the resting bubble one it notices. */}
      {isPresent && takesPointer && <span aria-hidden="true" className="absolute" />}
    </motion.div>,
    host,
  );
}
