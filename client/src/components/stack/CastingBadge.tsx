import { useTranslation } from "react-i18next";
import { stackCornerBadgeStyle } from "./stackLayout.ts";

/**
 * The "Casting…" tag shown on a pending spell, shared by the real stack entry
 * and the held copy that stands in its slot, so the two can never drift. The
 * corner style is derived from the card's own size (see `stackCornerBadgeStyle`).
 */
export function CastingBadge({ cardSize, passThrough = "" }: {
  cardSize: { width: number; height: number };
  /** Appended verbatim to the class list (the stack entry's tap pass-through). */
  passThrough?: string;
}) {
  const { t } = useTranslation(["game", "common"]);
  return (
    <span
      className={`absolute -right-1 animate-pulse rounded-full bg-cyan-500 px-2 py-0.5 text-[10px] font-bold text-black shadow-md${passThrough}`}
      style={stackCornerBadgeStyle(cardSize.width, cardSize.height)}
    >
      {t("stack.casting")}
    </span>
  );
}
