import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";

import type { InteractionId } from "../../../adapter/generated/interaction";
import type { WaitingFor } from "../../../adapter/types";
import { dispatchInteraction } from "../../../game/dispatch";
import { useGameStore } from "../../../stores/gameStore";
import { gameStateFactory } from "../../../test/factories/gameStateFactory";
import { CardChoiceModal } from "../CardChoiceModal";

vi.mock("../../../game/dispatch", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../game/dispatch")>(),
  dispatchInteraction: vi.fn(),
}));

function setPrompt(interactionId: InteractionId, sets: { holder: number; cards: number[] }[]) {
  const waitingFor: WaitingFor = {
    type: "LibraryTopArrangement",
    data: { chooser: 0, sets },
  };
  useGameStore.setState({
    gameMode: "ai",
    gameState: gameStateFactory.build({ waiting_for: waitingFor }),
    waitingFor,
    viewerInteraction: {
      waitingForKind: { code: "select", terminal: false, simultaneous: null },
      authorizedSubmitters: [0],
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
  vi.mocked(dispatchInteraction).mockReset();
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
