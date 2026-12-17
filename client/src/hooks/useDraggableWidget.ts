import { useCallback, useLayoutEffect, useRef, useState } from "react";
import { type MotionStyle, type MotionValue, type PanInfo, useMotionValue } from "framer-motion";

import { useUiStore } from "../stores/uiStore.ts";
import {
  usePreferencesStore,
  type FlexTableSize,
  type FlexWidgetKey,
  type WidgetOffset,
} from "../stores/preferencesStore.ts";

import { stackFootprint } from "../components/stack/stackLayout.ts";
import { resetPlateAdjustment } from "./railPlateSpot.ts";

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

/** The focused desktop opponent can use the board's extended header clip.
 * The local HUD remains inside the battlefield. Other free widgets
 * share the safe game column (not the log). An overflowing grid is scrollable:
 * fit to its full extent rather than pinning a widget to the current scroll. */
const PLACEMENT_AREA = '[data-flex-zone="battlefield"], [data-widget-viewport]';
const SIDE_CONTROLS = "[data-player-hud-side-controls][data-placement='side']";

function placementArea(el: HTMLElement) {
  if (el.dataset.flexZone === "opponentHud") {
    const clip = el.closest("[data-battlefield-clip]");
    if (clip) return clip;
  }
  return el.closest(PLACEMENT_AREA);
}

function placementBounds(el: HTMLElement, savedY?: number): WidgetOffsetBounds {
  const area = placementArea(el)?.getBoundingClientRect();
  const widget = el.getBoundingClientRect();
  // Undo is absolutely positioned beyond the HUD's own border. Include
  // its column in the drag bounds only while it lives beside the plate.
  const side = el.querySelector(SIDE_CONTROLS)?.getBoundingClientRect();
  const box = side?.width && side.height ? DOMRect.fromRect({
    x: Math.min(widget.left, side.left),
    y: Math.min(widget.top, side.top),
    width: Math.max(widget.right, side.right) - Math.min(widget.left, side.left),
    height: Math.max(widget.bottom, side.bottom) - Math.min(widget.top, side.top),
  }) : widget;
  const transform = getComputedStyle(el).transform;
  const matrix = transform === "none" ? null : new DOMMatrixReadOnly(transform);
  // The painted box already includes scale and transform-origin. Strip only
  // the rendered translation, converting screen distances to seat CSS pixels.
  const zoom = el.currentCSSZoom || 1;
  const left = (matrix?.e ?? 0) + ((area?.left ?? 0) - box.left) / zoom;
  const top = (matrix?.f ?? 0) + ((area?.top ?? 0) - box.top) / zoom;
  const right = left + Math.max(0, (area?.width ?? window.innerWidth) - box.width) / zoom;
  const bottom = top + Math.max(0, (area?.height ?? window.innerHeight) - box.height) / zoom;
  const bounds = { left, right, top, bottom };
  // The desktop bar is outside the battlefield, so allocating a stack
  // column alone cannot move it clear. Fit only its displayed position,
  // leaving both pointer travel and the saved offset independent of the stack.
  if (savedY !== undefined && el.closest("[data-player-bar-slot]")) {
    const dock = el.closest("[data-board-grid]")?.querySelector<HTMLElement>("[data-reserved-stack-side]");
    const stack = dock?.querySelector('[data-flex-zone="stackPanel"]');
    const panel = stack && stackFootprint(stack);
    const y = box.top + (Math.max(top, Math.min(bottom, savedY)) - (matrix?.f ?? 0)) * zoom;
    if (dock && panel?.width && panel.height && y < panel.bottom && y + box.height > panel.top) {
      // Round toward the free space so a serialized transform never
      // leaves the HUD fractionally inside the panel.
      const x = matrix?.e ?? 0;
      if (dock.dataset.reservedStackSide === "right") {
        bounds.right = Math.max(left, Math.min(right, Math.floor(x + (panel.left - box.right) / zoom)));
      } else {
        bounds.left = Math.min(right, Math.max(left, Math.ceil(x + (panel.right - box.left) / zoom)));
      }
    }
  }
  return bounds;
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
  // The stack compensates a moving dock while held. Other widgets follow
  // their current placement area, including the rail's reversed scrollport.
  const stack = target.kind === "widget" && target.key === "stackPanel";
  const boundsRef = useRef<WidgetOffsetBounds | undefined>(offsetBounds);
  const fit = useCallback((dx: number, dy: number) => {
    const bounds = boundsRef.current;
    x.set(bounds ? Math.max(bounds.left, Math.min(bounds.right, dx)) : dx);
    y.set(bounds ? Math.max(bounds.top, Math.min(bounds.bottom, dy)) : dy);
  }, [x, y]);
  const measureAnchor = useCallback(() => {
    const el = ref.current;
    if (!el) return { x: 0, y: 0 };
    const rect = el.getBoundingClientRect();
    const transform = getComputedStyle(el).transform;
    const matrix = new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
    // Subtract the DOM's rendered translation, not motion values that Framer
    // may already have advanced. The remainder includes dock/board/scale shifts.
    return { x: rect.left - matrix.e, y: rect.top - matrix.f };
  }, []);

  const refit = useCallback(() => {
    const el = ref.current;
    const held = dragInProgress.current;
    const sample = fittedDragSample.current;
    if (held && sample) {
      const anchor = measureAnchor();
      x.set(sample.screenX - anchor.x);
      y.set(sample.screenY - anchor.y);
      return;
    }
    const customized = offset?.dx || offset?.dy || offset?.manualHome;
    boundsRef.current = offsetBounds ?? (el && (held || customized) ? placementBounds(el, held ? undefined : offset?.dy) : undefined);
    if (held) fit(x.get(), y.get());
    else fit(offset?.dx ?? 0, offset?.dy ?? 0);
  }, [offsetBounds, offset, fit, measureAnchor, x, y]);

  // A new grid track or edit toolbar can move the anchor without resizing
  // either box. Reapply saved intent, never persist a temporary reflow fit.
  useLayoutEffect(() => {
    if (ref.current?.dataset.flexZone === "playerHud") {
      ref.current.toggleAttribute("data-hud-placed", !!(offset?.dx || offset?.dy || offset?.manualHome));
    }
    boundsRef.current = offsetBounds;
    refit();
  });
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el || offsetBounds || (!dragging && !offset?.dx && !offset?.dy && !offset?.manualHome)) return;
    const observer = new ResizeObserver(refit);
    observer.observe(el);
    let side: Element | null = null;
    const followSideControls = () => {
      const next = el.querySelector(SIDE_CONTROLS);
      if (next === side) return;
      if (side) observer.unobserve(side);
      side = next;
      if (side) observer.observe(side);
      refit();
    };
    const moved = el.dataset.flexZone === "playerHud" ? new MutationObserver(followSideControls) : null;
    if (moved) {
      moved.observe(el, { childList: true, subtree: true, attributes: true, attributeFilter: ["data-placement"] });
      followSideControls();
    }
    const area = placementArea(el);
    if (area) observer.observe(area);
    if (el.parentElement) observer.observe(el.parentElement);
    // Transform scale changes painted size without a ResizeObserver entry.
    const frame = requestAnimationFrame(refit);
    return () => {
      cancelAnimationFrame(frame);
      moved?.disconnect();
      observer.disconnect();
    };
  }, [dragging, offset, offsetBounds, refit, scale]);

  // Framer renders its raw pointer sample before onDrag. Project it before
  // paint using the current limits, not constraints cached at pointerdown.
  useLayoutEffect(() => {
    if (!dragging || stack) return;
    const stopX = x.on("change", (value) => {
      const b = boundsRef.current;
      if (b && (value < b.left || value > b.right)) x.set(Math.max(b.left, Math.min(b.right, value)));
    });
    const stopY = y.on("change", (value) => {
      const b = boundsRef.current;
      if (b && (value < b.top || value > b.bottom)) y.set(Math.max(b.top, Math.min(b.bottom, value)));
    });
    return () => { stopX(); stopY(); };
  }, [dragging, stack, x, y]);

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
    const anchor = stack && offsetBounds ? measureAnchor() : null;
    fittedDragSample.current = anchor ? {
      offsetX: 0, offsetY: 0,
      // Framer queues onDragStart after its first raw origin + offset write.
      originX: anchor.x + x.get() - info.offset.x,
      originY: anchor.y + y.get() - info.offset.y,
      screenX: anchor.x + x.get(), screenY: anchor.y + y.get(),
    } : null;
    if (!anchor) refit();
    setDragging(true);
  }, [stack, offsetBounds, refit, measureAnchor, x, y]);

  // Framer writes origin + pointer offset on every frame, including stationary
  // samples. Our origin and fitted sample are screen-space positions, so a CSS
  // anchor shift must be removed from both fresh and repeated translations.
  const onDrag = useCallback((_event: MouseEvent | TouchEvent | PointerEvent, info: PanInfo) => {
    const sample = fittedDragSample.current;
    const bounds = boundsRef.current;
    if (!dragInProgress.current || !sample || !bounds) return;
    const { left, right, top, bottom } = bounds;
    const anchor = measureAnchor();
    if (sample.offsetX !== info.offset.x || sample.offsetY !== info.offset.y) {
      sample.offsetX = info.offset.x;
      sample.offsetY = info.offset.y;
      sample.screenX = anchor.x + Math.max(left, Math.min(right, sample.originX + info.offset.x - anchor.x));
      sample.screenY = anchor.y + Math.max(top, Math.min(bottom, sample.originY + info.offset.y - anchor.y));
    }
    // Tighter bounds alone cannot move a stationary hold; release owns its fit.
    x.set(sample.screenX - anchor.x);
    y.set(sample.screenY - anchor.y);
  }, [x, y, measureAnchor]);

  const onDragEnd = useCallback(() => {
    const sample = fittedDragSample.current;
    const anchor = sample ? measureAnchor() : null;
    let dx = Math.round(sample && anchor ? sample.screenX - anchor.x : x.get());
    let dy = Math.round(sample && anchor ? sample.screenY - anchor.y : y.get());
    // The guide is drawn at the automatically cleared home. Decide snap
    // there before converting a custom drop to the unadjusted anchor.
    const widget = ref.current;
    const plate = widget?.closest<HTMLElement>("[data-player-hud-anchor]");
    const snap = Math.abs(dx) <= SNAP_HOME_PX && Math.abs(dy) <= SNAP_HOME_PX;
    if (snap) {
      dx = 0;
      dy = 0;
    } else if (widget && plate && widget.dataset.flexZone === "playerHud") {
      const held = widget.getBoundingClientRect();
      resetPlateAdjustment(plate);
      const home = widget.getBoundingClientRect();
      const zoom = widget.currentCSSZoom || 1;
      dx += Math.round((held.left - home.left) / zoom);
      dy += Math.round((held.top - home.top) / zoom);
    }
    // Framer starts a release animation even with momentum disabled. Do not
    // let it restore the pre-fit position after this drop takes ownership.
    x.stop();
    y.stop();
    if (!offsetBounds && ref.current) boundsRef.current = placementBounds(ref.current);
    fit(dx, dy);
    const next: WidgetOffset = { dx: x.get(), dy: y.get() };
    if (!snap && plate && !next.dx && !next.dy) next.manualHome = true;
    persist(next);
    dragInProgress.current = false;
    fittedDragSample.current = null;
    setDragging(false);
  }, [persist, x, y, measureAnchor, offsetBounds, fit]);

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
    onDrag: stack ? onDrag : undefined,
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
