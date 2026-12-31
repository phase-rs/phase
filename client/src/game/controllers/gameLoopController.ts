import { getPlayerId } from "../../hooks/usePlayerId";
import { effectivePriorityPassingMode } from "../../stores/effectivePriorityPassingMode";
import { useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { holdsFullControl, usePreferencesStore } from "../../stores/preferencesStore";
import { isCardGestureHeld, useUiStore } from "../../stores/uiStore";
import { pressureMultiplier } from "../../utils/stackPressure";
import { effectiveStackPressure } from "../../utils/stackThroughput";
import { currentPass, needsBoundPass } from "../../viewmodel/passAdmission";
import { passWindowKey } from "../passPress";
import { publishPassDecision } from "../passPressState";
import { shouldAutoPass } from "../autoPass";
import { isAutomaticPassHeld } from "../automaticPassHold";
import { dispatchAction, isAutomaticPassInFlight } from "../dispatch";
import { createAIController, type AISeatBinding } from "./aiController";
import { createStaleStateWatchdog } from "../staleStateWatchdog";
import type { OpponentController } from "./types";

const AUTO_PASS_BEAT_MS = 200;

export interface GameLoopConfig {
  mode: "ai" | "online" | "local";
  /** Default difficulty used as a fallback when no per-seat binding is
   *  supplied (e.g. legacy resume with only a flat `difficulty` in the
   *  `ActiveGameMeta`). Every AI seat gets this difficulty. */
  difficulty?: string;
  /** Explicit per-seat AI policy. When present this takes precedence over
   *  `difficulty` + `playerCount`; each entry drives exactly one AI player. */
  aiSeats?: AISeatBinding[];
  playerCount?: number;
}

export interface GameLoopController {
  start(): void;
  stop(): void;
  dispose(): void;
}

/**
 * Tries the standing AutoPass makes for one unchanged engine offer. A rejected
 * or timed-out submission leaves the offer as it was, so it is retried a few
 * times (a transient failure heals); a persistent one stops here instead of
 * looping, and the failure has been reported each time.
 */
const MAX_AUTO_PASS_ATTEMPTS = 3;

export function createGameLoopController(config: GameLoopConfig): GameLoopController {
  // Publish the AI seat bindings to the store so telemetry `game_end` can
  // classify `winner_kind`. Only local "ai" mode starts client-side AI
  // controllers (`start()` gates on `mode === "ai"`) with bindings this client
  // owns. "local" is human hotseat (GameProvider passes fabricated `aiSeats`
  // for BOTH "ai" and "local", so we gate on the mode, not on the presence of
  // `config.aiSeats`, or hotseat would be mislabeled vs-AI). Online games CAN
  // have AI seats, but those are server-hosted (`CreateGameWithSettings::ai_seats`)
  // and not identifiable from client-owned config — a guest cannot know them —
  // so we publish none and telemetry treats an online winner as unknown.
  // Cleared with the rest of game state on `reset`.
  const aiSeatIds =
    config.mode === "ai" ? (config.aiSeats?.map((seat) => seat.playerId) ?? []) : [];
  useGameStore.setState({ aiSeatIds });

  let active = false;
  let opponentController: OpponentController | null = null;
  // Heals a screen that missed a state delivery (all modes: the adapter is
  // always the newest state this client holds, so the check is uniform).
  const staleStateWatchdog = createStaleStateWatchdog();
  let unsubscribe: (() => void) | null = null;
  let unsubscribeHold: (() => void) | null = null;
  let unsubscribePriorityMode: (() => void) | null = null;
  let unsubscribeSeat: (() => void) | null = null;
  // The engine's current pass offer this controller has scheduled or tried.
  // A new offer (new prompt, new top of stack) starts fresh attempts. A failed
  // submission leaves the offer unchanged, so the same offer is tried again, up
  // to `MAX_AUTO_PASS_ATTEMPTS` times; every failure is reported by
  // `dispatchAction`, and after the last one the player passes by hand.
  let offered: string | null = null;
  let attempts = 0;
  let submittingWindow: string | null = null;
  let autoPassTimeout: ReturnType<typeof setTimeout> | null = null;

  function clearAutoPassTimeout(): void {
    if (autoPassTimeout != null) {
      clearTimeout(autoPassTimeout);
      autoPassTimeout = null;
    }
  }

  /**
   * Identity of the engine's current pass offer, or null while none is
   * automatable. CR 117.4: the offer is the engine's own pass submission when
   * the connection binds passes; the client never derives where a pass leads.
   */
  function currentOfferKey(store: ReturnType<typeof useGameStore.getState>): string | null {
    const { waitingFor, gameState } = store;
    if (
      !active ||
      store.gameMode === "spectate" ||
      store.pendingUndoId != null ||
      !waitingFor ||
      waitingFor.type !== "Priority" ||
      !gameState ||
      gameState.derived?.pass_destination === null
    ) {
      return null;
    }
    const fullControl = holdsFullControl(effectivePriorityPassingMode());
    if (!shouldAutoPass(gameState, waitingFor, fullControl, store.autoPassRecommended)) {
      return null;
    }
    const actor = getPlayerId();
    if (!needsBoundPass(store)) {
      return JSON.stringify([store.gameSessionGeneration, actor, store.lastCommittedSeq]);
    }
    const pass = currentPass(store, actor);
    return pass?.response.type === "choose"
      ? JSON.stringify([store.gameSessionGeneration, actor, pass.interactionId, pass.response.data.choiceId])
      : null;
  }

  function onWaitingForChanged(): void {
    if (!active) return;
    const store = useGameStore.getState();
    const windowKey = passWindowKey(store);
    const next = currentOfferKey(store);
    const cardHeld = isCardGestureHeld(useUiStore.getState());
    const willAutoPass = !cardHeld && next !== null
      && (next !== offered || submittingWindow !== null || attempts < MAX_AUTO_PASS_ATTEMPTS);
    // The mode or gesture can change while dispatch is still answering this window.
    publishPassDecision(windowKey, willAutoPass || (submittingWindow === windowKey && isAutomaticPassInFlight()));
    // A held card gesture owns the priority decision until it settles. The offer
    // and its attempt count are left alone, so releasing the card resumes them.
    if (cardHeld) {
      clearAutoPassTimeout();
      return;
    }
    if (next !== offered) {
      clearAutoPassTimeout();
      offered = next;
      attempts = 0;
    }
    if (next !== null && attempts < MAX_AUTO_PASS_ATTEMPTS && submittingWindow === null && autoPassTimeout === null) {
      scheduleAutoPass();
    }
  }

  function scheduleAutoPass(atLeast = 0): void {
    clearAutoPassTimeout();
    // Scale the auto-pass beat by stack pressure. A low-depth-high-churn loop
    // (Exquisite Blood + Sanguine Bond) keeps depth < Elevated forever, so the
    // batch path never engages and the human seat pays a full 200ms beat per
    // cycle — the dominant artificial wait in that case. Rate-driven pressure
    // collapses the beat (Rapid → ~30ms) once the loop is churning.
    // The user's animation-speed preference composes multiplicatively on top of
    // the pressure scaling (re-read here, like scheduleDiceAdvance, so a live
    // slider change applies to the next beat); 0 = immediate pass (0ms beat) but
    // the pass still dispatches — we never skip it, only its wait.
    const stackLen = useGameStore.getState().gameState?.stack?.length ?? 0;
    const speed = usePreferencesStore.getState().animationSpeedMultiplier;
    const beat = Math.max(atLeast, Math.round(
      AUTO_PASS_BEAT_MS * pressureMultiplier(effectiveStackPressure(stackLen)) * speed,
    ));
    autoPassTimeout = setTimeout(() => {
      autoPassTimeout = null;
      if (!active) return;
      if (isCardGestureHeld(useUiStore.getState())) return;
      // A press is deciding this window: look again later, using no attempt.
      if (isAutomaticPassHeld()) {
        scheduleAutoPass(AUTO_PASS_BEAT_MS);
        return;
      }
      const store = useGameStore.getState();
      const key = currentOfferKey(store);
      if (key === null || key !== offered) {
        onWaitingForChanged();
        return;
      }
      attempts += 1;
      // Capture what dispatch is answering before a mode or gesture change can revoke today's recommendation.
      submittingWindow = passWindowKey(store);
      // The auto-pass beat has no caller to propagate to, and `dispatchAction`
      // already surfaces the failure itself through `reportActionError`. Every
      // rejecting submission path therefore has to be absorbed here or it
      // escapes as an unhandled rejection: a P2P guest sitting in auto-pass now
      // rejects on `action_rejected` / `action_failed` / host disconnect AND on
      // the guest adapter's submission timeout (`SUBMISSION_TIMEOUT_MS`).
      void dispatchAction({ type: "PassPriority" }, getPlayerId(), {
        automated: true,
        onCardGestureDrop: () => {
          if (offered === key && attempts > 0) attempts -= 1;
        },
      })
        .catch(() => undefined)
        .finally(() => {
          submittingWindow = null;
          // Re-read the live engine offer, never resubmit the captured action.
          onWaitingForChanged();
        });
    }, beat);
  }

  function start(): void {
    active = true;

    if (config.mode === "ai") {
      const count = config.playerCount ?? 2;
      const fallbackDifficulty = config.difficulty ?? "Medium";
      // PlayerIds 1..N-1 are the AI seats (0 is the local human). Map each
      // engine-side AI playerId to its configured difficulty, falling back
      // to the flat `difficulty` when no per-seat binding is supplied.
      const seats: AISeatBinding[] = Array.from({ length: count - 1 }, (_, i) => {
        const playerId = i + 1;
        return {
          playerId,
          difficulty: config.aiSeats?.[i]?.difficulty ?? fallbackDifficulty,
          // `i` is this seat's index in `preferencesStore.aiSeats`, which is the
          // same index `llmStore.seatBindings` is keyed by. Passing it keeps one
          // seat-numbering authority across both stores.
          llmSeatIndex: i,
        };
      });
      opponentController = createAIController({ seats });
      opponentController.start();
    }

    unsubscribe = useGameStore.subscribe(
      (s) => s,
      () => onWaitingForChanged(),
    );

    // Lifting a card clears an armed beat at once. Releasing it re-runs the
    // check, which no store change would otherwise do.
    unsubscribeHold = useUiStore.subscribe((next, prev) => {
      if (isCardGestureHeld(next) !== isCardGestureHeld(prev)) onWaitingForChanged();
    });
    unsubscribePriorityMode = usePreferencesStore.subscribe((next, prev) => {
      if (next.priorityPassingMode !== prev.priorityPassingMode) onWaitingForChanged();
    });
    unsubscribeSeat = useMultiplayerStore.subscribe((next, prev) => {
      if (next.activePlayerId !== prev.activePlayerId) onWaitingForChanged();
    });

    // Process current state immediately
    onWaitingForChanged();

    staleStateWatchdog.start();
  }

  function stop(): void {
    active = false;
    unsubscribeSeat?.();
    unsubscribeSeat = null;
    unsubscribePriorityMode?.();
    unsubscribePriorityMode = null;

    staleStateWatchdog.stop();
    clearAutoPassTimeout();
    publishPassDecision(null);
    offered = null;
    attempts = 0;

    if (opponentController) {
      opponentController.stop();
    }
  }

  function dispose(): void {
    stop();

    if (unsubscribe) {
      unsubscribe();
      unsubscribe = null;
    }

    if (unsubscribeHold) {
      unsubscribeHold();
      unsubscribeHold = null;
    }

    if (opponentController) {
      opponentController.dispose();
      opponentController = null;
    }
  }

  return { start, stop, dispose };
}
