import { useCallback, useContext, useEffect, useId, useLayoutEffect, useRef, useState, type CSSProperties, type FocusEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";

import { KEYWORD_BADGE_ATTRIBUTE, MARKER_LIST_ATTRIBUTE, MARKER_LIST_GRACE_MS, STATUS_BADGE_ATTRIBUTE } from "../../game/unTouch";
import { useLongPress } from "../../hooks/useLongPress";
import { useLiveElementRects } from "../../hooks/useLiveElementRects";
import { CARD_HOVER_EXEMPT_ATTRIBUTE } from "../../utils/cardHoverProbe";
import { BoardInputGatedContext } from "./BoardInteractionContext";

// Slop undoes the full painted zoom, including the row probe fit that
// KEEP_TAP_SIZE leaves in the marker's paint.
const TRIGGER_CLASS = "[--marker-touch-size:calc(44px/(var(--seat-zoom,1)*var(--paint-row-zoom,1)*var(--marker-zoom,1)))] [pointer-events:var(--tap-through-events,auto)] cursor-help border-0 bg-transparent p-0 text-inherit focus-visible:outline-2 focus-visible:outline-cyan-300";
const STATUS_SLOP_CLASS = "[@media(pointer:coarse)]:before:absolute [@media(pointer:coarse)]:before:left-1/2 [@media(pointer:coarse)]:before:min-w-[var(--marker-touch-size)] [@media(pointer:coarse)]:before:min-h-[var(--marker-touch-size)] [@media(pointer:coarse)]:before:-translate-x-1/2 [@media(pointer:coarse)]:before:content-[''] [@media(pointer:coarse)]:before:top-1/2 [@media(pointer:coarse)]:before:h-full [@media(pointer:coarse)]:before:w-full [@media(pointer:coarse)]:before:-translate-y-1/2";
const PANEL_MAX_HEIGHT_REM = 28;
const PLACEMENT_TOLERANCE_PX = 1;

function blockContextMenu(event: React.MouseEvent) {
  event.preventDefault();
  event.stopPropagation();
}

// The list can close or unmount before the physical key is released.
function consumeEscapePress(press: KeyboardEvent) {
  const code = press.code || press.key;
  const swallow = (event: KeyboardEvent) => {
    if ((event.code || event.key) !== code) return;
    event.preventDefault();
    event.stopPropagation();
  };
  const release = (event: Event) => {
    if (event instanceof KeyboardEvent && (event.code || event.key) !== code) return;
    window.removeEventListener("keydown", swallow, true);
    window.removeEventListener("keyup", release, true);
    window.removeEventListener("blur", release);
  };
  swallow(press);
  window.addEventListener("keydown", swallow, true);
  window.addEventListener("keyup", release, true);
  window.addEventListener("blur", release);
}

interface MarkerDetailsProps {
  /** Which board marker this is; keyword and status triggers carry their own attribute. */
  kind: "keywords" | "statuses";
  /** The permanent's viewer-safe display name. */
  cardName: string;
  /** An optional accessible name that summarizes the displayed markers. */
  triggerLabel?: string;
  children: ReactNode;
  details: ReactNode;
  className?: string;
  style?: CSSProperties;
}

/** A named, scrollable list, portalled out of tapped cards, stacks and seat panes.
 * Tap/hold pin it; hover/focus expose the same list.
 * Marker presses (tap, click, hold, drag) never select, activate, drag, or open the card.
 * Hovering the trigger shows only the marker list. The card face owns the preview.
 */
export function MarkerDetails({ kind, cardName, triggerLabel, children, details, className, style }: MarkerDetailsProps) {
  const { t } = useTranslation("game");
  const heading = t(`markers.${kind}`);
  const label = t(kind === "keywords" ? "markers.keywordsOf" : "markers.statusesOf", { name: cardName });
  const inputGated = useContext(BoardInputGatedContext);
  const id = useId();
  const descriptionId = `${id}-description`;
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const focusOrigin = useRef({ keyboard: false, restoring: false, mouseDown: false, windowBlurred: false });
  const justOpenedByFocus = useRef(false);
  const closeTimer = useRef<number | undefined>(undefined);
  const activePress = useRef<number | null>(null);
  const [hover, setHover] = useState(false);
  const [pinned, setPinned] = useState(false);
  const [modal, setModal] = useState<HTMLElement | null>(null);
  const [position, setPosition] = useState({ left: 8, top: 8, maxWidth: 352, maxHeight: 448, transform: "" });
  const open = !inputGated && (hover || pinned);
  const liveRects = useLiveElementRects(new Map(
    open && trigger.current ? [["trigger", [trigger.current]]] : [],
  ));
  const liveAnchor = liveRects.get("trigger");
  const captureModal = useCallback(() => {
    if (!panel.current) setModal(trigger.current?.closest<HTMLElement>('[aria-modal="true"]') ?? null);
  }, []);
  const showHover = () => { captureModal(); setHover(true); };
  const pin = useCallback(() => { captureModal(); setPinned(true); }, [captureModal]);
  const { handlers, firedRef, cancel: cancelPress } = useLongPress(pin);
  const cancelClose = useCallback(() => {
    window.clearTimeout(closeTimer.current);
    closeTimer.current = undefined;
  }, []);
  const dismiss = useCallback(() => {
    cancelClose();
    if (activePress.current === null) firedRef.current = false;
    setHover(false);
    setPinned(false);
  }, [cancelClose, firedRef]);
  const restoreTriggerFocus = useCallback(() => {
    focusOrigin.current.restoring = true;
    trigger.current?.focus({ preventScroll: true });
    focusOrigin.current.restoring = false;
  }, []);
  // A tap can send its compatibility mousedown/focus after pointerup.
  const focusTrigger = (event: FocusEvent<HTMLButtonElement>) => {
    const origin = focusOrigin.current;
    const windowRefocus = origin.windowBlurred && event.relatedTarget === null;
    origin.windowBlurred = false;
    if (origin.restoring || activePress.current !== null || origin.mouseDown) return;
    if (!windowRefocus) origin.keyboard = true;
    if (!origin.keyboard) return;
    if (!open) {
      // A seat replay focuses the trigger and sends pointerdown in the same turn.
      justOpenedByFocus.current = true;
      queueMicrotask(() => { justOpenedByFocus.current = false; });
    }
    showHover();
  };
  const leaveFocus = (event: FocusEvent<HTMLElement>) => {
    const next = event.relatedTarget;
    // A window blur dispatches blur without moving DOM focus.
    focusOrigin.current.windowBlurred = next === null && event.currentTarget === trigger.current
      && document.activeElement === trigger.current;
    if (next instanceof Node && (next === trigger.current || panel.current?.contains(next))) return;
    if (!focusOrigin.current.windowBlurred) focusOrigin.current.keyboard = false;
    if (!pinned || next !== null) dismiss();
  };
  const finishPress = (pointerId: number) => {
    if (activePress.current === pointerId) activePress.current = null;
  };
  const leave = () => {
    cancelClose();
    closeTimer.current = window.setTimeout(() => {
      if (!focusOrigin.current.keyboard) setHover(false);
    }, MARKER_LIST_GRACE_MS);
  };
  useEffect(() => cancelClose, [cancelClose]);

  useLayoutEffect(() => {
    // Removing a focused panel need not dispatch blur.
    if (!open && document.activeElement !== trigger.current) focusOrigin.current.keyboard = false;
    if (inputGated) {
      cancelPress();
      activePress.current = null;
      focusOrigin.current.mouseDown = false;
      dismiss();
    } else if (pinned) {
      panel.current?.focus({ preventScroll: true });
    }
  }, [open, inputGated, pinned, cancelPress, dismiss]);

  useEffect(() => {
    if (!open) return;
    const outside = (event: PointerEvent) => {
      const target = event.target;
      if (!(target instanceof Node)) return;
      if (trigger.current?.contains(target) || panel.current?.contains(target)) return;
      if (target instanceof Element && target.closest("[data-seat-hold]")) {
        // The copy keeps the marker's identity even if the list was closed when it was taken.
        const marker = target.closest("button");
        if (marker?.getAttribute("data-state-marker-id") === id) return;
      }
      dismiss();
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      if (pinned || focusOrigin.current.keyboard) consumeEscapePress(event);
      if (panel.current?.contains(document.activeElement)) restoreTriggerFocus();
      dismiss();
    };
    document.addEventListener("pointerdown", outside, true);
    document.addEventListener("keydown", escape, true);
    return () => {
      document.removeEventListener("pointerdown", outside, true);
      document.removeEventListener("keydown", escape, true);
    };
  }, [open, pinned, dismiss, restoreTriggerFocus, id]);

  useLayoutEffect(() => {
    if (!open) return;
    const place = () => {
      if (!trigger.current || !panel.current) return;
      const anchor = liveAnchor ?? trigger.current.getBoundingClientRect();
      const box = panel.current.getBoundingClientRect();
      const viewport = window.visualViewport;
      const leftEdge = (viewport?.offsetLeft ?? 0) + 8;
      const topEdge = (viewport?.offsetTop ?? 0) + 8;
      const right = leftEdge + (viewport?.width ?? window.innerWidth) - 16;
      const bottom = topEdge + (viewport?.height ?? window.innerHeight) - 16;
      const maxWidth = Math.max(0, right - leftEdge);
      const viewportHeight = Math.max(0, bottom - topEdge);
      const width = Math.min(box.width, maxWidth);
      // Measure the full scrollable content plus borders, regardless of the current cap.
      const style = getComputedStyle(panel.current);
      const naturalHeight = panel.current.scrollHeight
        + (parseFloat(style.borderTopWidth) || 0)
        + (parseFloat(style.borderBottomWidth) || 0);
      const rootFontSize = parseFloat(getComputedStyle(document.documentElement).fontSize);
      const height = Math.min(viewportHeight, naturalHeight, PANEL_MAX_HEIGHT_REM * rootFontSize);
      let left = Math.max(leftEdge, Math.min(anchor.left, right - width));
      const above = Math.min(bottom, anchor.top - 8);
      const below = Math.max(topEdge, anchor.top + anchor.height + 8);
      const roomAbove = above - topEdge;
      const roomBelow = bottom - below;
      const fitsAbove = roomAbove + PLACEMENT_TOLERANCE_PX >= height;
      const constrained = !fitsAbove && roomBelow + PLACEMENT_TOLERANCE_PX < height;
      const useAbove = fitsAbove || (constrained && roomAbove >= roomBelow);
      const maxHeight = constrained ? Math.max(0, useAbove ? roomAbove : roomBelow) : viewportHeight;
      let top = useAbove ? (constrained ? above : above - height) : below;
      if (modal) {
        // The drawer's backdrop filter makes its padding box the fixed containing block.
        const frame = modal.getBoundingClientRect();
        left -= frame.left + modal.clientLeft;
        top -= frame.top + modal.clientTop;
      }
      const transform = constrained && useAbove ? "translateY(-100%)" : "";
      setPosition((previous) => previous.left === left && previous.top === top && previous.maxWidth === maxWidth && previous.maxHeight === maxHeight && previous.transform === transform ? previous : { left, top, maxWidth, maxHeight, transform });
    };
    place();
    window.addEventListener("resize", place);
    window.addEventListener("scroll", place, true);
    window.visualViewport?.addEventListener("resize", place);
    window.visualViewport?.addEventListener("scroll", place);
    const observer = typeof ResizeObserver === "undefined" ? undefined : new ResizeObserver(place);
    if (panel.current) observer?.observe(panel.current);
    return () => {
      window.removeEventListener("resize", place);
      window.removeEventListener("scroll", place, true);
      window.visualViewport?.removeEventListener("resize", place);
      window.visualViewport?.removeEventListener("scroll", place);
      observer?.disconnect();
    };
  }, [open, details, liveAnchor, modal]);

  return (
    <>
      <button
        ref={trigger}
        type="button"
        disabled={inputGated}
        data-owns-tap=""
        data-state-marker-id={id}
        {...{
          [CARD_HOVER_EXEMPT_ATTRIBUTE]: "hover-only",
          [kind === "keywords" ? KEYWORD_BADGE_ATTRIBUTE : STATUS_BADGE_ATTRIBUTE]: "",
        }}
        aria-label={triggerLabel ?? label}
        aria-expanded={open}
        aria-haspopup="dialog"
        aria-controls={open && pinned ? id : undefined}
        aria-describedby={open && !pinned ? descriptionId : undefined}
        className={`${TRIGGER_CLASS} ${kind === "statuses" ? STATUS_SLOP_CLASS : ""} ${className ?? ""}`}
        style={style}
        onPointerEnter={(event) => { if (!inputGated && event.pointerType !== "touch") { cancelClose(); showHover(); } }}
        onPointerDown={(event) => {
          event.stopPropagation();
          if (!inputGated) {
            if (event.pointerType !== "mouse" && justOpenedByFocus.current) setHover(false);
            justOpenedByFocus.current = false;
            focusOrigin.current.keyboard = false;
            if (activePress.current === null || event.isPrimary) activePress.current = event.pointerId;
            handlers.onPointerDown(event);
          }
        }}
        // Pointer ends must bubble to the held seat's window listener.
        onPointerMove={handlers.onPointerMove}
        onPointerUp={(event) => { finishPress(event.pointerId); handlers.onPointerUp(event); }}
        onPointerCancel={(event) => { finishPress(event.pointerId); handlers.onPointerCancel(event); }}
        onPointerLeave={(event) => { finishPress(event.pointerId); handlers.onPointerLeave(event); leave(); }}
        onMouseDown={() => { focusOrigin.current.mouseDown = true; }}
        onMouseUp={() => { focusOrigin.current.mouseDown = false; }}
        onMouseLeave={() => { focusOrigin.current.mouseDown = false; }}
        onContextMenu={blockContextMenu}
        onFocus={focusTrigger}
        onBlur={leaveFocus}
        onKeyDown={(event) => {
          // The document capture handler alone decides whether the list owns Escape.
          const activation = event.key === "Enter" || event.key === " ";
          if (activation || (open && event.key !== "Escape")) event.stopPropagation();
          if (activation) {
            focusOrigin.current.keyboard = true;
            firedRef.current = false;
          }
        }}
        onClick={(event) => {
          event.stopPropagation();
          if (firedRef.current) { firedRef.current = false; return; }
          captureModal();
          setHover(false);
          setPinned((previous) => !previous);
        }}
        onDoubleClick={(event) => event.stopPropagation()}
      >
        {children}
      </button>
      {open && createPortal(
        <div
          data-arrow-overlay=""
          {...{ [MARKER_LIST_ATTRIBUTE]: "" }}
          ref={panel}
          id={id}
          tabIndex={-1}
          role={pinned ? "dialog" : "tooltip"}
          aria-label={label}
          className="pointer-events-auto fixed z-[150] overflow-y-auto overscroll-contain rounded-xl border border-slate-500 bg-slate-950 p-3 text-start text-xs leading-snug text-slate-100 shadow-xl"
          style={{ ...position, width: "min(22rem, calc(100vw - 16px))", maxHeight: `min(${PANEL_MAX_HEIGHT_REM}rem, ${position.maxHeight}px)` }}
          onPointerEnter={() => { cancelClose(); setHover(true); }}
          onPointerLeave={leave}
          onPointerDown={(event) => {
            focusOrigin.current.keyboard = false;
            event.stopPropagation();
          }}
          onPointerMove={(event) => event.stopPropagation()}
          onClick={(event) => event.stopPropagation()}
          onDoubleClick={(event) => event.stopPropagation()}
          onContextMenu={blockContextMenu}
          onKeyDown={(event) => {
            if (event.key !== "Escape") event.stopPropagation();
            // Forward Tab from the list reaches its Close button. At either end,
            // resume at the marker rather than tabbing out of the drawer.
            if (modal && event.key === "Tab" && (event.shiftKey || event.target !== event.currentTarget)) {
              event.preventDefault();
              restoreTriggerFocus();
              dismiss();
            }
          }}
          onBlur={leaveFocus}
        >
          <div id={descriptionId}>
            <div className="mb-2 flex items-center justify-between gap-3">
              <strong className="min-w-0 break-words">{heading}</strong>
              {pinned && <button type="button" className="shrink-0 rounded border border-slate-500 px-2 py-1 focus-visible:outline-2 focus-visible:outline-cyan-300 [@media(pointer:coarse)]:min-h-11 [@media(pointer:coarse)]:min-w-11" aria-label={t("markers.close")} onClick={() => { restoreTriggerFocus(); dismiss(); }}>{t("markers.close")}</button>}
            </div>
            {details}
          </div>
        </div>, modal ?? document.body,
      )}
    </>
  );
}
