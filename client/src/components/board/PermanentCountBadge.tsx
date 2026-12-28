import type { CSSProperties } from "react";
import type { BattlefieldCardDisplay } from "../../stores/preferencesStore.ts";
import { permanentKeywordBadgeSize } from "./tapGeometry.ts";
import { KEEP_SCALED_TAP_SIZE } from "./useFitSeatZoom.ts";

export interface PermanentCount {
  kind: "fan" | "collapse" | "pile" | "row-total";
  value: number | "∞";
  action?: { run: () => void; label?: string };
  highlight?: "blockers";
}

export function permanentCountSlotStyle(display: BattlefieldCardDisplay, angle: number, tiltInset: string | undefined, count: PermanentCount["value"]): CSSProperties {
  const face = display === "art_crop" ? "--art-crop" : "--card";
  return {
    "--permanent-count-card-inset": tiltInset,
    "--permanent-count-face-w": `var(${face}-w)`,
    "--permanent-count-face-h": `var(${face}-h)`,
    "--count-keyword-size": display === "full_card" ? permanentKeywordBadgeSize(display, "var(--permanent-count-face-w)") : undefined,
    "--permanent-count-digits": String(count).length,
    "--permanent-count-tilt": `${angle}deg`,
  } as CSSProperties;
}

export function PermanentCountBadge({ kind, value, action, highlight }: PermanentCount) {
  // Every card has been seen leaving: there is nothing left to count. The card keeps its slot, so that it isn't mounted anew.
  if (value === 0) return null;
  const text = value === "∞" ? value : `×${value}`;
  const paint = <span className="permanent-badge-text">{text}</span>;
  const props = {
    "data-permanent-count": kind,
    "data-board-surface": "",
    className: `permanent-count-badge permanent-count-${kind} game-scaled-chrome absolute z-[81] flex items-center justify-center rounded-md bg-gradient-to-b from-[#26304f] to-[#0a0f20] font-bold tabular-nums leading-snug text-[#f6c453] shadow-[0_0_0_var(--permanent-count-ring)_#f6c453] ${highlight === "blockers" ? "ring-2 ring-inset ring-sky-400" : ""}`,
    style: KEEP_SCALED_TAP_SIZE,
  };
  if (!action) return <span {...props}>{paint}</span>;
  return (
    <button {...props} type="button" aria-label={action.label} title={action.label}
      aria-hidden={action.label === undefined ? true : undefined}
      tabIndex={action.label === undefined ? -1 : undefined}
      onPointerDown={(event) => event.stopPropagation()}
      onClick={(event) => { event.stopPropagation(); action.run(); }}>
      {paint}
    </button>
  );
}
