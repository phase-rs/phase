import type { ParseKeys } from "i18next";
import { useState } from "react";
import { useTranslation } from "react-i18next";

import type { Phase, PhaseStopScope } from "../../adapter/types";
import { useSeatColor } from "../../hooks/useSeatColor.ts";
import { useStateDisplay } from "../../hooks/useStateDisplay.ts";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { DialogShell } from "../modal/DialogShell.tsx";
import { PhaseIconFor } from "./phaseIcons.tsx";
import {
  PHASE_KEY,
  PHASE_TILE_ORDER,
  SCOPE_DOT_CLASS,
  usePhaseStopCycle,
} from "./PhaseStopBar.tsx";

const SCOPE_SHORT_KEY = {
  AllTurns: "phaseStop.scopeShortAllTurns",
  OwnTurn: "phaseStop.scopeShortOwnTurn",
  OpponentsTurns: "phaseStop.scopeShortOpponentsTurns",
} as const satisfies Record<PhaseStopScope, ParseKeys<"game">>;

// Same hue axis as SCOPE_DOT_CLASS in PhaseStopBar.tsx (keep in sync): amber =
// all turns, emerald = own turns, rose = opponents' turns. Full class strings
// because Tailwind only sees statically analyzable names. The pill always
// carries its text label, so color reinforces the scope rather than encoding
// it alone.
const SCOPE_PILL_CLASS: Record<PhaseStopScope, string> = {
  AllTurns: "border-amber-400/40 bg-amber-400/10 text-amber-300",
  OwnTurn: "border-emerald-400/40 bg-emerald-400/10 text-emerald-300",
  OpponentsTurns: "border-rose-400/40 bg-rose-400/10 text-rose-300",
};

/**
 * Compact persistent phase display for mobile, where the desktop PhaseDot
 * strips are hidden (their 24px stop-toggle targets are untappable and crowd
 * the HUD). Splits the dots' two jobs across a disclosure: the chip shows the
 * current phase (icon + name, seat-color dot for whose turn), and tapping it
 * opens the phase-stop sheet with full-size per-step stop controls.
 *
 * `compact` (short landscape screens) swaps the spaced-out uppercase name for
 * its short form ("Main 1") so the action rail fits beside the player HUD. The
 * accessible name always carries the name on screen, so speech input can say
 * what the chip shows.
 */
export function MobilePhaseChip({
  className,
  compact = false,
}: { className?: string; compact?: boolean } = {}) {
  const { t } = useTranslation("game");
  const [sheetOpen, setSheetOpen] = useState(false);
  const phase = useGameStore((s) => s.gameState?.phase);
  const activePlayer = useGameStore((s) => s.gameState?.active_player);
  const { perspective, turn } = useStateDisplay();
  const phaseStops = usePreferencesStore((s) => s.phaseStops);
  // Another side's turn takes the active player's color, the player the turn banner names.
  const turnSeatColor = useSeatColor(turn === "mine" ? perspective : activePlayer);

  if (phase === undefined) return null;

  // The chip is the current phase's row, collapsed: its stop mark mirrors the
  // desktop PhaseDot exactly — shown only when THIS phase has an armed stop,
  // in that stop's scope color. Stops on other phases surface in the sheet.
  const currentStop = phase === "Untap" ? undefined : phaseStops.find((s) => s.phase === phase);

  const phaseLabel = compact ? t(`phaseShortName.${phase}`) : t(`phaseName.${phase}`);

  return (
    <>
      <button
        type="button"
        data-mobile-phase-chip
        onClick={() => setSheetOpen(true)}
        // Enter and Space belong to this control while it has focus; the
        // global pass shortcut must not also fire.
        onKeyDown={(event) => {
          if (event.key === " " || event.key === "Enter") event.stopPropagation();
        }}
        aria-label={t("phaseStop.chipAria", { phase: phaseLabel })}
        aria-haspopup="dialog"
        aria-expanded={sheetOpen}
        className={`relative flex shrink-0 items-center justify-center gap-1.5 whitespace-nowrap rounded-full border border-cyan-400/20 bg-slate-950/64 py-1 text-[10px] font-semibold text-slate-300 ring-1 ring-cyan-400/15 backdrop-blur-xl transition-[color,border-color,box-shadow] duration-200 hover:border-cyan-300/40 hover:text-white hover:ring-cyan-300/30 ${compact ? "px-2 tracking-wide" : "px-3 uppercase tracking-[0.18em]"} ${className ?? ""}`}
      >
        {/* Seat-color dot: whose turn it is, mirroring the HUD plate's
            dot+label identity convention. */}
        <span
          aria-hidden
          className="h-1.5 w-1.5 shrink-0 rounded-full"
          style={{ backgroundColor: turnSeatColor }}
        />
        <span aria-hidden className="text-cyan-300 [&>svg]:h-3 [&>svg]:w-3">
          <PhaseIconFor phase={phase} />
        </span>
        <span>{phaseLabel}</span>
        {currentStop && (
          <span
            aria-hidden
            className={`absolute -bottom-0.5 left-1/2 h-1 w-1 -translate-x-1/2 rounded-full ${SCOPE_DOT_CLASS[currentStop.scope]}`}
          />
        )}
      </button>
      {sheetOpen && <PhaseStopSheet onClose={() => setSheetOpen(false)} />}
    </>
  );
}

/** Full-turn phase list with per-step auto-pass stop controls, at touch-size
 *  targets. The scope is shown as visible text (not a hover tooltip, which
 *  doesn't exist on touch) so cycling a row is self-explanatory. */
function PhaseStopSheet({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation("game");
  return (
    <DialogShell
      title={t("phaseStop.sheetTitle")}
      subtitle={t("phaseStop.sheetSubtitle")}
      size="sm"
      onClose={onClose}
    >
      <ul className="flex flex-col px-2 py-2">
        {/* Untap grants no priority (CR 502.4), so it cannot hold a stop: the
            sheet names it as information, then lists every step that can. */}
        <li className="px-3 py-2 text-sm text-slate-400">{t("phaseStop.untapLabel")} — {t("phaseStop.untapDescription")}</li>
        {PHASE_TILE_ORDER.map((phase) => (
          <PhaseStopRow key={phase} phase={phase} />
        ))}
      </ul>
    </DialogShell>
  );
}

function PhaseStopRow({ phase }: { phase: Phase }) {
  const { t } = useTranslation("game");
  const currentPhase = useGameStore((s) => s.gameState?.phase);
  const { stop, cyclePhase } = usePhaseStopCycle(phase);

  const isActive = phase === currentPhase;
  const hasStop = stop !== undefined;
  const key = PHASE_KEY[phase];

  return (
    <li>
      <button
        type="button"
        onClick={cyclePhase}
        aria-pressed={hasStop}
        className={`flex w-full items-center gap-3 rounded-[10px] border px-3 py-2 text-left transition-colors duration-150 ${
          isActive
            ? "border-cyan-300/45 bg-cyan-950/60"
            : "border-transparent hover:bg-white/5"
        }`}
      >
        <span
          aria-hidden
          className={`flex h-7 w-7 shrink-0 items-center justify-center rounded-[7px] border ${
            isActive
              ? "border-cyan-300/45 bg-cyan-950/82 text-white"
              : "border-white/10 bg-white/5 text-slate-400"
          } [&>svg]:h-3.5 [&>svg]:w-3.5`}
        >
          <PhaseIconFor phase={phase} />
        </span>
        <span className="min-w-0 flex-1">
          <span className="block truncate text-sm font-medium text-slate-100">
            {t(`phaseStop.${key}Label`)}
          </span>
          <span className="block truncate text-[11px] text-slate-400">
            {t(`phaseStop.${key}Description`)}
          </span>
        </span>
        <span
          className={`shrink-0 rounded-full border px-2 py-0.5 text-[10px] font-semibold uppercase tracking-wide ${
            stop ? SCOPE_PILL_CLASS[stop.scope] : "border-white/10 text-slate-500"
          }`}
        >
          {stop ? t(SCOPE_SHORT_KEY[stop.scope]) : t("phaseStop.scopeShortOff")}
        </span>
      </button>
    </li>
  );
}
