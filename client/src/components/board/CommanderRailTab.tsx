import { useLayoutEffect, useRef, useState } from "react";

/** Room kept around the commander inside its outline. */
const PAD_PX = 8;
/** Board kept clear of the outline where the row has the room. */
const GAP_PX = 16;

interface TabBox { left: number; top: number; width: number; height: number; seamTop: number }

/**
 * One outline from the commander in the rail's home down to the buttons' panel, so the
 * commander reads as part of the button column rather than one more board card (Howard,
 * 2026-12-18). It hugs the commander (its own width plus padding) and joins the panel's
 * top edge; it never widens the rail, so the board keeps the same room as without it.
 * Rendered as the first child of the rail widget; it measures in that widget's own
 * coordinates, so a rail that is dragged or enlarged carries it along.
 */
export function CommanderRailTab() {
  const ref = useRef<HTMLDivElement>(null);
  const [box, setBox] = useState<TabBox | null>(null);
  useLayoutEffect(() => {
    const widget = ref.current?.parentElement;
    if (!widget) return;
    let frame = 0;
    const measure = () => {
      frame = 0;
      const dock = widget.querySelector<HTMLElement>("[data-commander-home] [data-command-dock]");
      const panel = widget.querySelector<HTMLElement>(".corner-action-panel");
      const w = widget.getBoundingClientRect();
      const scale = widget.offsetWidth ? w.width / widget.offsetWidth : 1;
      const d = dock?.getBoundingClientRect();
      const p = panel?.getBoundingClientRect();
      if (!d || !p || !d.width || !p.width || !scale) {
        setBox((prev) => (prev ? null : prev));
        return;
      }
      // A board card level with the outline keeps a 16px gap to it. The board keeps only the rail's
      // own 8px from the commander (useRailFootprintReserve), and cards never shrink for the
      // outline, so where a card comes closer the padding narrows instead, down to none.
      const nearest = Math.max(-Infinity, ...Array.from(
        document.querySelectorAll("[data-rail-yield] :is([data-permanent-card], [data-zone-summary], [data-board-surface])"),
        (card) => card.getBoundingClientRect(),
      ).filter((r) => r.width && r.height && r.right <= d.left && r.bottom > d.top - PAD_PX && r.top < p.top).map((r) => r.right));
      // The gap is 16 screen pixels, so it comes off before the distance turns into rail units.
      const pad = Math.max(0, Math.min(PAD_PX, (d.left - nearest - GAP_PX) / scale));
      const left = (d.left - w.left) / scale - pad;
      const right = (p.right - w.left) / scale;
      // Nor does it reach into an opponent's half above it (short screens): its top padding
      // narrows to where that half ends.
      const floor = Math.max(-Infinity, ...Array.from(document.querySelectorAll("[data-play-surface]"),
        (surface) => surface.getBoundingClientRect(),
      ).filter((r) => r.height && r.bottom <= d.top + 0.5 && r.left < p.right && r.right > d.left - pad).map((r) => r.bottom));
      const padTop = Math.max(0, Math.min(PAD_PX, (d.top - floor) / scale));
      const top = (d.top - w.top) / scale - padTop;
      const seamTop = (p.top - w.top) / scale;
      const next = { left, top, width: right - left, height: seamTop - top + 1, seamTop };
      setBox((prev) => (prev && Object.keys(next).every((k) =>
        Math.abs(prev[k as keyof TabBox] - next[k as keyof TabBox]) < 0.5) ? prev : next));
    };
    const schedule = () => { frame ||= requestAnimationFrame(measure); };
    const resized = new ResizeObserver(schedule);
    resized.observe(widget);
    const observeParts = () => {
      for (const part of widget.querySelectorAll("[data-commander-home], .corner-action-panel")) resized.observe(part);
      // The board rows beside it decide how much padding the outline has room for.
      for (const row of document.querySelectorAll("[data-rail-yield]")) resized.observe(row);
      schedule();
    };
    const changed = new MutationObserver(observeParts);
    changed.observe(widget, { childList: true, subtree: true });
    // A card can move without resizing anything: the layout editor moves and realigns columns
    // (a flex zone's style or class), and the middle row's columns change places. The rail
    // spacing (useRailFootprintReserve) listens to the same signals.
    const moved = new MutationObserver((records) => {
      if (records.some((record) => record.type === "attributes"
        ? (record.target as Element).matches("[data-flex-zone]")
        : (record.target as Element).matches("[data-debug-label='Middle Row']"))) schedule();
    });
    const board = document.querySelector("[data-rail-yield]")?.closest("[data-game-board-column]") ?? document.body;
    moved.observe(board, { childList: true, subtree: true, attributes: true, attributeFilter: ["class", "style"] });
    observeParts();
    return () => {
      resized.disconnect();
      changed.disconnect();
      moved.disconnect();
      cancelAnimationFrame(frame);
    };
  }, []);
  return (
    <div ref={ref} aria-hidden data-commander-rail-tab="" className="contents">
      {box && (
        <>
          <div
            className="commander-rail-tab"
            style={{ left: box.left, top: box.top, width: box.width, height: box.height }}
          />
          {/* Hides the panel's top border where the outline runs on into it. */}
          <div
            className="commander-rail-tab-seam"
            style={{ left: box.left + 1, top: box.seamTop - 1, width: box.width - 2 }}
          />
        </>
      )}
    </div>
  );
}
