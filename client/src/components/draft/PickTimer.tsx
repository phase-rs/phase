import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import { draftViewPresentation, type FifoClock } from "../../adapter/draft-adapter";
import { useMultiplayerDraftStore } from "../../stores/multiplayerDraftStore";

// ── Component ───────────────────────────────────────────────────────────

/**
 * The engine-published clock for this seat. A FIFO view shows its seat's pick
 * clock while drafting and the session's review clock in Review: a `Frozen`
 * clock shows the remaining time it publishes, a `Running` one counts down to
 * its deadline. A legacy view keeps the Competitive pod's pick timer.
 */
export function PickTimer() {
  const timerRemainingMs = useMultiplayerDraftStore((s) => s.timerRemainingMs);
  const podPolicy = useMultiplayerDraftStore((s) => s.view?.pod_policy);
  const fifoClock = useMultiplayerDraftStore((s) => {
    const view = s.view;
    if (view?.flow !== "FifoAsync") return null;
    return draftViewPresentation(view).podPhase === "review" ? view.fifo.state.review_clock : view.fifo.clock;
  });
  // The engine's phase, not the raw status: a paused Review is still Review.
  const isReview = useMultiplayerDraftStore((s) => {
    const view = s.view;
    return view?.flow === "FifoAsync" && draftViewPresentation(view).podPhase === "review";
  });

  if (fifoClock) {
    // Keyed by its deadline, so a new deadline starts from a fresh reading of the time.
    const key = fifoClock.state.type === "Running" ? fifoClock.state.deadline_ms : "frozen";
    return <FifoClockDisplay key={key} clock={fifoClock} review={isReview} />;
  }
  if (timerRemainingMs === null || podPolicy !== "Competitive") return null;
  return <TimerDisplay remainingMs={timerRemainingMs} review={false} />;
}

function FifoClockDisplay({ clock, review }: { clock: FifoClock; review: boolean }) {
  const deadline = clock.state.type === "Running" ? clock.state.deadline_ms : null;
  const [now, setNow] = useState(() => Date.now());

  useEffect(() => {
    if (deadline === null) return;
    const interval = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(interval);
  }, [deadline]);

  const remainingMs = clock.state.type === "Running"
    ? Math.max(0, clock.state.deadline_ms - now)
    : clock.state.remaining_ms;
  return <TimerDisplay remainingMs={remainingMs} review={review} />;
}

function TimerDisplay({ remainingMs, review }: { remainingMs: number; review: boolean }) {
  const { t } = useTranslation("draft");
  const seconds = Math.ceil(remainingMs / 1000);
  const isWarning = remainingMs <= 10_000;

  return (
    <div className="flex items-center justify-center gap-2 rounded-[16px] border border-white/10 bg-black/18 px-4 py-2 backdrop-blur-md">
      <span className="text-[0.68rem] uppercase tracking-[0.18em] text-white/40">
        {review ? t("pickTimer.review") : t("pickTimer.label")}
      </span>
      <span
        className={`text-2xl font-bold tabular-nums ${isWarning ? "animate-pulse text-red-400" : "text-white"}`}
      >
        {t("pickTimer.seconds", { count: seconds })}
      </span>
    </div>
  );
}
