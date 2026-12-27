import { useMemo } from "react";

import type { PhasingCue } from "../../animation/phasingCues.ts";
import "./phasingDecoration.css";

const TINT = "absolute inset-0 z-20 bg-sky-500/25 mix-blend-screen pointer-events-none rounded-lg";

function PhasingSweep({ direction, durationMs, startedAt }: Pick<PhasingCue, "direction" | "durationMs"> & { startedAt: number }) {
  // A tile can remount when the live board regroups it. Join the same sweep,
  // rather than starting at the top again on the new tile.
  const delay = useMemo(() => Math.min(0, startedAt - performance.now()), [startedAt]);
  const clipPath = direction === "out"
    ? "inset(0 0 calc(100% - var(--permanent-phasing-progress)) 0)"
    : "inset(var(--permanent-phasing-progress) 0 0 0)";
  return (
    <div
      aria-hidden
      className="permanent-phasing-sweep pointer-events-none absolute inset-0 overflow-hidden rounded-lg"
      data-phasing-sweep={direction}
      style={{ animationDuration: `${durationMs}ms`, animationDelay: `${delay}ms` }}
    >
      <div className={TINT} data-phasing-tint style={{ clipPath }} />
      <div className="permanent-phasing-line absolute inset-x-0 z-30" />
    </div>
  );
}

export function PhasingDecoration({ phasedOut, cue }: { phasedOut: boolean; cue?: PhasingCue }) {
  if (cue && cue.startedAt !== null) {
    return <PhasingSweep key={cue.seq} direction={cue.direction} durationMs={cue.durationMs} startedAt={cue.startedAt} />;
  }
  // A queued sweep keeps the tint on the side it is about to leave.
  const tinted = cue ? cue.direction === "in" : phasedOut;
  return tinted ? <div aria-hidden data-phased-out="true" className={TINT} /> : null;
}
