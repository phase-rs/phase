import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";

import { useGameStore } from "../stores/gameStore";
import type { CampaignLaunch } from "./core/launch";
import { collectMatchStats, type CampaignGameEvent } from "./core/matchStats";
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

  useEffect(() => {
    if (!over || started.current) return;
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
  }, [over, launch.saveId, launch.matchId]);

  if (!settled) return null;
  return (
    <div className="pointer-events-none fixed inset-x-0 bottom-6 z-[60] flex justify-center">
      <button
        type="button"
        onClick={() => navigate(`/campaign/${launch.saveId}/quick?result=${launch.matchId}`)}
        className="pointer-events-auto rounded-lg border border-amber-300/60 bg-amber-500/90 px-5 py-2 text-sm font-semibold text-black shadow-lg hover:bg-amber-400"
      >
        {t("quick.viewResult")}
      </button>
    </div>
  );
}
