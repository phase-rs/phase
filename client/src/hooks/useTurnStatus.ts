import type { PlayerId } from "../adapter/types.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { useMultiplayerStore } from "../stores/multiplayerStore.ts";
import { waitingForReason, type WaitingReason } from "../game/waitingForRegistry.ts";
import { useCanActForWaitingState, usePlayerId, waitingPlayer } from "./usePlayerId.ts";

export interface TurnStatus {
  /** Whose turn it is (raw `active_player`), or null before the game starts. */
  activePlayerId: PlayerId | null;
  /** The outstanding decision's semantic owner, or null when nothing is pending
   *  or the pending decision is not narrated by seat. */
  waitingSeatId: PlayerId | null;
  /** True when it is the local player's turn (raw seat compare; NO perspective remap). */
  isMyTurn: boolean;
  /** True when the local player may act for an outstanding pending decision. */
  canIActNow: boolean;
  /** True when a decision is pending and the local player is not the one to make it. */
  waitingOnOpponent: boolean;
  /** A localized reason descriptor for the pending decision, or null. */
  reason: WaitingReason | null;
}

/**
 * Single source of truth for "whose turn / who must act / why" presentation.
 *
 * Composes the existing authorities rather than re-deriving: `waitingPlayer()`
 * resolves the semantic actor (Vote delegation, Assist helper), published
 * priority bindings identify outstanding team decisions, and
 * `useCanActForWaitingState()` resolves "may I act" (spectator- and
 * turn-control-aware). It reads `priority_player` only where the engine says to
 * (a team window whose binding list collapsed to the holder); otherwise it does
 * NOT read raw `priority_player`
 * (the engine re-derives that to the authorized submitter) and does NOT route
 * `isMyTurn` through `usePerspectivePlayerId()` — turn ownership is raw seat
 * identity, kept separate from decision authority so turn-control effects
 * (e.g. Mindslaver) never light two plates as active.
 */
export function useTurnStatus(): TurnStatus {
  const gameState = useGameStore((s) => s.gameState);
  const waitingFor = useGameStore((s) => s.waitingFor);
  const gameMode = useGameStore((s) => s.gameMode);
  const isSpectator = useMultiplayerStore((s) => s.isSpectator);
  const playerId = usePlayerId();
  const mayAct = useCanActForWaitingState();

  const spectating = isSpectator || gameMode === "spectate";
  const activePlayerId = gameState?.active_player ?? null;
  const actor = waitingPlayer(waitingFor);
  // CR 805.5a + CR 805.5b: the team's representative can already have passed.
  // Published bindings name the outstanding owners; prefer the decision this
  // viewer is authorized to answer, including a controlled seat (CR 723.5).
  const priorityBindings = waitingFor?.type === "Priority"
    ? gameState?.derived?.priority_decision_bindings
    : undefined;
  const localBinding = spectating ? undefined : priorityBindings?.find(
    (binding) => binding.authorized_actor === playerId,
  );
  const pendingBinding = localBinding ?? priorityBindings?.[0];
  // The status surfaces narrate nothing for Resolve All consent: its dialog is
  // the prompt, it is not a priority window, and its representative need not be
  // the seat that answers (CR 723.5), which the client is not told.
  const waitingSeatId = waitingFor?.type === "ResolveAllConsent"
    ? null
    : pendingBinding?.semantic_owner ?? actor;
  // A passed representative may still submit for the team, but the status
  // must not announce their answered decision as still outstanding. When only
  // the holder is unpassed the engine omits the list, and its contract is to
  // fall back to `priority_player`, which it re-derives to the holder's
  // authorized submitter (CR 805.5a + CR 723.5). Individual formats never
  // publish a list, so they keep the plain authorization answer.
  const holderOnlyTeamWindow = waitingFor?.type === "Priority"
    && gameState?.format_config?.team_based === true
    && (priorityBindings?.length ?? 0) === 0;
  const canIActNow = mayAct && (holderOnlyTeamWindow
    ? gameState?.priority_player === playerId
    : pendingBinding == null || localBinding != null);
  const isMyTurn = !spectating && activePlayerId != null && activePlayerId === playerId;
  const waitingOnOpponent = waitingSeatId != null && !canIActNow && !spectating;
  const reason = waitingForReason(waitingFor, gameState ?? null);

  return { activePlayerId, waitingSeatId, isMyTurn, canIActNow, waitingOnOpponent, reason };
}
