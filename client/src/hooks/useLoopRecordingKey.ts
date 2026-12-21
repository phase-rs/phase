import { useEffect, useRef, useState } from "react";

import { dispatchActionForGameSession } from "../game/dispatch";
import { useGameStore } from "../stores/gameStore";
import { preferencesCanBeSent } from "./useGameplayPreferencesSync";
import { getPlayerId } from "./usePlayerId";
import { isSpectatorModeNow } from "./useSpectatorMode";

/** The key that holds a Tournament recording window: ⌘ on Apple platforms, Ctrl elsewhere. */
export function loopRecordingKeyName(): "Meta" | "Control" {
  return /Mac|iPhone|iPad/.test(navigator.platform) ? "Meta" : "Control";
}

/**
 * CR 732.2a: under Tournament loop detection, keeps the engine's record of the local seat's
 * loop-recording key in line with the keyboard. The engine decides what the key means.
 */
export function useLoopRecordingKey(): void {
  const gameState = useGameStore((s) => s.gameState);
  const enabled = gameState?.loop_detection?.type === "Tournament";
  const engineHeld = gameState?.loop_keys_held?.includes(getPlayerId()) ?? false;
  const [held, setHeld] = useState(false);
  const [settled, setSettled] = useState(0);
  const inFlight = useRef(false);
  const latestHeld = useRef(held);

  useEffect(() => {
    latestHeld.current = held;
  }, [held]);

  useEffect(() => {
    if (!enabled) {
      setHeld(false);
      return undefined;
    }
    const name = loopRecordingKeyName();
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === name && !e.repeat) setHeld(true);
    };
    const onKeyUp = (e: KeyboardEvent) => {
      if (e.key === name) setHeld(false);
    };
    const onBlur = () => setHeld(false);
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("keyup", onKeyUp);
    window.addEventListener("blur", onBlur);
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("keyup", onKeyUp);
      window.removeEventListener("blur", onBlur);
    };
  }, [enabled]);

  useEffect(() => {
    if (!enabled || held === engineHeld || inFlight.current) return;
    if (!preferencesCanBeSent() || isSpectatorModeNow()) return;
    const { adapter, gameSessionGeneration } = useGameStore.getState();
    if (!adapter) return;
    inFlight.current = true;
    void dispatchActionForGameSession(
      { type: "SetLoopRecordingKey", data: { key: held ? "Held" : "Released" } },
      adapter,
      gameSessionGeneration,
    ).finally(() => {
      inFlight.current = false;
      // A key change made while this send was in flight found the effect blocked.
      if (latestHeld.current !== held) setSettled((count) => count + 1);
    });
  }, [enabled, held, engineHeld, gameState, settled]);
}
