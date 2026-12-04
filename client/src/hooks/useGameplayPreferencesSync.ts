import { useEffect } from "react";

import type {
  EngineAdapter,
  PhaseStop,
  PriorityPassingMode,
} from "../adapter/types";
import { dispatchActionForGameSession } from "../game/dispatch";
import { isAuthorityRemote, useGameStore } from "../stores/gameStore";
import { usePreferencesStore } from "../stores/preferencesStore";
import { useUiStore } from "../stores/uiStore";

/**
 * The mode the engine must hold for this player.
 *
 * CR 117.1: Full Control is a standing refusal to give up any priority window,
 * so it has to be engine state, not a frontend flag. An auto-pass session
 * another player installed (Resolve All) is driven inside the engine's own
 * priority loop and never consults a client, so a purely local toggle could not
 * stop it. It stays a per-session `uiStore` toggle in the UI — this only
 * projects it onto the synced preference while it is on.
 */
function effectivePriorityPassingMode(): PriorityPassingMode {
  return useUiStore.getState().fullControl
    ? "FullControl"
    : usePreferencesStore.getState().priorityPassingMode;
}

type LastSent = {
  adapter: EngineAdapter;
  generation: number;
  /**
   * The store's `rewindCount` when these values were sent. A restore (undo, a
   * debug restore that keeps the game, an approved takeback) puts back an
   * engine state from before some of them, without starting a new session, and
   * may overtake one still in flight or queued. So what was sent before a
   * rewind no longer counts as held, and the sync sends it again onto the
   * restored game.
   */
  rewind: number;
  stops?: readonly PhaseStop[];
  mode?: PriorityPassingMode;
  /** Un-card actions opt-in last sent; absent means the engine default (off). */
  unCardActions?: boolean;
};

// Module-scoped so React StrictMode remounts cannot resend preferences for the
// same live engine lifecycle. `gameSessionGeneration` is monotonically unique,
// so a genuine init/resume/reset always invalidates this cache even when both
// the adapter object and game id are reused.
let lastSent: LastSent | null = null;
let syncRequested = false;
let syncInFlight = false;

function phaseStopsEqual(a: readonly PhaseStop[], b: readonly PhaseStop[]): boolean {
  return a.length === b.length
    && a.every((value, index) =>
      value.phase === b[index]?.phase && value.scope === b[index]?.scope,
    );
}

function isCurrentSession(adapter: EngineAdapter, generation: number, rewind: number): boolean {
  const game = useGameStore.getState();
  return (
    game.adapter === adapter
    && game.gameSessionGeneration === generation
    && game.rewindCount === rewind
    && game.gameState !== null
  );
}

function successfulSendFor(adapter: EngineAdapter, generation: number, rewind: number): LastSent {
  if (lastSent?.adapter === adapter && lastSent.generation === generation && lastSent.rewind === rewind) {
    return lastSent;
  }
  return { adapter, generation, rewind };
}

async function drainGameplayPreferenceSync(): Promise<void> {
  if (syncInFlight) return;
  syncInFlight = true;

  try {
    while (syncRequested) {
      syncRequested = false;

      const {
        adapter,
        gameSessionGeneration: generation,
        // Read before anything is sent: a send a restore overtakes is then
        // recorded under the count from before that restore, and sent again.
        rewindCount: rewind,
        gameState,
        gameMode,
        pendingUndoId,
        viewerInteraction,
      } = useGameStore.getState();
      if (!adapter || !gameState) continue;
      if (adapter.mutateLocal && !isAuthorityRemote(gameMode) && pendingUndoId !== null) continue;
      // The engine refuses preference changes while a shortcut offer is open; the commit that
      // closes it re-runs this sync.
      if (viewerInteraction?.waitingForKind.preferencesFrozen) continue;

      const stops = usePreferencesStore.getState().phaseStops;
      const mode = effectivePriorityPassingMode();
      const sent = successfulSendFor(adapter, generation, rewind);

      if (!sent.stops || !phaseStopsEqual(sent.stops, stops)) {
        try {
          const outcome = await dispatchActionForGameSession(
            { type: "SetPhaseStops", data: { stops: [...stops] } },
            adapter,
            generation,
          );
          if (outcome !== "applied") continue;
        } catch {
          // dispatchAction reports engine failures. Leave this value unsent so
          // the next store notification can retry it.
          continue;
        }

        const currentStops = usePreferencesStore.getState().phaseStops;
        if (isCurrentSession(adapter, generation, rewind) && phaseStopsEqual(currentStops, stops)) {
          lastSent = {
            ...successfulSendFor(adapter, generation, rewind),
            stops: stops.slice(),
          };
        } else {
          syncRequested = true;
          continue;
        }
      }

      if (!isCurrentSession(adapter, generation, rewind)) {
        syncRequested = true;
        continue;
      }

      const currentMode = effectivePriorityPassingMode();
      if (currentMode !== mode) {
        syncRequested = true;
        continue;
      }

      const modeSent = successfulSendFor(adapter, generation, rewind);
      if (modeSent.mode !== mode) {
        try {
          const outcome = await dispatchActionForGameSession(
            { type: "SetPriorityPassingMode", data: { mode } },
            adapter,
            generation,
          );
          if (outcome !== "applied") continue;
        } catch {
          // As above, a rejected dispatch must remain retryable.
          continue;
        }

        if (
          isCurrentSession(adapter, generation, rewind)
          && effectivePriorityPassingMode() === mode
        ) {
          lastSent = { ...successfulSendFor(adapter, generation, rewind), mode };
        } else {
          syncRequested = true;
          continue;
        }
      }

      // Un-card actions (silver-border sets): the engine prompts and offers
      // nothing to a player who has not opted in, so the opt-in is engine state.
      // Explicitly synchronize the preference whenever it has not yet been sent
      // for this session, ensuring a resumed session with un-card actions enabled
      // honors an off preference.
      const unCardActions = usePreferencesStore.getState().unCardActionsEnabled;
      if (unCardActions !== successfulSendFor(adapter, generation, rewind).unCardActions) {
        try {
          const outcome = await dispatchActionForGameSession(
            { type: "UnAction", data: { action: { type: "SetEnabled", data: { enabled: unCardActions } } } },
            adapter,
            generation,
          );
          if (outcome !== "applied") continue;
        } catch {
          // As above, a rejected dispatch must remain retryable.
          continue;
        }

        if (
          isCurrentSession(adapter, generation, rewind)
          && usePreferencesStore.getState().unCardActionsEnabled === unCardActions
        ) {
          lastSent = { ...successfulSendFor(adapter, generation, rewind), unCardActions };
        } else {
          syncRequested = true;
        }
      }
    }
  } finally {
    syncInFlight = false;
    // A notification can land after the loop condition but before the flag is
    // cleared. Make sure that request is not stranded.
    if (syncRequested) void drainGameplayPreferenceSync();
  }
}

function sendGameplayPreferences(): void {
  syncRequested = true;
  void drainGameplayPreferenceSync();
}

/** Push engine-owned gameplay preferences once per game lifecycle and whenever
 * either preference changes. Mount exactly once in `GameProvider`. */
export function useGameplayPreferencesSync(): void {
  useEffect(() => {
    const unsubGame = useGameStore.subscribe(
      (state) => [
        state.adapter,
        state.gameSessionGeneration,
        state.gameState !== null,
        state.engineCommitEpoch,
        state.rewindCount,
        state.pendingUndoId,
      ] as const,
      sendGameplayPreferences,
      { fireImmediately: true },
    );
    const unsubPreferences = usePreferencesStore.subscribe(sendGameplayPreferences);
    // Full Control lives in `uiStore` (a per-session toggle, not a persisted
    // preference), so it needs its own subscription to reach the engine.
    // `uiStore` is a plain zustand store with no `subscribeWithSelector`
    // middleware, so the selector overload is unavailable — hence the explicit
    // previous-value guard, which also keeps unrelated UI state changes from
    // re-dispatching the preference.
    let lastFullControl = useUiStore.getState().fullControl;
    const unsubFullControl = useUiStore.subscribe((state) => {
      if (state.fullControl === lastFullControl) return;
      lastFullControl = state.fullControl;
      sendGameplayPreferences();
    });

    return () => {
      unsubGame();
      unsubPreferences();
      unsubFullControl();
    };
  }, []);
}
