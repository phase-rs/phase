import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import { draftViewPresentation, type DraftPlayerView, type FifoClock } from "../../adapter/draft-adapter";
import { nativeDraftServerNowMs } from "../../adapter/server-draft-adapter";
import { useMultiplayerDraftStore } from "../../stores/multiplayerDraftStore";

// ── Component ───────────────────────────────────────────────────────────

/**
 * The engine-published clock for this seat. A FIFO view shows its seat's pick
 * clock while drafting and the session's review clock in Review: a `Frozen`
 * clock shows the remaining time it publishes, a `Running` one counts down to
 * its deadline. A server-hosted view counts down from the server's clock
 * reading published with it (`nativeDraftServerNowMs`), so the device's wall
 * clock never moves it; a view with no reading counts down by the wall clock.
 * A legacy view keeps the Competitive pod's pick timer.
 */
export function PickTimer() {
  const timerRemainingMs = useMultiplayerDraftStore((s) => s.timerRemainingMs);
  const view = useMultiplayerDraftStore((s) => s.view);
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

  if (fifoClock && view) {
    // Keyed by its deadline, so a new deadline starts from a fresh reading of the time.
    const key = fifoClock.state.type === "Running" ? fifoClock.state.deadline_ms : "frozen";
    return <FifoClockDisplay key={key} clock={fifoClock} view={view} review={isReview} />;
  }
  if (timerRemainingMs === null || podPolicy !== "Competitive") return null;
  return <TimerDisplay remainingMs={timerRemainingMs} review={false} />;
}

/** The device's wall clock and its monotonic clock, read together. */
function readDeviceClocks(): { wall: number; mono: number } {
  return { wall: Date.now(), mono: performance.now() };
}

function FifoClockDisplay({ clock, view, review }: { clock: FifoClock; view: DraftPlayerView; review: boolean }) {
  const deadline = clock.state.type === "Running" ? clock.state.deadline_ms : null;
  const [now, setNow] = useState(readDeviceClocks);

  useEffect(() => {
    if (deadline === null) return;
    const interval = setInterval(() => setNow(readDeviceClocks()), 1000);
    return () => clearInterval(interval);
  }, [deadline]);

  // A frozen clock's published remaining time is authoritative: no reading applies.
  const remainingMs = clock.state.type === "Running"
    ? Math.max(0, clock.state.deadline_ms - (nativeDraftServerNowMs(view, now.mono) ?? now.wall))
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
