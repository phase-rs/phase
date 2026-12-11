import { useState } from "react";
import { useTranslation } from "react-i18next";

import { menuButtonClass } from "../components/menu/buttonStyles";
import type { PendingSpoil } from "./core/types";
import { useCampaignStore } from "./store/campaignStore";

/**
 * A spoil offer waiting for a choice: 1 card of up to 3 from the beaten enemy
 * deck. The offer stays in the save until a card is taken.
 */
export function CampaignSpoilsPanel({
  saveId,
  offer,
  onTaken,
}: {
  saveId: string;
  offer: PendingSpoil;
  /** Called after the card is in the collection (the offer is gone from the save by then). */
  onTaken: (cardName: string, completedEditions: readonly string[]) => void;
}) {
  const { t } = useTranslation("campaign");
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);

  async function take(key: string) {
    setBusy(true);
    setFailed(false);
    try {
      const result = await useCampaignStore.getState().claimSpoil(saveId, offer.matchId, key);
      if (result.ok) onTaken(offer.options.find((card) => card.key === key)?.name ?? key, result.completedEditions ?? []);
      else setFailed(true);
    } catch (cause) {
      console.error("[campaign] could not take the spoil:", cause);
      setFailed(true);
    } finally {
      setBusy(false);
    }
  }

  return (
    <section aria-label={t("quick.spoils.title")} className="flex flex-col gap-2">
      <h3 className="text-sm font-semibold text-white">{t("quick.spoils.title")}</h3>
      <p className="text-sm text-white/65">{t("quick.spoils.body")}</p>
      <ul className="flex flex-wrap gap-2">
        {offer.options.map((card) => (
          <li key={card.key} className="flex items-center gap-2 rounded-lg border border-white/15 bg-black/40 px-3 py-2 text-sm text-white">
            <span>
              {card.name} <span className="text-white/50">({t(`rarity.${card.rarity}`)})</span>
            </span>
            <button type="button" disabled={busy} onClick={() => void take(card.key)} className={menuButtonClass({ tone: "emerald", size: "sm", disabled: busy })}>
              {t("quick.spoils.take")}
            </button>
          </li>
        ))}
      </ul>
      {failed && <p className="text-sm text-red-300">{t("quick.spoils.error")}</p>}
    </section>
  );
}
