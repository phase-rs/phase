import { useLayoutEffect, useState } from "react";

import type { WidgetOffsetBounds } from "./useDraggableWidget.ts";

/**
 * Where the docked bar may stand: a drag lands, and a saved offset is shown, with the whole bar inside the

 * board column (which ends at the docked game log and clips what leaves it) and the viewport, so no control of it (life total, step tiles, mode buttons, mana) can be parked past a screen edge.
 * The limits are measured from the bar's place with no drag (its painted box less the drag's translation) and
 * follow its size and the column's. Only the docked bar uses this: the other HUD widgets keep main's limits.
 */
export function usePlayerHudBounds(enabled: boolean): WidgetOffsetBounds | undefined {
  const [bounds, setBounds] = useState<WidgetOffsetBounds | undefined>();
  useLayoutEffect(() => {
    if (!enabled) return;
    let widget: HTMLElement | null = null;
    let observed: HTMLElement | null = null;
    let frame = 0;
    const observer = new ResizeObserver(() => { frame ||= requestAnimationFrame(measure); });
    const measure = () => {
      frame = 0;
      // The widget mounts with the bar, which can come after this hook first runs: look again next frame.
      if (!widget) {
        widget = document.querySelector<HTMLElement>("[data-flex-zone='playerHud']");
        if (!widget) { frame = requestAnimationFrame(measure); return; }
        observer.observe(widget);
      }
      const box = widget.getBoundingClientRect();
      if (!box.width || !box.height) return;
      const { transform } = getComputedStyle(widget);
      const moved = new DOMMatrixReadOnly(transform === "none" ? undefined : transform);
      const anchorLeft = box.left - moved.e;
      const anchorTop = box.top - moved.f;
      // The docked place itself is always allowed; a bar wider than the screen cannot do better than its own width.
      // The board column paints clipped: a bar dragged past the docked log's edge would be cut, not just off-centre.
      const column = widget.closest<HTMLElement>("[data-game-board-column]");
      if (column && column !== observed) { observer.observe(column); observed = column; }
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
    const schedule = () => { frame ||= requestAnimationFrame(measure); };
    observer.observe(document.documentElement);
    window.addEventListener("resize", schedule);
    // The band centring moves the bar's home without resizing anything an observer sees: measure as a drag begins too.
    const onPointerDown = () => { if (widget) measure(); };
    document.addEventListener("pointerdown", onPointerDown, true);
    measure();
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", schedule);
      document.removeEventListener("pointerdown", onPointerDown, true);
      cancelAnimationFrame(frame);
    };
  }, [enabled]);
  return enabled ? bounds : undefined;
}
