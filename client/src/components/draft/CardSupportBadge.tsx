import type { SyntheticEvent } from "react";
import { useTranslation } from "react-i18next";

import { useCardSupport } from "../../hooks/useCardSupport";
import { describeUnsupportedGaps } from "../../services/deckCompatibility";
import { GameplayTooltip } from "../ui/GameplayTooltip";

interface CardSupportBadgeProps {
  cardName: string;
  id?: string;
  /** "overlay" pins the badge to a card's exposed top strip; "inline" sits in a text row. */
  placement?: "overlay" | "inline";
}

const stopBubble = (event: SyntheticEvent) => {
  event.stopPropagation();
};

/**
 * Amber `!` disclosure on a drafted card the engine does not fully support.
 * Focusable for keyboard users and tap-togglable on touch via GameplayTooltip,
 * while stopping pointer/click propagation so opening it never picks, drags,
 * lifts, or moves the enclosing card. Renders nothing for a supported card.
 */
export function CardSupportBadge({
  cardName,
  id,
  placement = "overlay",
}: CardSupportBadgeProps) {
  const { t } = useTranslation("draft");
  const support = useCardSupport(cardName);
  if (support === null || support.status === "supported") return null;
  const label = support.status === "unknown"
    ? t("cardSupport.unknown")
    : `${t("cardSupport.unsupported")} ${describeUnsupportedGaps(support.card)}`;
  const positionClass = placement === "inline"
    ? "relative shrink-0"
    : "absolute left-1/2 top-1 z-10 -translate-x-1/2";
  return (
    <button
      id={id}
      type="button"
      aria-label={label}
      data-card-support={support.status}
      onPointerDown={stopBubble}
      onPointerUp={stopBubble}
      onPointerMove={stopBubble}
      onPointerCancel={stopBubble}
      onClick={stopBubble}
      onDoubleClick={stopBubble}
      className={`group ${positionClass} flex h-4 w-4 items-center justify-center rounded-full bg-amber-400 text-[11px] font-bold leading-none text-black shadow ring-1 ring-black/60 focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-amber-200`}
    >
      <span aria-hidden="true">!</span>
      <GameplayTooltip touch="toggle" className="w-64 text-left font-normal">
        {label}
      </GameplayTooltip>
    </button>
  );
}
