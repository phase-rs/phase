import { useLayoutEffect, useState } from "react";

import { layoutStyleKey } from "./layoutStyleKey.ts";
import type { WidgetOffsetBounds } from "./useDraggableWidget.ts";

/** Board-column inline declarations that move the column with the bar or feed the corner zoom, never
 *  the bar's own home: adding, changing or clearing one alone must not measure the bar again. */
const IGNORED_LAYOUT_STYLE = ["transform", "translate", "rotate", "scale", "--corner-grow-cap"] as const;

/**
 * Where the docked bar may stand: a drag lands, and a saved offset is shown, with the whole bar inside the

 * board column (which ends at the docked game log and clips what leaves it) and the viewport, so no control of it (life total, step tiles, mode buttons, mana) can be parked past a screen edge.
 * The limits are measured from the bar's place with no drag (its painted box less the drag's translation) and
 * follow its size, its home position and the column's available space.
 */
export function usePlayerHudBounds(enabled: boolean): WidgetOffsetBounds | undefined {
  const [bounds, setBounds] = useState<WidgetOffsetBounds | undefined>();
  useLayoutEffect(() => {
    if (!enabled) return;
    const root = document.documentElement;
    let widget: HTMLElement | null = null;
    let slot: HTMLElement | null = null;
    let column: HTMLElement | null = null;
    let frame = 0;
    const schedule = () => { frame ||= requestAnimationFrame(measure); };
    const sizes = new ResizeObserver(schedule);
    // A board-column translation moves the column and bar together. We measure both boxes in the same frame,
    // so the bar's home relative to the column stays put. --corner-grow-cap feeds --corner-zoom for the rail,
    // the attack-target overlay, its restore tab and the dialog height cap. It does not size the bar or its home.
    // If the rail affects the bar's home, we observe changes to --band-centre-shift or to a non-ignored style
    // declaration or class on the slot or an ancestor through the column.
    // Only the board column's style is filtered, by its parsed declarations (see layoutStyleKey): a transform,
    // translate, rotate, scale or --corner-grow-cap on it moves the bar with the column, while the same
    // declaration on the slot or on any other ancestor moves the bar against the column and must still count.
    const layoutValue = (node: EventTarget | null, name: string, value: string | null) =>
      name === "style" && node === column
        ? layoutStyleKey(value, IGNORED_LAYOUT_STYLE)
        : value ?? "";
    const layout = new MutationObserver((records) => {
      if (records.some((record) => record.attributeName &&
        layoutValue(record.target, record.attributeName, (record.target as HTMLElement).getAttribute(record.attributeName)) !==
          layoutValue(record.target, record.attributeName, record.oldValue))) schedule();
    });
    const mounts = new MutationObserver(schedule);
    const onSlotTransition = (event: TransitionEvent) => {
      if (event.target === slot && event.propertyName === "translate") schedule();
    };
    const measure = () => {
      frame = 0;
      // The bar can mount after this effect first runs.
      if (!widget) {
        widget = document.querySelector<HTMLElement>("[data-player-bar-slot] [data-flex-zone='playerHud']");
        if (!widget) { mounts.observe(root, { childList: true, subtree: true }); return; }
        mounts.disconnect();
        slot = widget.closest<HTMLElement>("[data-player-bar-slot]");
        column = widget.closest<HTMLElement>("[data-game-board-column]");
        sizes.observe(widget);
        // An ancestor's padding or positioning can move the home without resizing the bar.
        // Observe only its layout path. Card and widget transforms live below the slot.
        for (let node = slot; node && node !== root; node = node.parentElement) {
          sizes.observe(node);
          layout.observe(node, { attributes: true, attributeOldValue: true, attributeFilter: ["style", "class"] });
          if (node === column) break;
        }
      }
      const box = widget.getBoundingClientRect();
      if (!box.width || !box.height) return;
      const { transform } = getComputedStyle(widget);
      const moved = new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
      const anchorLeft = box.left - moved.e;
      const anchorTop = box.top - moved.f;
      // The docked place itself is always allowed; a bar wider than the screen cannot do better than its own width.
      // The board column paints clipped: a bar dragged past the docked log's edge would be cut, not just off-centre.
      const area = column?.getBoundingClientRect();
      const areaLeft = Math.max(0, area?.left ?? 0);
      const areaRight = Math.min(window.innerWidth, area?.right ?? window.innerWidth);
      const areaTop = Math.max(0, area?.top ?? 0);
      const areaBottom = Math.min(window.innerHeight, area?.bottom ?? window.innerHeight);
      const left = Math.min(0, Math.round(areaLeft - anchorLeft));
      const right = Math.max(0, Math.round(areaRight - box.width - anchorLeft));
      const top = Math.min(0, Math.round(areaTop - anchorTop));
      const bottom = Math.max(0, Math.round(areaBottom - box.height - anchorTop));
      setBounds((prev) => (prev && prev.left === left && prev.right === right && prev.top === top && prev.bottom === bottom
        ? prev : { left, right, top, bottom }));
    };
    let bandShift = root.style.getPropertyValue("--band-centre-shift");
    const bandMoves = new MutationObserver(() => {
      const nextShift = root.style.getPropertyValue("--band-centre-shift");
      if (nextShift === bandShift) return;
      bandShift = nextShift;
      // With reduced motion the home is already in place on the next frame.
      schedule();
    });
    bandMoves.observe(root, { attributes: true, attributeFilter: ["style"] });
    root.addEventListener("transitionend", onSlotTransition);
    root.addEventListener("transitioncancel", onSlotTransition);
    sizes.observe(root);
    measure();
    return () => {
      sizes.disconnect();
      layout.disconnect();
      mounts.disconnect();
      bandMoves.disconnect();
      root.removeEventListener("transitionend", onSlotTransition);
      root.removeEventListener("transitioncancel", onSlotTransition);
      cancelAnimationFrame(frame);
    };
  }, [enabled]);
  return enabled ? bounds : undefined;
}
