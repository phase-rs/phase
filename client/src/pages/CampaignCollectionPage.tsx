import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "react-router";

import { useAudioContext } from "../audio/useAudioContext";
import { ScreenChrome } from "../components/chrome/ScreenChrome";
import { menuButtonClass } from "../components/menu/buttonStyles";
import { MenuPanel, MenuShell } from "../components/menu/MenuShell";
import { collectionRows, type CollectionFilter } from "../campaign/core/collection";
import { editionCompletion, eligibleCards } from "../campaign/core/eligibility";
import type { Rarity } from "../campaign/core/limitedPool";
import { rarityTier } from "../campaign/core/rarity";
import { boosterEditions } from "../campaign/persistence/limitedPools";
import { useCampaignStore } from "../campaign/store/campaignStore";
import { useLimitedPools } from "../campaign/useLimitedPools";

const RARITIES: readonly Rarity[] = ["common", "uncommon", "rare", "mythic", "special", "bonus"];
const RARITY_TEXT: Record<Rarity, string> = {
  common: "text-white/70",
  uncommon: "text-slate-300",
  rare: "text-amber-300",
  mythic: "text-orange-400",
  special: "text-purple-300",
  bonus: "text-purple-300",
};
const FIELD =
  "min-h-11 rounded-[9px] border border-white/12 bg-slate-950/80 px-3 text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-white/30";

/** Collection of one campaign, edition by edition. */
export function CampaignCollectionPage() {
  const { t } = useTranslation("campaign");
  const { id = "" } = useParams();
  const navigate = useNavigate();
  useAudioContext("menu");

  const status = useCampaignStore((s) => s.status);
  const save = useCampaignStore((s) => s.saves.find((x) => x.id === id));
  const { pools, failed } = useLimitedPools();
  const [edition, setEdition] = useState("");
  const [message, setMessage] = useState<{ tone: "ok" | "error"; text: string } | null>(null);
  const [filter, setFilter] = useState<CollectionFilter>({ ownership: "all", rarity: "all", text: "" });

  useEffect(() => {
    if (useCampaignStore.getState().status === "idle") void useCampaignStore.getState().hydrate();
  }, []);

  const editions = useMemo(() => (pools ? boosterEditions(pools) : []), [pools]);
  const selected = edition || editions[0]?.code || "";
  const pool = pools?.[selected];
  const completion = useMemo(
    () => (pool && save ? editionCompletion(eligibleCards(pool), save.inventory) : null),
    [pool, save],
  );
  const rows = useMemo(
    () => (pool && save ? collectionRows(pool, save.inventory, filter) : []),
    [pool, save, filter],
  );
  async function buyWithWildcard(key: string, name: string) {
    const result = await useCampaignStore.getState().spendWildcard(id, key);
    setMessage(
      result.ok
        ? { tone: "ok", text: t("collection.wildcardBought", { name }) }
        : { tone: "error", text: t(`collection.wildcardRefusal.${result.reason}`) },
    );
  }

  const missing = status === "ready" && !save;
  const back = () => navigate(`/campaign/${id}`);

  return (
    <div className="menu-scene relative flex min-h-screen flex-col overflow-hidden">
      <ScreenChrome onBack={back} />
      <div className="menu-scene__vignette" />
      <div className="relative z-10 flex flex-1 flex-col pt-16 sm:pt-20">
        <MenuShell
          eyebrow={save?.name ?? t("title")}
          title={t("collection.title")}
          layout="stacked"
          contentWidthClass="max-w-[760px]"
        >
          {missing ? (
            <MenuPanel>
              <p className="text-sm text-white/70">{t("detail.notFound")}</p>
            </MenuPanel>
          ) : failed ? (
            <MenuPanel>
              <p className="text-sm text-red-200">{t("detail.boosters.loadError")}</p>
            </MenuPanel>
          ) : !pools || !save ? (
            <MenuPanel>
              <p className="text-sm text-white/55">{t("detail.boosters.loading")}</p>
            </MenuPanel>
          ) : (
            <div className="flex flex-col gap-4">
              <MenuPanel>
                <div className="flex flex-col gap-3">
                  <label className="flex flex-col gap-1.5 text-sm text-white/70">
                    {t("detail.boosters.edition")}
                    <select value={selected} onChange={(e) => setEdition(e.target.value)} className={FIELD}>
                      {editions.map((e) => (
                        <option key={e.code} value={e.code}>
                          {e.name} ({e.code})
                        </option>
                      ))}
                    </select>
                  </label>
                  {message && (
                    <p role={message.tone === "error" ? "alert" : "status"} className={`text-sm ${message.tone === "error" ? "text-red-200" : "text-emerald-300"}`}>
                      {message.text}
                    </p>
                  )}
                  {completion && (
                    <p className="text-xs text-white/55">
                      {t("detail.boosters.completion", { owned: completion.owned, total: completion.total })}
                    </p>
                  )}
                  <div className="grid gap-3 sm:grid-cols-3">
                    <label className="flex flex-col gap-1.5 text-sm text-white/70">
                      {t("collection.show")}
                      <select
                        value={filter.ownership}
                        onChange={(e) => setFilter({ ...filter, ownership: e.target.value as CollectionFilter["ownership"] })}
                        className={FIELD}
                      >
                        <option value="all">{t("collection.ownership.all")}</option>
                        <option value="owned">{t("collection.ownership.owned")}</option>
                        <option value="missing">{t("collection.ownership.missing")}</option>
                      </select>
                    </label>
                    <label className="flex flex-col gap-1.5 text-sm text-white/70">
                      {t("collection.rarity")}
                      <select
                        value={filter.rarity}
                        onChange={(e) => setFilter({ ...filter, rarity: e.target.value as CollectionFilter["rarity"] })}
                        className={FIELD}
                      >
                        <option value="all">{t("collection.allRarities")}</option>
                        {RARITIES.map((r) => (
                          <option key={r} value={r}>
                            {t(`rarity.${r}`)}
                          </option>
                        ))}
                      </select>
                    </label>
                    <label className="flex flex-col gap-1.5 text-sm text-white/70">
                      {t("collection.search")}
                      <input
                        value={filter.text}
                        onChange={(e) => setFilter({ ...filter, text: e.target.value })}
                        className={FIELD}
                        placeholder={t("collection.searchPlaceholder")}
                      />
                    </label>
                  </div>
                </div>
              </MenuPanel>
              <MenuPanel>
                {rows.length === 0 ? (
                  <p className="text-sm text-white/55">{t("collection.empty")}</p>
                ) : (
                  <ul className="flex flex-col divide-y divide-white/6 text-sm">
                    {rows.map((row) => {
                      const have = row.normal + row.foil;
                      return (
                        <li key={row.key} className={`flex items-baseline gap-3 py-1.5 ${have === 0 ? "opacity-45" : ""}`}>
                          <span className="w-10 shrink-0 text-xs text-white/40">#{row.collectorNumber}</span>
                          <span className="min-w-0 flex-1 truncate text-white">{row.name}</span>
                          <span className={`shrink-0 text-xs ${RARITY_TEXT[row.rarity]}`}>{t(`rarity.${row.rarity}`)}</span>
                          <span className="w-16 shrink-0 text-right text-xs text-white/70">
                            ×{have}
                            {row.foil > 0 && <span className="ml-1 text-cyan-300">({t("collection.foilCount", { count: row.foil })})</span>}
                          </span>
                          <button
                            type="button"
                            disabled={save.wildcards[rarityTier(row.rarity)] < 1}
                            onClick={() => void buyWithWildcard(row.key, row.name)}
                            className={menuButtonClass({ tone: "cyan", size: "xs", disabled: save.wildcards[rarityTier(row.rarity)] < 1 })}
                          >
                            {t("collection.buyWildcard")}
                          </button>
                        </li>
                      );
                    })}
                  </ul>
                )}
              </MenuPanel>
              <div>
                <button type="button" onClick={back} className={menuButtonClass({ tone: "slate", size: "sm" })}>
                  {t("detail.backToCampaign")}
                </button>
              </div>
            </div>
          )}
        </MenuShell>
      </div>
    </div>
  );
}
