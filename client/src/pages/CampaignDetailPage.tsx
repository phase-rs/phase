import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "react-router";

import { useAudioContext } from "../audio/useAudioContext";
import { ScreenChrome } from "../components/chrome/ScreenChrome";
import { menuButtonClass } from "../components/menu/buttonStyles";
import { MenuPanel, MenuShell } from "../components/menu/MenuShell";
import type { BoosterCard } from "../campaign/core/boosters";
import { editionCompletion, eligibleCards } from "../campaign/core/eligibility";
import { totalCards } from "../campaign/core/inventory";
import type { LimitedSetPool } from "../campaign/core/limitedPool";
import { boosterEditions, loadLimitedPools, type EditionSummary } from "../campaign/persistence/limitedPools";
import { useCampaignStore } from "../campaign/store/campaignStore";

const RARITY_TEXT: Record<BoosterCard["rarity"], string> = {
  common: "text-white/70",
  uncommon: "text-slate-300",
  rare: "text-amber-300",
  mythic: "text-orange-400",
  special: "text-purple-300",
  bonus: "text-purple-300",
};

/** One campaign: collection summary and booster opening. */
export function CampaignDetailPage() {
  const { t } = useTranslation("campaign");
  const { id = "" } = useParams();
  const navigate = useNavigate();
  useAudioContext("menu");

  const status = useCampaignStore((s) => s.status);
  const save = useCampaignStore((s) => s.saves.find((x) => x.id === id));
  const [pools, setPools] = useState<Record<string, LimitedSetPool> | null>(null);
  const [poolsFailed, setPoolsFailed] = useState(false);
  const [edition, setEdition] = useState("");
  const [opening, setOpening] = useState(false);
  const [error, setError] = useState(false);
  const [opened, setOpened] = useState<BoosterCard[][]>([]);

  useEffect(() => {
    if (useCampaignStore.getState().status === "idle") void useCampaignStore.getState().hydrate();
    let cancelled = false;
    loadLimitedPools().then(
      (loaded) => {
        if (!cancelled) setPools(loaded);
      },
      () => {
        if (!cancelled) setPoolsFailed(true);
      },
    );
    return () => {
      cancelled = true;
    };
  }, []);

  const editions: EditionSummary[] = useMemo(() => (pools ? boosterEditions(pools) : []), [pools]);
  const selected = edition || editions[0]?.code || "";
  const completion = useMemo(() => {
    const pool = pools?.[selected];
    return pool && save ? editionCompletion(eligibleCards(pool), save.inventory) : null;
  }, [pools, selected, save]);

  async function open(count: number) {
    setOpening(true);
    setError(false);
    try {
      const boosters = await useCampaignStore.getState().openBoosters(id, selected, count);
      if (boosters) setOpened(boosters);
    } catch (cause) {
      console.error("[campaign] could not open boosters:", cause);
      setError(true);
    } finally {
      setOpening(false);
    }
  }

  const missing = status === "ready" && !save;

  return (
    <div className="menu-scene relative flex min-h-screen flex-col overflow-hidden">
      <ScreenChrome onBack={() => navigate("/campaign")} />
      <div className="menu-scene__vignette" />
      <div className="relative z-10 flex flex-1 flex-col pt-16 sm:pt-20">
        <MenuShell
          eyebrow={t("title")}
          title={save?.name ?? t("title")}
          description={save ? t("detail.collection", { count: totalCards(save.inventory) }) : undefined}
          layout="stacked"
          contentWidthClass="max-w-[760px]"
        >
          {missing ? (
            <MenuPanel>
              <p className="text-sm text-white/70">{t("detail.notFound")}</p>
              <button type="button" onClick={() => navigate("/campaign")} className={menuButtonClass({ tone: "slate", size: "sm", className: "mt-3" })}>
                {t("detail.backToList")}
              </button>
            </MenuPanel>
          ) : (
            <div className="flex flex-col gap-5">
              <MenuPanel>
                <h2 className="mb-3 text-base font-semibold text-white">{t("detail.boosters.heading")}</h2>
                {poolsFailed ? (
                  <p className="text-sm text-red-200">{t("detail.boosters.loadError")}</p>
                ) : !pools ? (
                  <p className="text-sm text-white/55">{t("detail.boosters.loading")}</p>
                ) : (
                  <div className="flex flex-col gap-3">
                    <label className="flex flex-col gap-1.5 text-sm text-white/70">
                      {t("detail.boosters.edition")}
                      <select
                        value={selected}
                        onChange={(e) => setEdition(e.target.value)}
                        className="min-h-11 rounded-[9px] border border-white/12 bg-slate-950/80 px-3 text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/30"
                      >
                        {editions.map((e) => (
                          <option key={e.code} value={e.code}>
                            {e.name} ({e.code})
                          </option>
                        ))}
                      </select>
                    </label>
                    {completion && (
                      <p className="text-xs text-white/55">
                        {t("detail.boosters.completion", { owned: completion.owned, total: completion.total })}
                      </p>
                    )}
                    <div className="flex flex-wrap gap-2">
                      {[1, 3].map((count) => (
                        <button
                          key={count}
                          type="button"
                          disabled={opening || !selected}
                          onClick={() => void open(count)}
                          className={menuButtonClass({ tone: "emerald", size: "sm", disabled: opening || !selected })}
                        >
                          {opening ? t("detail.boosters.opening") : t(count === 1 ? "detail.boosters.openOne" : "detail.boosters.openThree")}
                        </button>
                      ))}
                    </div>
                    {error && <p role="alert" className="text-sm text-red-200">{t("detail.boosters.openError")}</p>}
                  </div>
                )}
              </MenuPanel>

              {opened.map((booster, index) => (
                <MenuPanel key={index}>
                  <h3 className="mb-2 text-sm font-semibold text-white">{t("detail.boosters.result", { number: index + 1 })}</h3>
                  <ul className="grid gap-x-4 gap-y-1 text-sm sm:grid-cols-2">
                    {booster.map((card, i) => (
                      <li key={`${card.key}-${i}`} className="flex items-baseline justify-between gap-2">
                        <span className="truncate text-white">
                          {card.name}
                          {card.foil && <span className="ml-1 text-xs text-cyan-300">({t("detail.boosters.foil")})</span>}
                        </span>
                        <span className={`shrink-0 text-xs ${RARITY_TEXT[card.rarity]}`}>{t(`rarity.${card.rarity}`)}</span>
                      </li>
                    ))}
                  </ul>
                </MenuPanel>
              ))}
            </div>
          )}
        </MenuShell>
      </div>
    </div>
  );
}
