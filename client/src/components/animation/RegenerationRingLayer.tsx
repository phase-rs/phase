import { useSyncExternalStore } from "react";
import {
  getRegenerationRingsSnapshot,
  subscribeRegenerationRings,
} from "../../animation/regenerationRings.ts";
import { RegenerationRing } from "./RegenerationRing.tsx";

/** Regeneration rings and chips in the game overlay, above the board. */
export function RegenerationRingLayer({ reduceMotion }: { reduceMotion: boolean }) {
  const cues = useSyncExternalStore(
    subscribeRegenerationRings,
    getRegenerationRingsSnapshot,
    getRegenerationRingsSnapshot,
  );
  if (cues.length === 0) return null;
  return (
    <div
      aria-hidden="true"
      style={{ position: "fixed", inset: 0, pointerEvents: "none", zIndex: 46 }}
    >
      {cues.map((cue) => (
        <RegenerationRing key={cue.key} cue={cue} reduceMotion={reduceMotion} />
      ))}
    </div>
  );
}
