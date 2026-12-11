import { useEffect, useMemo } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "react-router";

import { useAudioContext } from "../audio/useAudioContext";
import { ScreenChrome } from "../components/chrome/ScreenChrome";
import { MenuPanel, MenuShell } from "../components/menu/MenuShell";
import { CampaignStatusBar } from "../campaign/CampaignStatusBar";
import { buildCatalog } from "../campaign/core/collection";
import { computeStats, type WinTally } from "../campaign/core/stats";
import { useCampaignStore } from "../campaign/store/campaignStore";
import { useLimitedPools } from "../campaign/useLimitedPools";

function Figure({ label, value }: { label: string; value: string | number }) {
  return (
    <div className="rounded-lg bg-white/5 px-3 py-2">
      <dt className="text-xs text-white/55">{label}</dt>
      <dd className="text-lg font-semibold tabular-nums text-white">{value}</dd>
    </div>
  );
}

function Tally({ rows, label }: { rows: readonly WinTally[]; label: (row: WinTally) => string }) {
  const { t } = useTranslation("campaign");
  return (
    <ul className="flex flex-col divide-y divide-white/6 text-sm">
      {rows.map((row) => (
        <li key={row.label} className="flex items-baseline justify-between gap-2 py-1.5">
          <span className="min-w-0 flex-1 truncate text-white">{label(row)}</span>
          <span className="shrink-0 tabular-nums text-white/70">{t("stats.record", { wins: row.wins, played: row.played })}</span>
        </li>
      ))}
    </ul>
  );
}

/** Statistics of one campaign, all computed by `core/stats.ts` from the history and the inventory. */
export function CampaignStatsPage() {
  const { t } = useTranslation("campaign");
  const { id = "" } = useParams();
  const navigate = useNavigate();
  useAudioContext("menu");

  const status = useCampaignStore((s) => s.status);
  const save = useCampaignStore((s) => s.saves.find((x) => x.id === id));
  const { pools } = useLimitedPools();

  useEffect(() => {
    if (useCampaignStore.getState().status === "idle") void useCampaignStore.getState().hydrate();
  }, []);

  const stats = useMemo(() => (save && pools ? computeStats(save, buildCatalog(pools)) : null), [save, pools]);
  const missing = status === "ready" && !save;
  const colorName = (code: string) => t(`quick.colors.${code as "W"}`, { defaultValue: code });
  const editionName = (code: string) => pools?.[code]?.name ?? code;

  return (
    <div className="menu-scene relative flex min-h-screen flex-col overflow-hidden">
      <ScreenChrome onBack={() => navigate(`/campaign/${id}`)} />
      <div className="menu-scene__vignette" />
      <div className="relative z-10 flex flex-1 flex-col pt-16 sm:pt-20">
        <MenuShell eyebrow={save?.name ?? t("title")} title={t("stats.title")} description={t("stats.description")} layout="stacked" contentWidthClass="max-w-[760px]">
          {missing ? (
            <MenuPanel>
              <p className="text-sm text-white/70">{t("detail.notFound")}</p>
            </MenuPanel>
          ) : (
            <div className="flex flex-col gap-5">
              {save && (
                <MenuPanel>
                  <CampaignStatusBar save={save} />
                </MenuPanel>
              )}
              {stats && (
                <>
                  <MenuPanel>
                    <h2 className="mb-3 text-base font-semibold text-white">{t("stats.matches")}</h2>
                    {stats.played === 0 && <p className="mb-3 text-sm text-white/55">{t("stats.noMatches")}</p>}
                    <dl className="grid grid-cols-2 gap-2 sm:grid-cols-3">
                      <Figure label={t("stats.played")} value={stats.played} />
                      <Figure label={t("stats.wins")} value={stats.wins} />
                      <Figure label={t("stats.winRate")} value={stats.winRate === null ? "—" : `${Math.round(stats.winRate * 100)}%`} />
                      <Figure label={t("stats.currentStreak")} value={stats.currentStreak} />
                      <Figure label={t("stats.bestStreak")} value={stats.bestStreak} />
                      <Figure label={t("stats.totalGold")} value={stats.totalGold} />
                    </dl>
                  </MenuPanel>

                  {stats.byDeck.length > 0 && (
                    <MenuPanel>
                      <h2 className="mb-2 text-base font-semibold text-white">{t("stats.byDeck")}</h2>
                      <Tally rows={stats.byDeck} label={(row) => row.label} />
                    </MenuPanel>
                  )}
                  {stats.byEnemyColor.length > 0 && (
                    <MenuPanel>
                      <h2 className="mb-2 text-base font-semibold text-white">{t("stats.byEnemyColor")}</h2>
                      <Tally rows={stats.byEnemyColor} label={(row) => colorName(row.label)} />
                    </MenuPanel>
                  )}
                  {stats.topCards.length > 0 && (
                    <MenuPanel>
                      <h2 className="mb-2 text-base font-semibold text-white">{t("stats.topCards")}</h2>
                      <ol className="flex flex-col divide-y divide-white/6 text-sm">
                        {stats.topCards.map((card) => (
                          <li key={card.key} className="flex items-baseline justify-between gap-2 py-1.5">
                            <span className="min-w-0 flex-1 truncate text-white">{card.name}</span>
                            <span className="shrink-0 tabular-nums text-white/70">{t("stats.copiesInWins", { count: card.copies })}</span>
                          </li>
                        ))}
                      </ol>
                    </MenuPanel>
                  )}

                  <MenuPanel>
                    <h2 className="mb-3 text-base font-semibold text-white">{t("stats.collection")}</h2>
                    <dl className="grid grid-cols-2 gap-2 sm:grid-cols-3">
                      <Figure label={t("stats.boostersOpened")} value={stats.boostersOpened} />
                      <Figure label={t("stats.rareOwned")} value={stats.rareOwned} />
                      <Figure label={t("stats.mythicOwned")} value={stats.mythicOwned} />
                    </dl>
                    {stats.byEdition.length > 0 && (
                      <ul className="mt-3 flex flex-col divide-y divide-white/6 text-sm">
                        {stats.byEdition.map((edition) => (
                          <li key={edition.setCode} className="flex items-baseline justify-between gap-2 py-1.5">
                            <span className="min-w-0 flex-1 truncate text-white">
                              {editionName(edition.setCode)} ({edition.setCode})
                            </span>
                            <span className="shrink-0 tabular-nums text-white/70">{t("stats.holdings", { copies: edition.copies, unique: edition.unique })}</span>
                          </li>
                        ))}
                      </ul>
                    )}
                  </MenuPanel>
                </>
              )}
            </div>
          )}
        </MenuShell>
      </div>
    </div>
  );
}
