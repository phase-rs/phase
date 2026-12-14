import { useLayoutEffect, useState } from "react";

/**
 * Whether the opponent seat strip can give up the width of the dock under the piles. Its tabs stop
 * shrinking at their minimum width and then spill under whatever the strip gave way to, so where
 * they cannot fit beside the dock, the dock stays in the opponent's row.
 *
 * The strip's minimum is read from the strip itself (its min-content width, zoom included). The
 * dock's width is only known while it is drawn, so `noteDockWidth` keeps it for as long as the strip,
 * the room and `key` stay the same: the answer does not flip back once the dock is undrawn. Call it
 * with the measured width on every render. Without a seat strip (1v1, split) there is always room.
 */
export function useStripRoom(key: string): { fits: boolean; noteDockWidth: (width: number) => void } {
  const [strip, setStrip] = useState({ need: 0, room: 0 });
  const [dock, setDock] = useState({ at: "", width: 0 });

  useLayoutEffect(() => {
    const zone = document.querySelector<HTMLElement>('[data-flex-zone="opponentHud"]');
    const row = zone?.querySelector<HTMLElement>("[data-opponent-strip]");
    const read = () => {
      let need = 0;
      let room = 0;
      if (zone && row) {
        const width = row.style.width;
        row.style.width = "min-content";
        need = Math.ceil(row.getBoundingClientRect().width);
        row.style.width = width;
        room = Math.floor(zone.getBoundingClientRect().width);
      }
      setStrip((prev) => (prev.need === need && prev.room === room ? prev : { need, room }));
    };
    read();
    if (!zone || typeof ResizeObserver === "undefined") return;
    const resize = new ResizeObserver(read);
    resize.observe(zone);
    return () => resize.disconnect();
  }, [key]);

  const at = `${key}:${strip.need}:${strip.room}`;
  const noteDockWidth = (width: number) => {
    if (width > 0 && (dock.at !== at || dock.width !== width)) setDock({ at, width });
  };
  // 8px is the gap the strip keeps beside the dock (`GameBoard`).
  const fits = strip.need === 0 || dock.at !== at || strip.need + dock.width + 8 <= strip.room;
  return { fits, noteDockWidth };
}
