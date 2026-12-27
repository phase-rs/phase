import { useMemo } from "react";

import type { PhasingCue } from "../../animation/phasingCues.ts";
import "./phasingDecoration.css";

const TINT = "absolute inset-0 z-20 bg-sky-500/25 mix-blend-screen pointer-events-none rounded-lg";

function PhasingSweep({ direction, durationMs, startedAt }: Pick<PhasingCue, "direction" | "durationMs"> & { startedAt: number }) {
  // A tile can remount when the live board regroups it. Join the same sweep,
  // rather than starting at the top again on the new tile.
  const delay = useMemo(() => Math.min(0, startedAt - performance.now()), [startedAt]);
  return (
    <div
      aria-hidden
      className="permanent-phasing-sweep pointer-events-none absolute inset-0 overflow-hidden rounded-lg"
      data-phasing-sweep={direction}
      style={{ animationDuration: `${durationMs}ms`, animationDelay: `${delay}ms` }}
    >
      <div className={TINT} data-phasing-tint />
      <div className="permanent-phasing-line absolute inset-x-0 z-30" />
    </div>
  );
}

export function PhasingDecoration({ phasedOut, cue }: { phasedOut: boolean; cue?: PhasingCue }) {
  if (cue && cue.startedAt !== null) {
    return <PhasingSweep key={cue.seq} direction={cue.direction} durationMs={cue.durationMs} startedAt={cue.startedAt} />;
  }
  return phasedOut || cue?.startedAt === null ? <div aria-hidden data-phased-out="true" className={TINT} /> : null;
}
