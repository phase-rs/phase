import { useEffect } from "react";
import { useNavigate } from "react-router";
import { useTranslation } from "react-i18next";

import type { GameFormat } from "../../adapter/types";
import { FORMAT_DEFAULTS, useMultiplayerStore } from "../../stores/multiplayerStore";
import { STATIC_QUEUE_FORMATS, rotatingQueueFormat } from "../../data/queueRotation";
import { launchAiGame } from "../../services/aiGameLaunch";
import { useQueueStore } from "../../stores/queueStore";

interface QueuePanelProps {
  enabled: boolean;
  onPlay: (format: GameFormat, originUrl: string) => void;
}

const EMPTY_COUNTS: Record<string, number> = {};

export function QueuePanel({ enabled, onPlay }: QueuePanelProps) {
  const { t } = useTranslation("multiplayer");
  const navigate = useNavigate();
  const originUrl = useMultiplayerStore((s) => s.hostingServer);
  const status = useQueueStore((s) => s.status);
  const format = useQueueStore((s) => s.format);
  const counts = useQueueStore((s) =>
    originUrl ? (s.countsByServer[originUrl] ?? EMPTY_COUNTS) : EMPTY_COUNTS,
  );
  const leave = useQueueStore((s) => s.leave);
  const watchCounts = useQueueStore((s) => s.watchCounts);
  useEffect(() => {
    if (!originUrl) return;
    return watchCounts(originUrl);
  }, [originUrl, watchCounts]);
  if (!enabled || !originUrl) return null;
  const rotating = rotatingQueueFormat();
  const formats = [...STATIC_QUEUE_FORMATS, rotating];
  return (
    <section className="mb-4 w-full max-w-3xl rounded-[10px] border border-white/10 bg-black/20 p-4">
      <div className="mb-2 flex items-center justify-between">
        <h2 className="text-sm font-medium text-white">{t("queue.title")}</h2>
        {status !== "idle" && (
          <button onClick={leave} className="text-xs text-slate-400 hover:text-white">
            {t("queue.leave")}
          </button>
        )}
      </div>
      <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
        {formats.map((f) => {
          const isRotating = f === rotating;
          const waiting = counts[f] ?? 0;
          const active = status !== "idle" && format === f;
          return (
            <button
              key={`${f}-${isRotating ? "rot" : "static"}`}
              disabled={status !== "idle" && !active}
              onClick={() => (active ? leave() : onPlay(f, originUrl))}
              className="rounded-lg border border-white/10 bg-white/[0.03] px-3 py-2 text-left text-xs text-slate-200 hover:bg-white/[0.08] disabled:opacity-40"
            >
              <div className="font-medium">{f}</div>
              <div className="text-[0.65rem] text-slate-400">
                {isRotating ? t("queue.rotating") : t("queue.static")} · {waiting}{" "}
                {t("queue.waiting")}
              </div>
            </button>
          );
        })}
      </div>
      {status === "queued" && format && (
        <button
          onClick={() =>
            launchAiGame(navigate, {
              formatConfig: { ...FORMAT_DEFAULTS[format], max_players: 2 },
              resume: {
                difficulty: "Medium",
                aiSeats: [{ difficulty: "Medium", deckId: null, deckName: null }],
              },
              query: `difficulty=Medium&format=${format}&players=2&match=bo1&source=queue`,
            })
          }
          className="mt-3 rounded-lg border border-cyan-400/20 bg-cyan-500/10 px-3 py-1.5 text-xs text-cyan-100 hover:bg-cyan-500/20"
        >
          {t("queue.playAiWhileWaiting")}
        </button>
      )}
    </section>
  );
}
