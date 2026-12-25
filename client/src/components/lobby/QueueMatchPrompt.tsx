import { useNavigate } from "react-router";
import { useTranslation } from "react-i18next";

import { useQueueStore } from "../../stores/queueStore";

export function QueueMatchPrompt() {
  const { t } = useTranslation("multiplayer");
  const navigate = useNavigate();
  const status = useQueueStore((s) => s.status);
  const role = useQueueStore((s) => s.role);
  const gameCode = useQueueStore((s) => s.gameCode);
  const accept = useQueueStore((s) => s.acceptMatch);
  const dismiss = useQueueStore((s) => s.dismissMatch);
  if (status !== "matched") return null;
  const ready = role === "host" || (role === "guest" && gameCode !== null);
  const prompt = ready
    ? role === "host"
      ? t("queue.promptHost")
      : t("queue.promptGuest")
    : t("queue.promptWaiting");
  return (
    <div className="fixed inset-x-0 bottom-4 z-50 mx-auto flex max-w-md items-center justify-between gap-3 rounded-xl border border-cyan-400/30 bg-slate-900/95 px-4 py-3 text-sm text-white shadow-xl">
      <span>{prompt}</span>
      <div className="flex gap-2">
        <button
          disabled={!ready}
          onClick={() => {
            const target = accept();
            if (target) navigate(target);
          }}
          className="rounded-lg bg-cyan-500 px-3 py-1 text-xs font-medium text-slate-950 disabled:opacity-40"
        >
          {t("queue.play")}
        </button>
        <button onClick={dismiss} className="rounded-lg px-3 py-1 text-xs text-slate-300 hover:text-white">
          {t("queue.leave")}
        </button>
      </div>
    </div>
  );
}
