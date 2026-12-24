import { useTranslation } from "react-i18next";

import { useCardSupport } from "../../hooks/useCardSupport";
import { describeUnsupportedGaps } from "../../services/deckCompatibility";

/**
 * Amber `!` over a drafted card the engine does not fully support, with the
 * engine's gap details as its tooltip. Renders nothing for a supported card.
 * Sits at the top center so it stays visible on a stacked card's exposed strip.
 */
export function CardSupportBadge({ cardName, id }: { cardName: string; id?: string }) {
  const { t } = useTranslation("draft");
  const support = useCardSupport(cardName);
  if (support === null || support.status === "supported") return null;
  const label = support.status === "unknown"
    ? t("cardSupport.unknown")
    : `${t("cardSupport.unsupported")} ${describeUnsupportedGaps(support.card)}`;
  return (
    <span
      id={id}
      role="img"
      aria-label={label}
      title={label}
      data-card-support={support.status}
      className="absolute left-1/2 top-1 z-10 flex h-4 w-4 -translate-x-1/2 items-center justify-center rounded-full bg-amber-400 text-[11px] font-bold leading-none text-black shadow ring-1 ring-black/60"
    >
      !
    </span>
  );
}
