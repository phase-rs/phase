import { useLayoutEffect, useState } from "react";

import type { WidgetOffsetBounds } from "./useDraggableWidget.ts";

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
    // While cards animate, the board column is nudged by transforms (which move the bar with it) and re-publishes
    // --corner-grow-cap every few frames (it sizes the rail, whose effect on the band arrives through the band's
    // shift). Only a change of the other style values (or the class) can move the bar's home against the column.
    const layoutValue = (name: string, value: string | null) =>
      name === "style" ? (value ?? "").replace(/(^|;)\s*(transform|translate|rotate|scale|--corner-grow-cap)\s*:[^;]*/g, "$1") : value ?? "";
    const layout = new MutationObserver((records) => {
      if (records.some((record) => record.attributeName &&
        layoutValue(record.attributeName, (record.target as HTMLElement).getAttribute(record.attributeName)) !==
          layoutValue(record.attributeName, record.oldValue))) schedule();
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
