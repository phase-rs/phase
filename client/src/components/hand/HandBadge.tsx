import { useTranslation } from "react-i18next";

import { useGameStore } from "../../stores/gameStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { usePerspectivePlayerId } from "../../hooks/usePlayerId.ts";
import { useCastableZoneObjects } from "../../hooks/useCastableZoneObjects.ts";

/**
 * Hand-size chip that opens the full hand. `compact` (short landscape screens)
 * drops the "Hand" word so the chip reads as the icon plus the count; the
 * accessible name still says what the button does. With nothing to open it is
 * gone at once; `keepsPlace` leaves its room, unseen and out of reach, for a rail whose
 * height the battlefield lays its cards out beside.
 */
export function HandBadge({
  className,
  compact = false,
  keepsPlace = false,
}: { className?: string; compact?: boolean; keepsPlace?: boolean } = {}) {
  const { t } = useTranslation("game");
  const playerId = usePerspectivePlayerId();
  const handSize = useGameStore((s) => s.gameState?.players[playerId]?.hand.length ?? 0);
  const outOfGame = useGameStore((s) => s.gameState?.players[playerId]?.is_eliminated ?? false);
  const setMobileHandOpen = useUiStore((s) => s.setMobileHandOpen);
  // The drawer also lists the castable wings, so an empty hand with wings still needs the way in.
  const exileCards = useCastableZoneObjects("exile", playerId);
  const graveyardCards = useCastableZoneObjects("graveyard", playerId);

  const wingCount = exileCards.length + graveyardCards.length;

  const empty = handSize === 0 && wingCount === 0;
  if (empty && (!keepsPlace || outOfGame)) return null;
  const label = t("hand.viewFullHand", { count: handSize });

  return (
    <button
      // "+N" is the castable graveyard and exile cards the drawer also lists.
      aria-label={wingCount > 0 ? `${label} +${wingCount}` : label}
      // On a phone on its side the status controls sit 6px under this one, so its
      // tap area reaches mostly upward and leaves them their own taps.
      className={`phone-hit touch-phone:landscape:before:!-top-[16px] touch-phone:landscape:before:!-bottom-[6px] touch-phone:relative flex items-center justify-center gap-1.5 rounded-full border border-cyan-400/20 bg-slate-950/64 py-1 text-[10px] font-semibold uppercase tracking-[0.18em] text-slate-300 ring-1 ring-cyan-400/15 backdrop-blur-xl hover:border-cyan-300/40 hover:text-white hover:ring-cyan-300/30 lg:px-3.5 lg:py-1.5 lg:text-[11px] touch-tablet:min-h-11 ${compact ? "px-2" : "px-3"} ${empty ? "invisible" : "transition-all duration-200"} ${className ?? ""}`}
      onClick={() => setMobileHandOpen(true)}
    >
      <svg
        aria-hidden="true"
        viewBox="0 0 24 24"
        className="h-3 w-3 text-cyan-300"
        fill="none"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinecap="round"
        strokeLinejoin="round"
      >
        <rect x="4" y="3" width="11" height="16" rx="2" />
        <path d="M9 7l11 3-3 11-7-2" />
      </svg>
      {compact ? handSize : t("hand.handLabel", { count: handSize })}
      {wingCount > 0 && <span className="text-cyan-300">+{wingCount}</span>}
    </button>
  );
}
