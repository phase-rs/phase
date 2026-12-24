import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { WaitingFor } from "../../../adapter/types.ts";
import { isWaitingForHandled } from "../../../game/waitingForRegistry.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { TriggerOrderModal } from "../TriggerOrderModal.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));
vi.mock("../../../game/dispatch.ts", async (importOriginal) => ({
  ...(await importOriginal<Record<string, unknown>>()),
  dispatchAction: dispatchActionMock,
}));

vi.mock("../../../hooks/useLocalizedCardContent.ts", () => ({
  useLocalizedCardContent: (name: string) =>
    name === "Island" ? { name: "Île" } : null,
}));

function orderTriggersPrompt(
  sourceNames: [string, string],
  descriptions?: [string, string],
): WaitingFor {
  return {
    type: "OrderTriggers",
    data: {
      player: 0,
      triggers: sourceNames.map((sourceName, index) => ({
        source_id: index + 1,
        source_name: sourceName,
        description: descriptions?.[index] ?? `${sourceName} triggered ability`,
      })),
    },
  };
}

describe("TriggerOrderModal", () => {
  afterEach(() => {
    // Unmount first: resetting the store under a mounted dialog schedules a
    // redraw that can run after the test environment is torn down
    // ("ReferenceError: window is not defined").
    cleanup();
    useGameStore.setState({
      waitingFor: null,
    });
  });

  it("is registered as a handled WaitingFor prompt", () => {
    expect(isWaitingForHandled(orderTriggersPrompt(["Dina", "Mazirek"]))).toBe(true);
  });

  it("resets local order when a same-sized engine prompt replaces the current one", async () => {
    const dispatch = dispatchActionMock.mockClear();
    useGameStore.setState({
      waitingFor: orderTriggersPrompt(["Dina", "Mazirek"]),
    });

    render(<TriggerOrderModal />);

    fireEvent.click(screen.getByRole("button", { name: "Move Dina at position 1 later" }));

    useGameStore.setState({
      waitingFor: orderTriggersPrompt(["Soul Warden", "Ajani's Pridemate"]),
    });

    await waitFor(() => {
      const triggers = screen.getAllByRole("listitem");
      expect(triggers[0]).toHaveTextContent("Soul Warden");
      expect(triggers[1]).toHaveTextContent("Ajani's Pridemate");
    });

    fireEvent.click(screen.getByRole("button", { name: "Confirm Order" }));

    expect(dispatch).toHaveBeenCalledWith({
      type: "OrderTriggers",
      data: { order: [0, 1] },
    });
  });

  it("uses the visible localized card name for drag and move controls", () => {
    useGameStore.setState({
      waitingFor: orderTriggersPrompt(["Island", "Mountain"]),
    });

    render(<TriggerOrderModal />);

    expect(screen.getByText("Île", { exact: true })).toBeInTheDocument();
    expect(screen.getByRole("img", { name: "Drag Île at position 1 to reorder" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Move Île at position 1 earlier" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Move Île at position 1 later" })).toBeEnabled();
  });

  it("distinguishes controls for two triggers from the same source", () => {
    useGameStore.setState({
      waitingFor: {
        type: "OrderTriggers",
        data: {
          player: 0,
          triggers: ["Gain 1 life.", "Draw a card."].map((description) => ({
            source_id: 1,
            source_name: "Island",
            description,
          })),
        },
      },
    });

    render(<TriggerOrderModal />);

    for (const position of [1, 2]) {
      expect(screen.getByRole("img", { name: `Drag Île at position ${position} to reorder` })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: `Move Île at position ${position} earlier` })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: `Move Île at position ${position} later` })).toBeInTheDocument();
    }
  });

  it("renders mana symbols in trigger descriptions", () => {
    useGameStore.setState({
      waitingFor: orderTriggersPrompt(
        ["Llanowar Elves", "Soul Warden"],
        ["{T}: Add {G}.", "Whenever another creature enters, gain 1 life."],
      ),
    });

    render(<TriggerOrderModal />);

    expect(screen.getAllByAltText("T").length).toBeGreaterThan(0);
    expect(screen.getAllByAltText("G").length).toBeGreaterThan(0);
  });
});
