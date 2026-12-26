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
  // No wrapper: each ring stacks by itself, at the height its card needs.
  return (
    <>
      {cues.map((cue) => (
        <RegenerationRing key={cue.key} cue={cue} reduceMotion={reduceMotion} />
      ))}
    </>
  );
}
