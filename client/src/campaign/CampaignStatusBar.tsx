import { useTranslation } from "react-i18next";

import { WILDCARD_RARITIES } from "./config/campaignConfig";
import type { CampaignSave } from "./core/types";

const TIER_TEXT = {
  common: "text-white/80",
  uncommon: "text-slate-300",
  rare: "text-amber-300",
  mythic: "text-orange-400",
} as const;

/** Gold, Wildcards and closed boosters of a campaign, shown at the top of its screens. */
export function CampaignStatusBar({ save }: { save: CampaignSave }) {
  const { t } = useTranslation("campaign");
  return (
    <div className="flex flex-wrap items-center gap-x-5 gap-y-1 text-sm text-white/80" aria-label={t("status.label")}>
      <span className="font-semibold text-amber-200">{t("status.gold", { gold: save.gold })}</span>
      {WILDCARD_RARITIES.map((tier) => (
        <span key={tier} className={TIER_TEXT[tier]}>
          {t(`status.wildcard.${tier}`, { count: save.wildcards[tier] })}
        </span>
      ))}
      <span>{t("status.sealed", { count: save.sealedBoosters.length })}</span>
    </div>
  );
}
