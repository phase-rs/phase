import { afterEach, beforeEach, expect, it } from "vitest";
import { AdapterError, AdapterErrorCode } from "../../adapter/types";
import { useAppNotificationStore } from "../../stores/appToastStore";
import { useGameStore } from "../../stores/gameStore";
import { buildEngineAdapterMock } from "../../test/factories/engineAdapterFactory";
import { buildGameState } from "../../test/factories/gameStateFactory";
import { envelopeAutoPass, passTurnEnvelopes } from "../../test/factories/passTurnEnvelopes";
import { dispatchAction, reportActionError } from "../dispatch";

const armed = passTurnEnvelopes.armedNotHeld;
const running = buildGameState({ auto_pass: envelopeAutoPass(armed) });
const notice = () => useAppNotificationStore.getState().notification;

beforeEach(() => {
  useGameStore.getState().reset();
  useAppNotificationStore.getState().clearNotification();
});

afterEach(() => {
  useAppNotificationStore.getState().clearNotification();
  useGameStore.getState().reset();
});

async function failStop() {
  const adapter = buildEngineAdapterMock(running);
  const failure = new AdapterError(AdapterErrorCode.ACTION_NOT_SENT, "Socket closed before Stop was sent", true);
  adapter.submitAction.mockRejectedValueOnce(failure);
  useGameStore.setState({
    adapter, gameMode: "online", gameState: running, waitingFor: running.waiting_for,
    viewerInteraction: armed.viewerInteraction,
  });
  await expect(dispatchAction({ type: "CancelAutoPass" }, armed.viewer)).rejects.toBe(failure);
  expect(notice()).toMatchObject({ persistent: true });
}

it("keeps the Stop notice through reconnect and clears it when the run ends", async () => {
  await failStop();
  const original = notice();
  useGameStore.setState({ gameState: null, viewerInteraction: null });
  expect(notice()).toBe(original);
  useGameStore.setState({ gameState: { ...running }, viewerInteraction: armed.viewerInteraction });
  expect(notice()).toBe(original);

  useGameStore.setState({ gameState: { ...running, auto_pass: {} }, viewerInteraction: null });
  expect(notice()).toBeNull();
});

it("clears the Stop notice when another game session replaces the run", async () => {
  await failStop();
  useGameStore.setState((state) => ({ gameSessionGeneration: state.gameSessionGeneration + 1 }));
  expect(notice()).toBeNull();
});

it("shows a later failed pass and restores the Stop notice during reconnect", async () => {
  await failStop();
  const original = notice();
  const failure = new AdapterError(AdapterErrorCode.ACTION_OUTCOME_UNKNOWN, "Pass reply lost", true);
  // Report the later pass failure through the same dispatch error entry point
  // used by the game loop, even when this board has no remaining pass offer.
  reportActionError(failure, { type: "PassPriority" });
  const laterError = notice();
  expect(laterError).toMatchObject({ description: failure.message });
  useGameStore.setState({ gameState: null, viewerInteraction: null });
  expect(notice()).toBe(laterError);
  useAppNotificationStore.getState().clearNotification(laterError ?? undefined);
  expect(notice()).toBe(original);
  useGameStore.setState({ gameState: { ...running, auto_pass: {} }, viewerInteraction: null });
  expect(notice()).toBeNull();
});

it("keeps the later error visible when the run ends while the Stop notice is hidden", async () => {
  await failStop();
  const failure = new AdapterError(AdapterErrorCode.ACTION_OUTCOME_UNKNOWN, "Pass reply lost", true);
  reportActionError(failure, { type: "PassPriority" });
  const laterError = notice();
  expect(laterError).toMatchObject({ description: failure.message });

  useGameStore.setState({ gameState: { ...running, auto_pass: {} }, viewerInteraction: null });
  expect(notice()).toBe(laterError);
  useAppNotificationStore.getState().clearNotification(laterError ?? undefined);
  expect(notice()).toBeNull();
});

it("keeps a newer notification when the game session changes", async () => {
  await failStop();
  const replacement = { title: "Another recovery instruction", description: "", persistent: true };
  useAppNotificationStore.getState().showNotification(replacement);
  useGameStore.getState().reset();
  expect(notice()).toBe(replacement);
});
