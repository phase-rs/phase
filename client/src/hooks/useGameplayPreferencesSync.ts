import { useEffect } from "react";

import type {
  EngineAdapter,
  PhaseStop,
  StandingPriorityMode,
} from "../adapter/types";
import { dispatchActionForGameSession } from "../game/dispatch";
import { autoPassPickOutlivedItsTurn } from "../stores/effectivePriorityPassingMode";
import { currentEngineClaim, isEngineRecovering } from "../stores/engineRecoveryGate";
import { isAuthorityRemote, useGameStore } from "../stores/gameStore";
import { usePreferencesStore } from "../stores/preferencesStore";
import { getPlayerId } from "./usePlayerId";

type LastSent = {
  adapter: EngineAdapter;
  generation: number;
  claim: number;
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
  /** The base mode (the saved preference) last sent. */
  mode?: StandingPriorityMode;
  /** Un-card actions opt-in last sent; absent means the engine default (off). */
  unCardActions?: boolean;
};

// Module-scoped so React StrictMode remounts cannot resend preferences for the
// same live engine lifecycle. `gameSessionGeneration` is monotonically unique,
// so a genuine init/resume/reset always invalidates this cache even when both
// the adapter object and game id are reused. A restore of a checkpoint keeps
// the generation but replaces the engine's state with a saved one whose
// preferences may differ, so the engine claim is part of the key too.
let lastSent: LastSent | null = null;
let syncRequested = false;
let syncInFlight = false;

function phaseStopsEqual(a: readonly PhaseStop[], b: readonly PhaseStop[]): boolean {
  return a.length === b.length
    && a.every((value, index) =>
      value.phase === b[index]?.phase && value.scope === b[index]?.scope,
    );
}

function isCurrentSession(adapter: EngineAdapter, generation: number, claim: number, rewind: number): boolean {
  const game = useGameStore.getState();
  return (
    game.adapter === adapter
    && game.gameSessionGeneration === generation
    && currentEngineClaim() === claim
    && game.rewindCount === rewind
    && game.gameState !== null
  );
}

function successfulSendFor(adapter: EngineAdapter, generation: number, claim: number, rewind: number): LastSent {
  if (lastSent?.adapter === adapter && lastSent.generation === generation && lastSent.claim === claim && lastSent.rewind === rewind) {
    return lastSent;
  }
  return { adapter, generation, claim, rewind };
}

/** Whether the engine takes a preference action from this client right now. */
function preferencesCanBeSent(): boolean {
  const game = useGameStore.getState();
  const { adapter, gameState, gameMode, pendingUndoId, viewerInteraction } = game;
  if (!adapter || !gameState || isEngineRecovering(game)) return false;
  if (adapter.mutateLocal && !isAuthorityRemote(gameMode) && pendingUndoId !== null) return false;
  // The engine refuses preference changes while a shortcut offer is open; the commit that
  // closes it re-runs this sync.
  return !viewerInteraction?.waitingForKind.preferencesFrozen;
}

function dropStalePriorityModeRequest(): void {
  const { priorityModeRequest, gameSessionGeneration } = useGameStore.getState();
  if (priorityModeRequest && priorityModeRequest.generation !== gameSessionGeneration) {
    useGameStore.setState({ priorityModeRequest: null });
  }
}

/**
 * Send the player's one-shot priority pick, once. It is marked sent before the
 * hand-off and dropped whatever the dispatch returns or throws: the engine may
 * have applied it and already ended it, so it is never restored. Two picks are
 * kept:
 *
 * - A base-mode pick that an Undo took off the queue before the engine saw it is
 *   put back, since the Undo carried the Auto-pass it was ending into the restored
 *   game. It is sent again once the restore settles, unless a newer pick replaced
 *   it meanwhile. An Auto-pass pick is never put back: the player did not choose
 *   it again after the Undo.
 * - An Auto-pass pick is sent after its base mode when the sync has not yet put
 *   that mode on the engine (it holds its write while an Auto-pass is live), so a
 *   base mode picked just before it is the one the engine returns to.
 *
 * A newer pick is another object, which survives for the next pass. An Auto-pass
 * pick made on a turn that has since ended is dropped unsent: the owner's next
 * turn began, so it would be installed after that turn's expiry.
 */
async function sendPriorityModeRequest(adapter: EngineAdapter, generation: number): Promise<void> {
  const request = useGameStore.getState().priorityModeRequest;
  if (!request || request.sent || request.generation !== generation) return;
  if (autoPassPickOutlivedItsTurn()) {
    useGameStore.setState({ priorityModeRequest: null });
    return;
  }
  const handedOff = { ...request, sent: true };
  const claim = currentEngineClaim();
  const rewind = useGameStore.getState().rewindCount;
  useGameStore.setState({ priorityModeRequest: handedOff });
  let putBack = false;
  try {
    if (handedOff.mode === "AutoPass" && handedOff.base !== undefined
      && successfulSendFor(adapter, generation, claim, rewind).mode !== handedOff.base) {
      const baseApplied = await dispatchActionForGameSession(
        { type: "SetPriorityPassingMode", data: { mode: handedOff.base } },
        adapter,
        generation,
      );
      // The base write waited its turn behind a pass that may have crossed the
      // boundary this pick was made for: look again before installing Auto-pass.
      if (!baseApplied || autoPassPickOutlivedItsTurn()) return;
      if (isCurrentSession(adapter, generation, claim, rewind)) {
        lastSent = { ...successfulSendFor(adapter, generation, claim, rewind), mode: handedOff.base };
      }
    }
    const applied = await dispatchActionForGameSession(
      { type: "SetPriorityPassingMode", data: { mode: handedOff.mode } },
      adapter,
      generation,
    );
    // The engine now holds an acknowledged base mode, so the sync's record of
    // what it holds must say so: a preference that moved back meanwhile (Reset
    // All) is then sent again instead of looking already sent.
    if (applied && handedOff.mode !== "AutoPass" && isCurrentSession(adapter, generation, claim, rewind)) {
      lastSent = { ...successfulSendFor(adapter, generation, claim, rewind), mode: handedOff.mode };
    }
    // Not applied while an Undo ran: the Undo took this pick off the queue and
    // carried the engine's live Auto-pass into the restored game.
    const undone = useGameStore.getState().pendingUndoId !== null
      || useGameStore.getState().rewindCount !== rewind;
    putBack = !applied && undone && handedOff.mode !== "AutoPass" && !handedOff.putBack
      && useGameStore.getState().priorityModeRequest === handedOff;
  } catch {
    // dispatchAction reports engine failures.
  } finally {
    if (putBack) {
      useGameStore.setState({ priorityModeRequest: { ...handedOff, sent: false, putBack: true } });
    } else if (useGameStore.getState().priorityModeRequest === handedOff) {
      useGameStore.setState({ priorityModeRequest: null });
    }
  }
}

async function drainGameplayPreferenceSync(): Promise<void> {
  if (syncInFlight) return;
  syncInFlight = true;

  try {
    while (syncRequested) {
      syncRequested = false;
      dropStalePriorityModeRequest();

      const {
        adapter,
        gameSessionGeneration: generation,
        // Read before anything is sent: a send a restore overtakes is then
        // recorded under the count from before that restore, and sent again.
        rewindCount: rewind,
      } = useGameStore.getState();
      if (!adapter || !preferencesCanBeSent()) continue;

      // What this pass sends is recorded against the claim it began under: a
      // takeover while it awaits leaves the record unmatched, and the next
      // commit sends again.
      const claim = currentEngineClaim();
      const stops = usePreferencesStore.getState().phaseStops;
      const mode = usePreferencesStore.getState().priorityPassingMode;
      const sent = successfulSendFor(adapter, generation, claim, rewind);

      if (!sent.stops || !phaseStopsEqual(sent.stops, stops)) {
        let applied: boolean;
        try {
          applied = await dispatchActionForGameSession(
            { type: "SetPhaseStops", data: { stops: [...stops] } },
            adapter,
            generation,
          );
        } catch {
          // dispatchAction reports engine failures. Leave this value unsent so
          // the next store notification can retry it.
          continue;
        }
        // Skipped (an undo or a recovery was running): not sent. The commit
        // that ends it notifies the sync again.
        if (!applied) continue;

        // The engine now holds `stops`, whatever the selection did while the
        // send was in flight: record what was applied, then reconcile with the
        // latest selection on the next pass. Skipping the record would let a
        // selection that returned to the cached value look already sent.
        if (isCurrentSession(adapter, generation, claim, rewind)) {
          lastSent = {
            ...successfulSendFor(adapter, generation, claim, rewind),
            stops: stops.slice(),
          };
          if (!phaseStopsEqual(usePreferencesStore.getState().phaseStops, stops)) {
            syncRequested = true;
            continue;
          }
        } else {
          syncRequested = true;
          continue;
        }
      }

      if (!isCurrentSession(adapter, generation, claim, rewind)) {
        syncRequested = true;
        continue;
      }

      if (usePreferencesStore.getState().priorityPassingMode !== mode) {
        syncRequested = true;
        continue;
      }

      // A live engine Auto-pass stays: send nothing and record nothing, so the
      // first commit after it ends sends the preference of that moment.
      const engineHoldsAutoPass =
        useGameStore.getState().gameState?.priority_passing_modes?.[getPlayerId()] === "AutoPass";
      const modeSent = successfulSendFor(adapter, generation, claim, rewind);
      if (!engineHoldsAutoPass && modeSent.mode !== mode) {
        let applied: boolean;
        try {
          applied = await dispatchActionForGameSession(
            { type: "SetPriorityPassingMode", data: { mode } },
            adapter,
            generation,
          );
        } catch {
          // As above, a rejected dispatch must remain retryable.
          continue;
        }
        if (!applied) continue;

        // As for the stops: the engine applied `mode`, so record it for this
        // session even when the selection has moved on, then reconcile.
        if (isCurrentSession(adapter, generation, claim, rewind)) {
          lastSent = { ...successfulSendFor(adapter, generation, claim, rewind), mode };
          if (usePreferencesStore.getState().priorityPassingMode !== mode) {
            syncRequested = true;
            continue;
          }
        } else {
          syncRequested = true;
          continue;
        }
      }

      // The base mode goes first, so the engine records the right mode to give
      // back when the requested Auto-pass ends. A send above may have closed
      // the gates or replaced the session; the request then waits.
      if (!isCurrentSession(adapter, generation, claim, rewind)) {
        syncRequested = true;
        continue;
      }
      if (preferencesCanBeSent()) await sendPriorityModeRequest(adapter, generation);

      // Un-card actions (silver-border sets): the engine prompts and offers
      // nothing to a player who has not opted in, so the opt-in is engine state.
      // Explicitly synchronize the preference whenever it has not yet been sent
      // for this session, ensuring a resumed session with un-card actions enabled
      // honors an off preference.
      const unCardActions = usePreferencesStore.getState().unCardActionsEnabled;
      if (unCardActions !== successfulSendFor(adapter, generation, claim, rewind).unCardActions) {
        let applied: boolean;
        try {
          applied = await dispatchActionForGameSession(
            { type: "UnAction", data: { action: { type: "SetEnabled", data: { enabled: unCardActions } } } },
            adapter,
            generation,
          );
        } catch {
          // As above, a rejected dispatch must remain retryable.
          continue;
        }
        if (!applied) continue;

        if (
          isCurrentSession(adapter, generation, claim, rewind)
          && usePreferencesStore.getState().unCardActionsEnabled === unCardActions
        ) {
          lastSent = { ...successfulSendFor(adapter, generation, claim, rewind), unCardActions };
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
        state.engineRecoverySession,
        state.engineRecoveryClaim,
        state.priorityModeRequest,
      ] as const,
      sendGameplayPreferences,
      { fireImmediately: true },
    );
    const unsubPreferences = usePreferencesStore.subscribe(sendGameplayPreferences);

    return () => {
      unsubGame();
      unsubPreferences();
    };
  }, []);
}
