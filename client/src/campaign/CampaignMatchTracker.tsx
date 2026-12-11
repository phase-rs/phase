import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";

import { useGameStore } from "../stores/gameStore";
import type { CampaignLaunch } from "./core/launch";
import { CampaignObjectivesLive } from "./CampaignObjectivesList";
import { collectMatchStats, type CampaignGameEvent } from "./core/matchStats";
import { LIMITED_STARTING_LIFE } from "./config/campaignConfig";
import { useCampaignStore } from "./store/campaignStore";

/** In an AI game the human always sits in seat 0. */
const LOCAL_SEAT = 0;

/**
 * Rendered next to a campaign quick match. When the engine reports `GameOver`
 * it settles the match once (gold, history), then offers the way to the
 * campaign's result screen. A draw counts as a loss, like leaving the game.
 */
export function CampaignMatchTracker({ launch }: { launch: CampaignLaunch }) {
  const { t } = useTranslation("campaign");
  const navigate = useNavigate();
  const over = useGameStore((s) => s.waitingFor?.type === "GameOver");
  const started = useRef(false);
  const [settled, setSettled] = useState(false);
  const training = launch.training === true;
  const resultPath = training
    ? `/campaign/${launch.saveId}/training`
    : launch.tournament
      ? `/campaign/${launch.saveId}/tournament`
      : `/campaign/${launch.saveId}/quick?result=${launch.matchId}`;
  const objectives = useCampaignStore((s) => s.saves.find((x) => x.id === launch.saveId)?.activeMatch?.objectives);
  const events = useGameStore((s) => s.eventHistory);
  const life = useGameStore((s) => s.gameState?.players.find((p) => p.id === LOCAL_SEAT)?.life);
  const liveStats = useMemo(
    () => collectMatchStats(events as readonly CampaignGameEvent[], LOCAL_SEAT, life ?? LIMITED_STARTING_LIFE),
    [events, life],
  );

  // The save is read from storage when the game page is opened straight (reload, resume).
  useEffect(() => {
    const store = useCampaignStore.getState();
    if (store.status === "idle") void store.hydrate();
  }, []);

  useEffect(() => {
    // A training match is never settled: nothing of it reaches the save.
    if (training || !over || started.current) return;
    started.current = true;
    const state = useGameStore.getState();
    const winner = state.waitingFor?.type === "GameOver" ? state.waitingFor.data.winner : null;
    const finalLife = state.gameState?.players.find((p) => p.id === LOCAL_SEAT)?.life ?? 0;
    const stats = collectMatchStats(state.eventHistory as readonly CampaignGameEvent[], LOCAL_SEAT, finalLife);
    void (async () => {
      const store = useCampaignStore.getState();
      if (store.status === "idle") await store.hydrate();
      try {
        await useCampaignStore.getState().settleMatch(launch.saveId, {
          matchId: launch.matchId,
          result: winner === LOCAL_SEAT ? "win" : "loss",
          abandoned: false,
          stats,
        });
        setSettled(true);
      } catch (cause) {
        console.error("[campaign] could not settle the match:", cause);
        started.current = false;
      }
    })();
  }, [over, training, launch.saveId, launch.matchId]);

  if (training) {
    if (!over) return null;
    return (
      <div className="pointer-events-none fixed inset-x-0 bottom-6 z-[60] flex justify-center">
        <button
          type="button"
          onClick={() => navigate(resultPath)}
          className="pointer-events-auto rounded-lg border border-amber-300/60 bg-amber-500/90 px-5 py-2 text-sm font-semibold text-black shadow-lg hover:bg-amber-400"
        >
          {t("training.back")}
        </button>
      </div>
    );
  }

  if (!settled) {
    if (!objectives || objectives.length === 0 || over) return null;
    return (
      <div className="pointer-events-none fixed bottom-24 left-3 z-[40]">
        <CampaignObjectivesLive objectives={objectives} stats={liveStats} />
      </div>
    );
  }
  return (
    <div className="pointer-events-none fixed inset-x-0 bottom-6 z-[60] flex justify-center">
      <button
        type="button"
        onClick={() => navigate(resultPath)}
        className="pointer-events-auto rounded-lg border border-amber-300/60 bg-amber-500/90 px-5 py-2 text-sm font-semibold text-black shadow-lg hover:bg-amber-400"
      >
        {t(launch.tournament ? "tournament.viewResult" : "quick.viewResult")}
      </button>
    </div>
  );
}
