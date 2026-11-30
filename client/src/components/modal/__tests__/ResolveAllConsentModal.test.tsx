/**
 * The consent prompt names a `representative`, but the engine accepts the answer
 * from the submitter it froze at proposal time (CR 723.5: a controller makes the
 * controlled player's choices). The dialog therefore follows the engine-issued
 * actions, never seat identity.
 */
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { GameAction, WaitingFor } from "../../../adapter/types.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { ResolveAllConsentModal } from "../ResolveAllConsentModal.tsx";

const dispatch = vi.fn();
vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => dispatch,
}));

const waitingFor: WaitingFor = {
  type: "ResolveAllConsent",
  data: { epoch: 4, representative: 0 },
};

function respond(decision: "Grant" | "Decline", epoch = 4): GameAction {
  return { type: "RespondResolveAllConsent", data: { epoch, decision: { type: decision } } };
}

describe("ResolveAllConsentModal", () => {
  afterEach(() => {
    cleanup();
    dispatch.mockReset();
  });

  it("shows the engine-issued answers and dispatches the chosen one", () => {
    // A turn controller's view: the prompt names seat 0, the engine issues the
    // answers to the controller.
    setGameStoreForTest({ waitingFor, legalActions: [respond("Grant"), respond("Decline")] });

    render(<ResolveAllConsentModal />);

    const buttons = screen.getAllByRole("button");
    fireEvent.click(buttons[0]);
    fireEvent.click(buttons[1]);
    expect(dispatch).toHaveBeenNthCalledWith(1, respond("Grant"));
    expect(dispatch).toHaveBeenNthCalledWith(2, respond("Decline"));
    expect(buttons).toHaveLength(2);
  });

  it("renders nothing for a seat the engine issues no answer to", () => {
    // The controlled representative: named by the prompt, offered no answer.
    setGameStoreForTest({ waitingFor, legalActions: [] });

    const { container } = render(<ResolveAllConsentModal />);

    expect(container).toBeEmptyDOMElement();
  });

  it("ignores answers issued for an earlier proposal", () => {
    setGameStoreForTest({
      waitingFor,
      legalActions: [respond("Grant", 3), respond("Decline", 3)],
    });

    const { container } = render(<ResolveAllConsentModal />);

    expect(container).toBeEmptyDOMElement();
  });
});
