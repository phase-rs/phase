import { useLayoutEffect, type RefObject } from "react";

import type { GameObject } from "../../adapter/types.ts";
import { takeCardLanding } from "../../animation/cardLanding.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import "./commanderReturn.css";

/** The destination claims the return before its first committed paint. */
export function useCommanderReturnTile(ref: RefObject<HTMLElement | null>, commander?: GameObject): void {
  useLayoutEffect(() => {
    if (!ref.current || !commander?.is_commander) return;
    const { gameSessionGeneration, lastCommittedSeq } = useGameStore.getState();
    takeCardLanding(commander.id, commander.incarnation ?? 0, gameSessionGeneration, lastCommittedSeq, ref.current);
  }, [ref, commander]);
}
