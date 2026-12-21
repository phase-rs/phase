import { useLayoutEffect, useState } from "react";

import type { WidgetOffsetBounds } from "./useDraggableWidget.ts";

/**
 * Where the docked bar may stand: a drag lands, and a saved offset is shown, with the whole bar inside the

 * board column (which ends at the docked game log and clips what leaves it) and the viewport, so no control of it (life total, step tiles, mode buttons, mana) can be parked past a screen edge.
 * The limits are measured from the bar's place with no drag (its painted box less the drag's translation) and
 * follow its size, the column's size and the home's band-centre shift.
 */
export function usePlayerHudBounds(enabled: boolean): WidgetOffsetBounds | undefined {
  const [bounds, setBounds] = useState<WidgetOffsetBounds | undefined>();
  useLayoutEffect(() => {
    if (!enabled) return;
    const root = document.documentElement;
    let widget: HTMLElement | null = null;
    let observed: HTMLElement | null = null;
    let frame = 0;
    const schedule = () => { frame ||= requestAnimationFrame(measure); };
    const observer = new ResizeObserver(schedule);
    const mounts = new MutationObserver(schedule);
    const measure = () => {
      frame = 0;
      // The bar can mount after this effect first runs.
      if (!widget) {
        widget = document.querySelector<HTMLElement>("[data-player-bar-slot] [data-flex-zone='playerHud']");
        if (!widget) { mounts.observe(root, { childList: true, subtree: true }); return; }
        mounts.disconnect();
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
    let bandShift = root.style.getPropertyValue("--band-centre-shift");
    const bandMoves = new MutationObserver(() => {
      const nextShift = root.style.getPropertyValue("--band-centre-shift");
      if (nextShift === bandShift) return;
      bandShift = nextShift;
      // With reduced motion the home is already in place on the next frame.
      schedule();
    });
    bandMoves.observe(root, { attributes: true, attributeFilter: ["style"] });
    const onBandTransition = (event: TransitionEvent) => {
      if (event.propertyName === "translate" && event.target === widget?.closest("[data-player-bar-slot]")) schedule();
    };
    root.addEventListener("transitionend", onBandTransition);
    root.addEventListener("transitioncancel", onBandTransition);
    observer.observe(root);
    window.addEventListener("resize", schedule);
    // A new drag can start while the home is still moving. Read its current painted anchor.
    const onPointerDown = () => {
      if (!widget) return;
      cancelAnimationFrame(frame);
      measure();
    };
    document.addEventListener("pointerdown", onPointerDown, true);
    measure();
    return () => {
      observer.disconnect();
      mounts.disconnect();
      bandMoves.disconnect();
      root.removeEventListener("transitionend", onBandTransition);
      root.removeEventListener("transitioncancel", onBandTransition);
      window.removeEventListener("resize", schedule);
      document.removeEventListener("pointerdown", onPointerDown, true);
      cancelAnimationFrame(frame);
    };
  }, [enabled]);
  return enabled ? bounds : undefined;
}
