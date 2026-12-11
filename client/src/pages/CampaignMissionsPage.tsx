import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "react-router";

import { useAudioContext } from "../audio/useAudioContext";
import { ScreenChrome } from "../components/chrome/ScreenChrome";
import { menuButtonClass } from "../components/menu/buttonStyles";
import { MenuPanel, MenuShell } from "../components/menu/MenuShell";
import { CampaignStatusBar } from "../campaign/CampaignStatusBar";
import { MISSIONS, type MissionPeriod, type MissionReward } from "../campaign/config/campaignConfig";
import { refreshMissions } from "../campaign/core/missions";
import { daysUntilNextWeek } from "../campaign/core/tournament";
import type { MissionEntry } from "../campaign/core/types";
import { localDay, useCampaignStore } from "../campaign/store/campaignStore";

/** The prize of a mission as the list of its parts ("180 gold", "1 closed booster", …). */
function RewardText({ reward }: { reward: MissionReward }) {
  const { t } = useTranslation("campaign");
  const parts: string[] = [];
  if (reward.gold) parts.push(t("missions.reward.gold", { count: reward.gold }));
  if (reward.boosters) parts.push(t("missions.reward.boosters", { count: reward.boosters }));
  if (reward.wildcard) parts.push(t("missions.reward.wildcard", { rarity: t(`rarity.${reward.wildcard}`) }));
  return <>{parts.join(" + ")}</>;
}

interface BoardProps {
  period: MissionPeriod;
  entries: readonly MissionEntry[];
  busy: string | null;
  onClaim: (period: MissionPeriod, index: number) => void;
}

/** One board (daily or weekly): each mission with its progress bar and its collect button. */
function MissionBoardPanel({ period, entries, busy, onClaim }: BoardProps) {
  const { t } = useTranslation("campaign");
  return (
    <MenuPanel>
      <h2 className="mb-3 text-base font-semibold text-white">{t(`missions.${period === "day" ? "daily" : "weekly"}`)}</h2>
      <ul className="flex flex-col divide-y divide-white/6">
        {entries.map((entry, index) => {
          const mission = MISSIONS[entry.id];
          const done = entry.progress >= mission.target;
          const key = `${period}:${index}`;
          return (
            <li key={key} className="flex flex-wrap items-center gap-3 py-3 text-sm">
              <div className="min-w-0 flex-1">
                <p className="text-white">{t(`missions.items.${entry.id}`)}</p>
                <p className="text-xs text-white/55">
                  {t("missions.prize")}: <RewardText reward={mission.reward} />
                </p>
                <div
                  role="progressbar"
                  aria-label={t(`missions.items.${entry.id}`)}
                  aria-valuemin={0}
                  aria-valuemax={mission.target}
                  aria-valuenow={entry.progress}
                  className="mt-1 h-1.5 w-full overflow-hidden rounded-full bg-white/10"
                >
                  <div className="h-full bg-emerald-400" style={{ width: `${(entry.progress / mission.target) * 100}%` }} />
                </div>
              </div>
              <span className="shrink-0 tabular-nums text-white/75">
                {entry.progress}/{mission.target}
              </span>
              {entry.claimed ? (
                <span className="shrink-0 text-xs font-semibold text-emerald-300">{t("missions.claimed")}</span>
              ) : (
                <button
                  type="button"
                  disabled={!done || busy !== null}
                  onClick={() => onClaim(period, index)}
                  className={menuButtonClass({ tone: "amber", size: "xs", disabled: !done || busy !== null })}
                >
                  {busy === key ? t("missions.claiming") : t("missions.claim")}
                </button>
              )}
            </li>
          );
        })}
      </ul>
    </MenuPanel>
  );
}

/** Daily and weekly missions: progress comes from play; the prize is collected by hand. */
export function CampaignMissionsPage() {
  const { t } = useTranslation("campaign");
  const { id = "" } = useParams();
  const navigate = useNavigate();
  useAudioContext("menu");

  const status = useCampaignStore((s) => s.status);
  const save = useCampaignStore((s) => s.saves.find((x) => x.id === id));
  const [busy, setBusy] = useState<string | null>(null);
  const [message, setMessage] = useState<string | null>(null);

  useEffect(() => {
    void (async () => {
      const store = useCampaignStore.getState();
      if (store.status === "idle") await store.hydrate();
      await useCampaignStore.getState().refreshMissions(id);
    })();
  }, [id]);

  const now = new Date();
  // Shown through the same refresh the store applies, so a board of an old day never flashes.
  const board = save ? refreshMissions(save, localDay(now)).missions : null;
  const missing = status === "ready" && !save;

  async function claim(period: MissionPeriod, index: number) {
    setBusy(`${period}:${index}`);
    setMessage(null);
    try {
      const result = await useCampaignStore.getState().claimMission(id, period, index);
      if (!result.ok) setMessage(t(`missions.refusals.${result.reason}`));
    } catch (cause) {
      console.error("[campaign] could not collect the mission prize:", cause);
      setMessage(t("missions.claimError"));
    } finally {
      setBusy(null);
    }
  }

  return (
    <div className="menu-scene relative flex min-h-screen flex-col overflow-hidden">
      <ScreenChrome onBack={() => navigate(`/campaign/${id}`)} />
      <div className="menu-scene__vignette" />
      <div className="relative z-10 flex flex-1 flex-col pt-16 sm:pt-20">
        <MenuShell eyebrow={save?.name ?? t("title")} title={t("missions.title")} description={t("missions.description")} layout="stacked" contentWidthClass="max-w-[760px]">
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
              {message && <p role="alert" className="text-sm text-red-200">{message}</p>}
              {board && (
                <>
                  <MissionBoardPanel period="day" entries={board.daily} busy={busy} onClaim={(p, i) => void claim(p, i)} />
                  <p className="-mt-3 text-xs text-white/50">{t("missions.dailyResets")}</p>
                  <MissionBoardPanel period="week" entries={board.weekly} busy={busy} onClaim={(p, i) => void claim(p, i)} />
                  <p className="-mt-3 text-xs text-white/50">{t("missions.weeklyResets", { count: daysUntilNextWeek(now) })}</p>
                </>
              )}
            </div>
          )}
        </MenuShell>
      </div>
    </div>
  );
}
