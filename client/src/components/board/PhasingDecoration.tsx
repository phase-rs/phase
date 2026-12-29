import { useMemo } from "react";

import type { PhasingCue } from "../../animation/phasingCues.ts";
import "./phasingDecoration.css";

export function PhasingDecoration({ phasedOut, cue }: { phasedOut: boolean; cue?: PhasingCue }) {
  const running = cue && cue.startedAt !== null ? cue : undefined;
  const startedAt = running?.startedAt ?? null;
  // All faces in the batch share the same clock, even if they commit later.
  const delay = useMemo(() => startedAt === null ? 0 : Math.min(0, startedAt - performance.now()), [startedAt]);
  if (!phasedOut && !cue) return null;

  return (
    <div
      key={cue?.seq}
      aria-hidden
      className={`pointer-events-none absolute inset-0 overflow-hidden rounded-lg${phasedOut ? " permanent-phasing-tinted" : ""}`}
      data-phased-out={!running && (cue ? cue.direction === "in" : phasedOut) ? true : undefined}
      data-phasing-waiting={running ? undefined : cue?.direction}
      data-phasing-sweep={running?.direction}
      style={running ? { animationDuration: `${running.durationMs}ms`, animationDelay: `${delay}ms` } : undefined}
    />
  );
}
