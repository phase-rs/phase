import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";

import type { InteractionId } from "../../../adapter/generated/interaction";
import type { WaitingFor } from "../../../adapter/types";
import { dispatchInteraction } from "../../../game/dispatch";
import { getCanActForWaitingState } from "../../../hooks/usePlayerId";
import { useGameStore } from "../../../stores/gameStore";
import { useMultiplayerStore } from "../../../stores/multiplayerStore";
import { gameStateFactory } from "../../../test/factories/gameStateFactory";
import { CardChoiceModal } from "../CardChoiceModal";

vi.mock("../../../game/dispatch", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../game/dispatch")>(),
  dispatchInteraction: vi.fn(),
}));

function setPrompt(
  interactionId: InteractionId,
  sets: { holder: number; cards: number[] }[],
  { chooser = 0, submitter = 0, gameMode = "ai" }: {
    chooser?: number;
    submitter?: number;
    gameMode?: "ai" | "online";
  } = {},
) {
  const waitingFor: WaitingFor = {
    type: "LibraryTopArrangement",
    data: { chooser, sets },
  };
  useGameStore.setState({
    gameMode,
    gameState: gameStateFactory.build({
      active_player: 0,
      turn_decision_controller: gameMode === "online" ? submitter : null,
      derived: { unique_authorized_submitter: submitter },
      waiting_for: waitingFor,
    }),
    waitingFor,
    viewerInteraction: {
      waitingForKind: { code: "select", terminal: false, simultaneous: null },
      authorizedSubmitters: [submitter],
      canSubmit: true,
      autoPassRecommended: false,
      opportunities: [{
        interactionId,
        response: {
          type: "schema",
          data: {
            spec: { type: "libraryTopArrangement", data: { sets, confirm: "explicit" } },
            candidates: [],
          },
        },
        surfaces: [],
        progress: { selected: 0, minimum: 0, maximum: null, aggregate: null, confirmable: true },
      }],
      attachmentFans: {},
      attachmentViews: {},
      availability: { type: "inputRequired" },
    },
  });
}

afterEach(() => {
  cleanup();
  useGameStore.setState({ gameMode: null, gameState: null, waitingFor: null, viewerInteraction: null });
  useMultiplayerStore.setState({ activePlayerId: null });
  vi.mocked(dispatchInteraction).mockReset();
});

it("lets the authorized team controller arrange cards for a non-representative chooser", async () => {
  const interactionId = "session.0.1" as InteractionId;
  const sets = [{ holder: 1, cards: [11, 12] }];
  vi.mocked(dispatchInteraction).mockResolvedValue({ status: "applied" });

  useMultiplayerStore.setState({ activePlayerId: 2 });
  setPrompt(interactionId, sets, { chooser: 1, submitter: 2, gameMode: "online" });
  render(<CardChoiceModal />);
  const confirm = screen.getByRole("button", { name: "Confirm" });
  expect(confirm).toBeEnabled();
  expect(getCanActForWaitingState()).toBe(true);
  await act(async () => { fireEvent.click(confirm); });
  expect(dispatchInteraction).toHaveBeenCalledExactlyOnceWith({
    interactionId,
    response: {
      type: "libraryTopArrangement",
      data: { arrangements: [{ holder: 1, top: [11, 12], bottom: [] }] },
    },
  });

  act(() => {
    const { viewerInteraction } = useGameStore.getState();
    if (!viewerInteraction) throw new Error("Expected the arrangement interaction fixture");
    useGameStore.setState({
      viewerInteraction: { ...viewerInteraction, canSubmit: false, opportunities: [] },
    });
    useMultiplayerStore.setState({ activePlayerId: 1 });
  });
  expect(screen.queryByRole("button", { name: "Confirm" })).not.toBeInTheDocument();
  expect(getCanActForWaitingState()).toBe(false);
});

it("waits for the original arrangement submission to settle after a holder concedes", async () => {
  const firstId = "session.0.1" as InteractionId;
  const replacementId = "session.0.2" as InteractionId;
  const survivor = { holder: 2, cards: [21, 22] };
  let rejectFirst!: (reason: Error) => void;
  const first = new Promise<never>((_resolve, reject) => { rejectFirst = reject; });
  vi.mocked(dispatchInteraction)
    .mockReturnValueOnce(first)
    .mockResolvedValueOnce({ status: "applied" });

  setPrompt(firstId, [{ holder: 1, cards: [11] }, survivor]);
  render(<CardChoiceModal />);
  const confirm = () => screen.getByRole("button", { name: "Confirm" });
  const originalButton = confirm();
  fireEvent.click(originalButton);
  expect(dispatchInteraction).toHaveBeenCalledExactlyOnceWith({
    interactionId: firstId,
    response: {
      type: "libraryTopArrangement",
      data: { arrangements: [
        { holder: 1, top: [11], bottom: [] },
        { holder: 2, top: [21, 22], bottom: [] },
      ] },
    },
  });

  act(() => setPrompt(replacementId, [survivor]));
  expect(confirm()).not.toBe(originalButton);
  expect(confirm()).toBeDisabled();
  fireEvent.click(confirm());
  expect(dispatchInteraction).toHaveBeenCalledTimes(1);

  await act(async () => rejectFirst(new Error("stale interaction")));
  expect(confirm()).toBeEnabled();
  await act(async () => { fireEvent.click(confirm()); });
  expect(dispatchInteraction).toHaveBeenCalledTimes(2);
  expect(dispatchInteraction).toHaveBeenLastCalledWith({
    interactionId: replacementId,
    response: {
      type: "libraryTopArrangement",
      data: { arrangements: [{ holder: 2, top: [21, 22], bottom: [] }] },
    },
  });
});
