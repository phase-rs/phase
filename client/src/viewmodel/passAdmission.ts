import type { InteractionSubmission } from "../adapter/types.ts";
import { getPlayerId } from "../hooks/usePlayerId.ts";
import { isAuthorityRemote, type GameStore } from "../stores/gameStore.ts";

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
