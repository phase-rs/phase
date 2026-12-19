// Scratch mock-up only (never pushed): lets the slim bar's life cluster and mode chips
// live in a host outside the bar, so the strip mock-ups can seat them under the piles / rail.
import { useLayoutEffect, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";

type Slot = "life" | "modes";

function wants(slot: Slot): boolean {
  const mode = document.documentElement.dataset.strip;
  return mode === "3" || (mode === "2" && slot === "life");
}

export function StripDock({ slot, seatColor, children }: { slot: Slot; seatColor?: string | null; children: ReactNode }) {
  const active = wants(slot);
  const [host, setHost] = useState<HTMLElement | null>(null);
  useLayoutEffect(() => {
    if (!active) return;
    const el = document.querySelector<HTMLElement>(`[data-strip-dock="${slot}"]`);
    if (!el) return;
    el.style.setProperty("--turn", seatColor ?? "#2dd4bf");
    setHost(el);
  }, [active, slot, seatColor]);
  return active && host ? createPortal(children, host) : <>{children}</>;
}
