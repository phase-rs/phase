import type { InteractionSubmission } from "../adapter/types.ts";
import { getPlayerId, perspectiveOf } from "../hooks/usePlayerId.ts";
import { effectivePriorityPassingMode } from "../stores/effectivePriorityPassingMode.ts";
import { isAuthorityRemote, type GameStore } from "../stores/gameStore.ts";
import { turnDisplayFor } from "./stateDisplay.ts";

type PassInputs = Pick<GameStore, "gameState" | "waitingFor" | "legalActions">
  & Partial<Pick<GameStore, "viewerInteraction" | "gameMode" | "adapter">>;

export function needsBoundPass(store: PassInputs): boolean {
  return !!(store.gameState?.derived?.pass_submission || store.viewerInteraction)
    || isAuthorityRemote(store.gameMode ?? null);
}

export function currentPass({ adapter, gameState, viewerInteraction }: PassInputs, actor: number): InteractionSubmission | undefined {
  if (adapter && !adapter.submitInteraction) return;
  if (viewerInteraction && (!viewerInteraction.canSubmit || !viewerInteraction.authorizedSubmitters.includes(actor))) return;
  const submission = gameState?.derived?.pass_submission;
  if (submission) return submission;
  // Older writers only published the exact choice inside the interaction.
  for (const slot of viewerInteraction?.opportunities ?? []) {
    if (slot.response.type !== "exactChoices") continue;
    const pass = slot.response.data.choices.find(choice => choice.status.type === "available"
      && choice.surfaces.some(s => s.type === "action" && s.data.code === "passPriority"));
    if (pass) return { interactionId: slot.interactionId, response: { type: "choose", data: { choiceId: pass.id } } };
  }
}

/**
 * The engine-issued reaction-aware Pass turn for this viewer's decision, echoed
 * unchanged. No reconstruction: absent means there is nothing to send.
 */
export function currentPassTurn({ adapter, gameState }: Pick<PassInputs, "adapter" | "gameState">): InteractionSubmission | undefined {
  if (adapter && !adapter.submitInteraction) return;
  return gameState?.derived?.pass_turn_submission ?? undefined;
}

/** Manual admission only. An older engine supplied the action list but not a label. */
export function manualPassOffered(store: PassInputs): boolean {
  const { gameState, waitingFor, legalActions } = store;
  if (!gameState || waitingFor?.type !== "Priority") return false;
  const destination = gameState.derived?.pass_destination;
  if (destination === null) return false;
  if (needsBoundPass(store) && !currentPass(store, getPlayerId())) return false;
  return destination !== undefined || legalActions.some(action => action.type === "PassPriority");
}

/**
 * The engine publishes `pass_destination: null` when it withholds the pass at a priority window: Pass Priority,
 * Resolve and Space send nothing. Every other waiting state is also null and is not a withheld pass, and an absent
 * field (an older writer) is not withheld either.
 */
export function isPassWithheld({ gameState }: Pick<GameStore, "gameState">): boolean {
  return gameState?.waiting_for?.type === "Priority" && gameState.derived?.pass_destination === null;
}

/**
 * True in the last step of the viewer's own turn, when the engine says the next pass ends that turn. The main button then
 * reads End turn and sends the turn pass, and Space does the same: after a response resolves the turn still ends by itself.
 * A turn pass the engine would not take (refused, or no "Fewer stops" submission published) leaves the plain pass.
 */
export function passEndsOwnTurn({ adapter, gameState }: Pick<PassInputs, "adapter" | "gameState">): boolean {
  const derived = gameState?.derived;
  return derived?.pass_destination?.type === "NextTurn"
    && derived.auto_pass_refusal == null
    && turnDisplayFor(gameState, perspectiveOf(gameState, getPlayerId()), false).turn === "mine"
    && (effectivePriorityPassingMode() !== "SkipLowUseWindows" || currentPassTurn({ adapter, gameState }) !== undefined);
}
