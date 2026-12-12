import { useMemo } from "react";

import {
  useCanActForWaitingState,
  usePerspectivePlayerId,
  usePlayerId,
} from "../hooks/usePlayerId.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { useMultiplayerStore } from "../stores/multiplayerStore.ts";
import {
  priorityPauseThreshold,
  stateDisplayFor,
} from "../viewmodel/stateDisplay.ts";
import type { StateDisplay } from "../viewmodel/stateDisplay.ts";
import {
  priorityPauseClockKey,
  usePriorityPause,
} from "./useRosePriorityLight.ts";

/**
 * Store adapter for the pure `stateDisplayFor()` projection. Every surface
 * that lights a seat, pulses a plate, or words the status pill reads this hook,
 * so the authorities (`usePerspectivePlayerId`, `useCanActForWaitingState`,
 * `usePlayerId`) cannot drift between them.
 *
 * The projection is keyed on the RENDERED perspective (the seat drawn at the
 * bottom); the armed auto-pass mode is keyed on the REAL seat, because the
 * engine stores it under the client that armed it. Under CR 723 turn control
 * those are different players.
 */
export function useStateDisplay(): StateDisplay {
  const gameState = useGameStore((s) => s.gameState);
  const waitingFor = useGameStore((s) => s.waitingFor);
  const gameMode = useGameStore((s) => s.gameMode);
  const isSpectator = useMultiplayerStore((s) => s.isSpectator);
  const perspective = usePerspectivePlayerId();
  const localPlayerId = usePlayerId();
  const canActLocal = useCanActForWaitingState();
  const autoPass = gameState?.auto_pass?.[localPlayerId];
  // The engine publishes the object a reaction-aware Pass turn is held for.
  const passTurnResponseTo = useGameStore((s) => s.viewerInteraction?.passTurnResponseTo ?? null);
  // A replaced game is a new pause: the clock never carries a wait across
  // sessions, even when the same seat holds priority in both.
  const sessionGeneration = useGameStore((s) => s.gameSessionGeneration);
  // An undo to a checkpoint keeps the generation but restores a state whose
  // window count restarts at 0 (runtime-only), so the rewind count is part of
  // the key too: a restored window never inherits a pause.
  const rewindCount = useGameStore((s) => s.rewindCount);

  const base = useMemo(
    () => stateDisplayFor({
      gameState,
      waitingFor,
      perspective,
      canActLocal,
      autoPass,
      passTurnResponseTo,
      actingSeat: localPlayerId,
      spectating: isSpectator || gameMode === "spectate",
    }),
    [
      gameState,
      waitingFor,
      perspective,
      canActLocal,
      autoPass,
      passTurnResponseTo,
      localPlayerId,
      isSpectator,
      gameMode,
    ],
  );
  // An ordinary priority window waits for the one shared clock, whatever tone
  // it presents — rose, emerald or amber. The clock is observed from the
  // stores outside rendering, so this component only reads the answer; a late
  // mount reads the same elapsed pause as the surfaces already showing it.
  const pauseThreshold = priorityPauseThreshold(base);
  const clockKey = pauseThreshold === null
    ? null
    : priorityPauseClockKey(base.prioritySeat, sessionGeneration, gameState, rewindCount);
  const pauseElapsed = usePriorityPause(clockKey, pauseThreshold);
  // No key means nothing to pause on: never strand the chrome unlit.
  const pauseLit = clockKey === null || pauseElapsed;
  return useMemo(
    () => (pauseThreshold !== null && !pauseLit
      ? { ...base, priorityPauseLit: false }
      : base),
    [base, pauseThreshold, pauseLit],
  );
}
