import { useCallback, useLayoutEffect, useRef, useState } from "react";
import { type MotionStyle, type MotionValue, type PanInfo, useMotionValue } from "framer-motion";

import { useUiStore } from "../stores/uiStore.ts";
import {
  usePreferencesStore,
  type FlexTableSize,
  type FlexWidgetKey,
  type WidgetOffset,
} from "../stores/preferencesStore.ts";

/** Keep at least this many pixels of a widget on-screen when clamping a
 *  cross-monitor offset back into view. */
const VIEWPORT_MARGIN = 24;

/** Release within this many pixels of the docked home (offset 0,0) and the
 *  widget magnetically snaps back home. Matches the home-ghost affordance. */
const SNAP_HOME_PX = 28;

/** What a draggable wrapper repositions. A shared-global widget, or the opponent
 *  HUD whose offset is keyed by table size (1v1 vs multiplayer). */
export type DraggableTarget =
  | { kind: "widget"; key: FlexWidgetKey }
  | { kind: "opponentHud"; tableSize: FlexTableSize };

/** Allowed translations relative to the widget's untransformed anchor. */
export interface WidgetOffsetBounds {
  left: number;
  right: number;
  top: number;
  bottom: number;
}

/** Limits applied where a drag lands and to a saved offset, without changing how the drag
 *  itself follows the pointer (unlike `WidgetOffsetBounds`). */
export type WidgetReleaseLimits = WidgetOffsetBounds;

/** Props to spread onto the inner `motion.div` that wraps a widget's content.
 *  `x`/`y` apply the persisted offset at all times (so a customized layout
 *  survives normal play); `drag` is enabled only in Flex Layout edit mode. */
export interface DraggableWidgetProps {
  ref: React.RefObject<HTMLDivElement | null>;
  style: MotionStyle;
  drag: boolean;
  dragMomentum: false;
  dragElastic: 0;
  onDragStart: (event: MouseEvent | TouchEvent | PointerEvent, info: PanInfo) => void;
  onDrag?: (event: MouseEvent | TouchEvent | PointerEvent, info: PanInfo) => void;
  onDragEnd: () => void;
  onClickCapture?: (e: React.MouseEvent) => void;
  /** True while a reposition drag is in progress — gates the home-ghost. */
  dragging: boolean;
  /** Live offset motion values, so the call site can counter-translate a
   *  home-ghost marker to the docked position (the "snap zone"). */
  x: MotionValue<number>;
  y: MotionValue<number>;
  /** Box-scale applied to this widget (1 unless box-scalable + scaled). The
   *  home-ghost must divide its counter-translate by this, since the scale
   *  composes with `x`/`y` in the same transform. */
  scale: number;
}

function useTargetOffset(target: DraggableTarget): WidgetOffset | undefined {
  // Scoped selector: returns the same reference until THIS target's offset
  // changes, so dragging one widget never re-renders the others.
  return usePreferencesStore((s) =>
    target.kind === "widget"
      ? s.flexLayout.widgets[target.key]
      : s.flexLayout.opponentHudByTableSize[target.tableSize],
  );
}

/** The zoom an element is drawn at: the product of CSS `zoom` over it and its ancestors.
 *  `getBoundingClientRect` returns screen pixels, while a transform's translation and the
 *  saved offset are in the element's own CSS pixels; this converts between them. */
function drawnZoom(el: Element): number {
  let zoom = 1;
  for (let node: Element | null = el; node; node = node.parentElement) {
    zoom *= Number(getComputedStyle(node).zoom) || 1;
  }
  return zoom;
}

/** The offsets along one axis that keep the span `from`–`to` inside the board. The dock (0) is always
 *  allowed; along an axis where the span is larger than the board, the dock is the only place. */
function keptOffsets(from: number, to: number, boardFrom: number, boardTo: number): [number, number] {
  if (to - from > boardTo - boardFrom) return [0, 0];
  return [Math.min(0, Math.round(boardFrom - from)), Math.max(0, Math.round(boardTo - to))];
}

/**
 * Release limits for a widget with none of its own: its buttons stay inside the board column, which
 * clips, so that none can take focus unseen. Measured on the buttons, not the widget's box, which
 * may span far more than it draws; a button scrolled out of a list inside the widget does not count.
 * A HUD's plate counts before it is one: it becomes a button when its player can be targeted.
 */
function measureOwnLimits(el: HTMLElement | null): WidgetReleaseLimits | undefined {
  const board = el?.closest<HTMLElement>("[data-game-board-column]");
  if (!el || !board) return undefined;
  const boxes = Array.from(el.querySelectorAll<HTMLElement>("button, a[href], input, select, [tabindex]:not([tabindex='-1']), [data-hud-plate]"))
    .map((control) => {
      let { left, right, top, bottom } = control.getBoundingClientRect();
      for (let list = control.parentElement; list && list !== el; list = list.parentElement) {
        const { overflowX, overflowY } = getComputedStyle(list);
        const clip = list.getBoundingClientRect();
        if (overflowX === "auto" || overflowX === "scroll") [left, right] = [Math.max(left, clip.left), Math.min(right, clip.right)];
        if (overflowY === "auto" || overflowY === "scroll") [top, bottom] = [Math.max(top, clip.top), Math.min(bottom, clip.bottom)];
      }
      return { left, right, top, bottom };
    })
    .filter((box) => box.right > box.left && box.bottom > box.top);
  if (!boxes.length) return undefined;
  const room = board.getBoundingClientRect();
  const { transform } = getComputedStyle(el);
  const { e: dx, f: dy } = new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
  // The translation is in the widget's own CSS pixels; the boxes and the board are in
  // screen pixels. Convert the translation to screen pixels, then the room back to own pixels.
  const zoom = drawnZoom(el);
  const [leftScreen, rightScreen] = keptOffsets(
    Math.min(...boxes.map((box) => box.left)) - dx * zoom, Math.max(...boxes.map((box) => box.right)) - dx * zoom,
    room.left, room.right,
  );
  const [topScreen, bottomScreen] = keptOffsets(
    Math.min(...boxes.map((box) => box.top)) - dy * zoom, Math.max(...boxes.map((box) => box.bottom)) - dy * zoom,
    room.top, room.bottom,
  );
  return {
    left: Math.round(leftScreen / zoom), right: Math.round(rightScreen / zoom),
    top: Math.round(topScreen / zoom), bottom: Math.round(bottomScreen / zoom),
  };
}

/** `measureOwnLimits` when the widget appears, when it or the board changes size (a window resize,
 *  the log opening, a pile filling), when keyboard focus enters it (its dock can move with nothing resizing)
 *  and at a drop, through the returned function. Never per frame. */
function useOwnReleaseLimits(
  ref: React.RefObject<HTMLDivElement | null>, enabled: boolean, scale: number,
): [WidgetReleaseLimits | undefined, () => WidgetReleaseLimits | undefined] {
  const [limits, setLimits] = useState<WidgetReleaseLimits>();
  const measuredZoom = useRef<number | undefined>(undefined);
  const measure = useCallback(() => {
    const el = ref.current;
    measuredZoom.current = el ? drawnZoom(el) : undefined;
    const next = measureOwnLimits(el);
    setLimits((prev) => (prev && next && prev.left === next.left && prev.right === next.right
      && prev.top === next.top && prev.bottom === next.bottom ? prev : next));
    return next;
  }, [ref]);
  useLayoutEffect(() => {
    const el = ref.current;
    const board = el?.closest<HTMLElement>("[data-game-board-column]");
    if (!enabled || !el || !board || typeof ResizeObserver === "undefined") return;
    let frame = 0;
    const schedule = () => { frame ||= requestAnimationFrame(() => { frame = 0; measure(); }); };
    const observer = new ResizeObserver(schedule);
    for (const watched of [el, board, ...el.children]) observer.observe(watched);
    // A seat's zoom can change with nothing resizing in own pixels (useFitSeatZoom writes style.zoom):
    // re-measure when the drawn zoom differs from the one the limits were measured at.
    const zoomObserver = new MutationObserver(() => {
      if (drawnZoom(el) !== measuredZoom.current) schedule();
    });
    for (let node = el.parentElement; node; node = node.parentElement) {
      zoomObserver.observe(node, { attributes: true, attributeFilter: ["style"] });
      if (node === board) break;
    }
    // Keyboard focus only: a press focuses too, and moving the widget under the pointer loses the click.
    const onFocus = (event: FocusEvent) => { if ((event.target as Element).matches(":focus-visible")) schedule(); };
    el.addEventListener("focusin", onFocus);
    // Before the first paint, so a place saved off the board is never drawn there.
    measure();
    return () => {
      observer.disconnect();
      zoomObserver.disconnect();
      el.removeEventListener("focusin", onFocus);
      cancelAnimationFrame(frame);
    };
  }, [ref, enabled, scale, measure]);
  return [enabled ? limits : undefined, measure];
}

/** Widgets that support a whole-box `transform: scale()` (the ones with a scale
 *  stepper in the edit toolbar). Their keys are both `FlexWidgetKey` and
 *  `FlexScaleKey`, so the lookup below narrows safely. */
const BOX_SCALABLE_WIDGETS = new Set<FlexWidgetKey>(["actionRail", "playerPiles"]);

function useTargetScale(target: DraggableTarget): number {
  return usePreferencesStore((s) => {
    if (target.kind !== "widget" || !BOX_SCALABLE_WIDGETS.has(target.key)) return 1;
    return s.flexLayout.scales?.[target.key as "actionRail" | "playerPiles"] ?? 1;
  });
}

/**
 * Makes a board widget drag-repositionable in Flex Layout edit mode, persisting
 * its offset to `preferencesStore`. Net-new infrastructure built directly on
 * Framer Motion's `drag` (it is NOT a wrapper over the card gesture hook, which
 * owns the card-cast release decision in `game/cardGesture`). Returns props for
 * an inner `motion.div`;
 * the call site decides which node to wrap so existing transforms (e.g. a HUD's
 * `-translate-x-1/2`) on the outer node are never clobbered.
 */
export function useDraggableWidget(
  target: DraggableTarget,
  offsetBounds?: WidgetOffsetBounds,
  maxScale = Infinity,
  releaseLimits?: WidgetReleaseLimits,
): DraggableWidgetProps {
  const flexEditMode = useUiStore((s) => s.flexEditMode);
  const offset = useTargetOffset(target);
  const scale = Math.min(useTargetScale(target), maxScale);
  const ref = useRef<HTMLDivElement>(null);
  const x = useMotionValue(offset?.dx ?? 0);
  const y = useMotionValue(offset?.dy ?? 0);
  const [dragging, setDragging] = useState(false);
  const dragInProgress = useRef(false);
  const fittedDragSample = useRef<{
    offsetX: number; offsetY: number;
    originX: number; originY: number;
    screenX: number; screenY: number;
  } | null>(null);
  const { left, right, top, bottom } = offsetBounds ?? {};
  const measuresOwn = offsetBounds === undefined && releaseLimits === undefined;
  const [ownLimits, measureOwn] = useOwnReleaseLimits(ref, measuresOwn, scale);
  const limits = releaseLimits ?? ownLimits;
  const limitLeft = limits?.left;
  const limitRight = limits?.right;
  const limitTop = limits?.top;
  const limitBottom = limits?.bottom;
  const bounded = offsetBounds !== undefined;
  const measureAnchor = useCallback(() => {
    const el = ref.current;
    if (!el) return { x: 0, y: 0 };
    const rect = el.getBoundingClientRect();
    const transform = getComputedStyle(el).transform;
    const matrix = new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
    // Subtract the DOM's rendered translation, not motion values that Framer
    // may already have advanced. The remainder includes dock/board/scale shifts.
    // The translation is in the element's own CSS pixels; the rect is in screen pixels.
    const zoom = drawnZoom(el);
    return { x: rect.left - matrix.e * zoom, y: rect.top - matrix.f * zoom };
  }, []);

  // CSS anchors can change even when the four translation limits do not.
  // Compensate every layout commit before paint without refitting the hold.
  useLayoutEffect(() => {
    const sample = fittedDragSample.current;
    if (!dragInProgress.current || !sample) return;
    const el = ref.current;
    const anchor = measureAnchor();
    const zoom = el ? drawnZoom(el) : 1;
    x.set((sample.screenX - anchor.x) / zoom);
    y.set((sample.screenY - anchor.y) / zoom);
  });

  // Re-apply the saved preference before fitting the rendered offset. Board
  // growth restores a customization that was temporarily bounded on a phone.
  // Neither this fit nor the legacy viewport recovery writes preferences.
  // Bounds may change in response to the translated widget itself. The pointer
  // owns both motion values until release, even before dragging state commits.
  useLayoutEffect(() => {
    if (dragInProgress.current) return;
    x.set(offset?.dx ?? 0);
    y.set(offset?.dy ?? 0);
    if (left !== undefined && right !== undefined && top !== undefined && bottom !== undefined) {
      x.set(Math.max(left, Math.min(right, x.get())));
      y.set(Math.max(top, Math.min(bottom, y.get())));
      return;
    }
    // A saved offset outside the release limits is shown at the nearest limit; what was saved stays.
    if (limitLeft !== undefined && limitRight !== undefined) x.set(Math.max(limitLeft, Math.min(limitRight, x.get())));
    if (limitTop !== undefined && limitBottom !== undefined) y.set(Math.max(limitTop, Math.min(limitBottom, y.get())));
    const el = ref.current;
    if (!el || offset == null) return;
    // The offset was just re-applied, so the painted box may still show an earlier translation: it is
    // taken less the translation it is painted with, then moved to where the offset will draw it.
    const zoom = drawnZoom(el);
    const { width, height } = el.getBoundingClientRect();
    const anchor = measureAnchor();
    const rect = {
      left: anchor.x + x.get() * zoom, right: anchor.x + x.get() * zoom + width,
      top: anchor.y + y.get() * zoom, bottom: anchor.y + y.get() * zoom + height,
    };
    let cx = x.get();
    let cy = y.get();
    if (rect.left > window.innerWidth - VIEWPORT_MARGIN) {
      cx -= (rect.left - (window.innerWidth - VIEWPORT_MARGIN)) / zoom;
    }
    if (rect.top > window.innerHeight - VIEWPORT_MARGIN) {
      cy -= (rect.top - (window.innerHeight - VIEWPORT_MARGIN)) / zoom;
    }
    if (rect.right < VIEWPORT_MARGIN) cx += (VIEWPORT_MARGIN - rect.right) / zoom;
    if (rect.bottom < VIEWPORT_MARGIN) cy += (VIEWPORT_MARGIN - rect.bottom) / zoom;
    if (cx !== x.get()) x.set(cx);
    if (cy !== y.get()) y.set(cy);
  }, [offset?.dx, offset?.dy, offset, x, y, left, right, top, bottom, limitLeft, limitRight, limitTop, limitBottom, dragging, measureAnchor]);

  const persist = useCallback(
    (next: WidgetOffset) => {
      const store = usePreferencesStore.getState();
      if (target.kind === "widget") {
        store.setFlexWidgetOffset(target.key, next);
      } else {
        store.setFlexOpponentHudOffset(target.tableSize, next);
      }
    },
    [target],
  );

  const onDragStart = useCallback((_event: MouseEvent | TouchEvent | PointerEvent, info: PanInfo) => {
    dragInProgress.current = true;
    const anchor = bounded ? measureAnchor() : null;
    const zoom = bounded && ref.current ? drawnZoom(ref.current) : 1;
    fittedDragSample.current = anchor ? {
      offsetX: 0, offsetY: 0,
      // Framer queues onDragStart after its first raw origin + offset write.
      originX: anchor.x + (x.get() - info.offset.x) * zoom,
      originY: anchor.y + (y.get() - info.offset.y) * zoom,
      screenX: anchor.x + x.get() * zoom, screenY: anchor.y + y.get() * zoom,
    } : null;
    setDragging(true);
  }, [bounded, measureAnchor, x, y]);

  // Framer writes origin + pointer offset on every frame, including stationary
  // samples. Our origin and fitted sample are screen-space positions, so a CSS
  // anchor shift must be removed from both fresh and repeated translations.
  const onDrag = useCallback((_event: MouseEvent | TouchEvent | PointerEvent, info: PanInfo) => {
    if (left === undefined || right === undefined || top === undefined || bottom === undefined) return;
    const sample = fittedDragSample.current;
    if (!dragInProgress.current || !sample) return;
    const el = ref.current;
    const zoom = el ? drawnZoom(el) : 1;
    const anchor = measureAnchor();
    if (sample.offsetX !== info.offset.x || sample.offsetY !== info.offset.y) {
      sample.offsetX = info.offset.x;
      sample.offsetY = info.offset.y;
      // Bounds are in own pixels; the sample's origin and the pointer offset are screen pixels.
      sample.screenX = anchor.x + Math.max(left, Math.min(right, (sample.originX + info.offset.x - anchor.x) / zoom)) * zoom;
      sample.screenY = anchor.y + Math.max(top, Math.min(bottom, (sample.originY + info.offset.y - anchor.y) / zoom)) * zoom;
    }
    // Tighter bounds alone cannot move a stationary hold; release owns its fit.
    x.set((sample.screenX - anchor.x) / zoom);
    y.set((sample.screenY - anchor.y) / zoom);
  }, [x, y, measureAnchor, left, right, top, bottom]);

  const onDragEnd = useCallback(() => {
    const sample = fittedDragSample.current;
    const anchor = sample ? measureAnchor() : null;
    const zoom = ref.current ? drawnZoom(ref.current) : 1;
    let dx = Math.round(sample && anchor ? (sample.screenX - anchor.x) / zoom : x.get());
    let dy = Math.round(sample && anchor ? (sample.screenY - anchor.y) / zoom : y.get());
    // Magnetic snap is a candidate offset, not an exemption from current bounds.
    if (Math.abs(dx) <= SNAP_HOME_PX && Math.abs(dy) <= SNAP_HOME_PX) {
      dx = 0;
      dy = 0;
    }
    if (left !== undefined && right !== undefined && top !== undefined && bottom !== undefined) {
      dx = Math.max(left, Math.min(right, dx));
      dy = Math.max(top, Math.min(bottom, dy));
      // Framer starts a release animation even with momentum disabled. Do not
      // let it restore the pre-fit position after this drop takes ownership.
      x.stop();
      y.stop();
    } else {
      const fit = (measuresOwn ? measureOwn() : undefined)
        ?? { left: limitLeft ?? -Infinity, right: limitRight ?? Infinity, top: limitTop ?? -Infinity, bottom: limitBottom ?? Infinity };
      // A drop past a limit lands at it; Framer's release animation must not restore the drop.
      const fittedX = Math.max(fit.left, Math.min(fit.right, dx));
      if (fittedX !== dx) {
        x.stop();
        dx = fittedX;
      }
      const fittedY = Math.max(fit.top, Math.min(fit.bottom, dy));
      if (fittedY !== dy) {
        y.stop();
        dy = fittedY;
      }
    }
    x.set(dx);
    y.set(dy);
    persist({ dx, dy });
    dragInProgress.current = false;
    fittedDragSample.current = null;
    setDragging(false);
  }, [persist, x, y, measureAnchor, left, right, top, bottom, limitLeft, limitRight, limitTop, limitBottom, measuresOwn, measureOwn]);

  // In edit mode, a functional control (rail button, pile, stack/log) is
  // drag-only — swallow the click so a reposition tap can't also fire its action.
  const onClickCapture = useCallback((e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
  }, []);

  return {
    ref,
    // `scale` composes with the drag translate; only emitted when non-default so
    // an unscaled widget's transform is untouched. transform-origin is set at the
    // call site (each widget anchors its scale to its docked corner).
    style: scale !== 1 ? { x, y, scale } : { x, y },
    drag: flexEditMode,
    dragMomentum: false,
    dragElastic: 0,
    onDragStart,
    onDrag: offsetBounds ? onDrag : undefined,
    onDragEnd,
    onClickCapture: flexEditMode ? onClickCapture : undefined,
    dragging,
    x,
    y,
    scale,
  };
}

/** Re-export for call sites that wire `onDragEnd`-style handlers themselves. */
export type { PanInfo };
