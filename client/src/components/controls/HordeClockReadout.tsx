import { motion } from "framer-motion";
import { useTranslation } from "react-i18next";

import { useHordeClock } from "../../hooks/useHordeClock.ts";

interface HordeClockReadoutProps {
  playerId: number;
  size?: "sm" | "default" | "lg";
}

/**
 * The shared Horde defeat-clock readout: a seat with no life total (the
 * Horde) takes damage as milling and loses when its libraries are empty AND
 * it controls no creatures, so this renders its library count — its real
 * clock — instead of the frozen `life` field.
 *
 * The count NEVER renders bare: the deck glyph + CARDS label always show, so
 * the number can't be mistaken for a life total (the "at zero but still
 * playing" confusion). When the library is empty, the remaining-creature
 * count joins it, answering why the game continues at zero cards.
 *
 * Used by every seat surface (`LifeTotal`, the multiplayer opponent tabs, the
 * compact strip) so they can't drift apart again.
 */
export function HordeClockReadout({ playerId, size = "default" }: HordeClockReadoutProps) {
  const { t } = useTranslation("game");
  const { libraryCount, creatureCount } = useHordeClock(playerId);

  // Shrinking library = closer to defeat, so the scale runs the same
  // direction as life: healthy while deep, alarming when nearly decked.
  const libraryColor =
    libraryCount >= 60
      ? "text-green-400"
      : libraryCount >= 25
        ? "text-yellow-400"
        : "text-red-400";
  const sizeClass = size === "lg"
    ? "text-lg lg:text-2xl"
    : size === "sm"
      ? "text-sm lg:text-base"
      : "text-base lg:text-lg";
  const tooltip = t("lifeTotal.libraryTooltip", {
    library: libraryCount,
    creatures: creatureCount,
  });

  return (
    <div
      className={`flex items-baseline ${size === "sm" ? "gap-1" : "gap-2"}`}
      title={tooltip}
      aria-label={tooltip}
      data-testid={`horde-clock-${playerId}`}
    >
      <svg
        viewBox="0 0 16 16"
        aria-hidden
        className="h-3 w-3 shrink-0 self-center text-slate-400"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.5"
      >
        <rect x="4.5" y="1.5" width="9" height="12" rx="1.5" fill="currentColor" opacity="0.25" />
        <rect x="2.5" y="2.5" width="9" height="12" rx="1.5" />
      </svg>
      <motion.span
        key={libraryCount}
        initial={{ scale: 1.3 }}
        animate={{ scale: 1 }}
        transition={{ duration: 0.2 }}
        className={`rounded-md px-1 py-0.5 font-bold tabular-nums transition-colors duration-400 ${size === "sm" ? "" : "lg:px-1.5"} ${sizeClass} ${libraryColor}`}
      >
        {libraryCount}
      </motion.span>
      <span className="text-xs text-slate-400">{t("lifeTotal.libraryLabel")}</span>
      {libraryCount === 0 && (
        <span className="text-[11px] font-semibold text-slate-300 tabular-nums">
          · {t("lifeTotal.creaturesLeft", { count: creatureCount })}
        </span>
      )}
    </div>
  );
}
