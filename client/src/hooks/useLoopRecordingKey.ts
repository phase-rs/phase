import { useCallback, useEffect, useRef, useState } from "react";
import { gameKeyboardBoundary } from "./gameKeyboardBoundary.ts";

import type { GameState, LoopRecordingKey } from "../adapter/types";
import { dispatchActionForGameSession } from "../game/dispatch";
import { useGameStore } from "../stores/gameStore";
import { preferencesCanBeSent } from "./useGameplayPreferencesSync";
import { getPlayerId } from "./usePlayerId";
import { isSpectatorModeNow } from "./useSpectatorMode";

/** The key that holds a Tournament recording window: ⌘ on Apple platforms, Ctrl elsewhere. */
export function loopRecordingKeyName(): "Meta" | "Control" {
  return /Mac|iPhone|iPad/.test(navigator.platform) ? "Meta" : "Control";
}

/** Sends the local seat's key through the dispatch FIFO; false when nothing may be sent now. */
function sendKey(held: boolean, onSettled: () => void): boolean {
  if (!preferencesCanBeSent() || isSpectatorModeNow()) return false;
  const { adapter, gameSessionGeneration } = useGameStore.getState();
  if (!adapter) return false;
  const key: LoopRecordingKey = held ? { Held: { scope: "AllTurns" } } : "Released";
  void dispatchActionForGameSession(
    { type: "SetLoopRecordingKey", data: { key } },
    adapter,
    gameSessionGeneration,
  ).catch(() => {
    // dispatchAction reports engine failures.
  }).finally(onSettled);
  return true;
}

/**
 * CR 732.2a: under Tournament loop detection, keeps the engine's record of the local seat's
 * loop-recording key in line with the keyboard. The engine decides what the key means.
 */
export function useLoopRecordingKey(): void {
  const gameState = useGameStore((s) => s.gameState);
  const enabled = gameState?.loop_detection?.type === "Tournament";
  const engineHeld = gameState?.loop_keys_held?.[getPlayerId()] === "AllTurns";
  const held = useRef(false);
  const inFlight = useRef(0);
  // The engine state a reconcile last sent against, so a refused send is not repeated.
  const reconciled = useRef<GameState | null>(null);
  const [settled, setSettled] = useState(0);

  const send = useCallback((next: boolean) => {
    const onSettled = () => {
      inFlight.current -= 1;
      setSettled((count) => count + 1);
    };
    if (sendKey(next, onSettled)) inFlight.current += 1;
  }, []);

  useEffect(() => {
    if (!enabled) {
      held.current = false;
      return undefined;
    }
    const name = loopRecordingKeyName();
    // Every edge is sent in order: the engine reads a release and a new press as two holds.
    const edge = (next: boolean) => {
      if (held.current === next) return;
      held.current = next;
      send(next);
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === name && !e.repeat && !gameKeyboardBoundary(e)) edge(true);
    };
    const onKeyUp = (e: KeyboardEvent) => {
      if (e.key === name) edge(false);
    };
    const onBlur = () => edge(false);
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("keyup", onKeyUp);
    window.addEventListener("blur", onBlur);
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("keyup", onKeyUp);
      window.removeEventListener("blur", onBlur);
    };
  }, [enabled, send]);

  useEffect(() => {
    if (!enabled || inFlight.current > 0 || held.current === engineHeld) return;
    if (!gameState || reconciled.current === gameState) return;
    reconciled.current = gameState;
    send(held.current);
  }, [enabled, engineHeld, gameState, settled, send]);
}
