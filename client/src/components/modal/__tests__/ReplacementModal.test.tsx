import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Reorder } from "framer-motion";

import type { ReplacementChoiceKind, WaitingFor } from "../../../adapter/types.ts";
import { useGameStore, type GameStore } from "../../../stores/gameStore.ts";
import { ReplacementModal } from "../ReplacementModal.tsx";

const dispatchMock = vi.fn<GameStore["dispatch"]>().mockResolvedValue([]);

function prompt(kind: ReplacementChoiceKind = { type: "Order" }, available = true): WaitingFor {
  return {
    type: "ReplacementChoice",
    data: {
      player: 0,
      candidate_count: 3,
      candidates: [
        { source_id: 10, source_name: "First source", description: "Double" },
        { source_id: 11, source_name: "Second source", description: "Add one" },
        { source_id: 12, source_name: "Third source", description: "Add three" },
      ],
      kind,
      ...(available ? {
        remember_identity: { player: 0, event: "GainLife", kind, candidates: [{ incarnation: 1 }] },
      } : {}),
    },
  };
}

function seed(waitingFor: WaitingFor) {
  act(() => useGameStore.setState({ waitingFor, dispatch: dispatchMock }));
}

beforeEach(() => {
  useGameStore.getState().reset();
  dispatchMock.mockClear();
});
afterEach(cleanup);

describe("ReplacementModal", () => {
  it("submits a complete remembered permutation after keyboard reordering", async () => {
    const user = userEvent.setup();
    seed(prompt());
    render(<ReplacementModal />);
    fireEvent.click(screen.getByRole("checkbox", { name: "Remember this choice this game" }));
    screen.getByRole("button", { name: "Move Add one at position 2 earlier" }).focus();
    await user.keyboard("{Enter}");
    fireEvent.click(screen.getByRole("button", { name: "Confirm Order" }));
    expect(dispatchMock).toHaveBeenCalledWith({ type: "ChooseReplacementAndRemember", data: { choice: { type: "Order", data: { order: [1, 0, 2] } } } });
  });

  it("remembers a singleton ordering with the engine's Order kind", () => {
    const singleton = prompt();
    if (singleton.type !== "ReplacementChoice") throw new Error("fixture");
    singleton.data.candidate_count = 1;
    singleton.data.candidates = singleton.data.candidates!.slice(0, 1);
    seed(singleton);
    render(<ReplacementModal />);
    fireEvent.click(screen.getByRole("checkbox"));
    fireEvent.click(screen.getByRole("button", { name: /Double/ }));
    expect(dispatchMock).toHaveBeenCalledWith({ type: "ChooseReplacementAndRemember", data: { choice: { type: "Order", data: { order: [0] } } } });
  });

  it("keeps the ordinary choose-first action when unchecked", () => {
    seed(prompt());
    render(<ReplacementModal />);
    fireEvent.click(screen.getByRole("button", { name: "Move Add one at position 2 earlier" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm Order" }));
    expect(dispatchMock).toHaveBeenCalledWith({ type: "ChooseReplacement", data: { index: 1 } });
  });

  it.each([0, 1])("remembers optional branch %i as a branch, not an ordering", (index) => {
    const optional = prompt({ type: "OptionalBranch" });
    if (optional.type !== "ReplacementChoice") throw new Error("fixture");
    optional.data.candidate_count = 2;
    optional.data.candidates = [
      { source_id: 10, source_name: "Source", description: "Accept" },
      { source_id: 10, source_name: "Source", description: "Decline" },
    ];
    seed(optional);
    render(<ReplacementModal />);
    fireEvent.click(screen.getByRole("checkbox"));
    fireEvent.click(screen.getByRole("button", { name: index === 0 ? /Accept/ : /Decline/ }));
    expect(dispatchMock).toHaveBeenCalledWith({ type: "ChooseReplacementAndRemember", data: { choice: { type: "Optional", data: { index } } } });
  });

  it("resets the checkbox for a new source incarnation with unchanged labels", () => {
    seed(prompt());
    render(<ReplacementModal />);
    fireEvent.click(screen.getByRole("checkbox"));
    expect(screen.getByRole("checkbox")).toBeChecked();
    const next = prompt();
    if (next.type !== "ReplacementChoice") throw new Error("fixture");
    next.data.remember_identity = { player: 0, event: "GainLife", kind: { type: "Order" }, candidates: [{ incarnation: 2 }] };
    seed(next);
    expect(screen.getByRole("checkbox")).not.toBeChecked();
    fireEvent.click(screen.getByRole("button", { name: "Confirm Order" }));
    expect(dispatchMock).toHaveBeenCalledWith({ type: "ChooseReplacement", data: { index: 0 } });
  });

  // #11007: framer writes an inline `touch-action` on a reorder item that
  // listens for its own drags, and that claims every vertical swipe starting
  // on it.
  it("leaves no inline touch-action on the ordering rows, so a swipe on a row scrolls", () => {
    // Reach guard: under happy-dom, an item that listens for its own drags
    // does carry framer's inline value, so its absence below is a real check.
    const { unmount } = render(
      <Reorder.Group axis="y" values={[0]} onReorder={vi.fn()}>
        <Reorder.Item value={0}>Row</Reorder.Item>
      </Reorder.Group>,
    );
    expect(screen.getByRole("listitem").style.getPropertyValue("touch-action")).toBe("pan-x");
    unmount();

    seed(prompt());
    render(<ReplacementModal />);
    const rows = screen.getAllByRole("listitem");
    expect(rows).toHaveLength(3);
    for (const row of rows) {
      expect(row.style.getPropertyValue("touch-action")).toBe("");
    }
  });

  it.each(["OptionalBranch", "SearchFoundDestination"] as const)("hides remember for ineligible %s", (type) => {
    seed(prompt({ type }, false));
    render(<ReplacementModal />);
    expect(screen.queryByRole("checkbox")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Double/ }));
    expect(dispatchMock).toHaveBeenCalledWith({ type: "ChooseReplacement", data: { index: 0 } });
  });

  it("substitutes each ordering candidate's own source name", () => {
    // CR 616.1 + CR 616.1e: Rest in Peace and Nexus of Fate each redirect the
    // same graveyard move, so the affected object's controller chooses which to
    // apply first.
    const order: WaitingFor = {
      type: "ReplacementChoice",
      data: {
        player: 0,
        candidate_count: 2,
        candidates: [
          {
            source_id: 10,
            source_name: "Rest in Peace",
            description: "If a card or token would be put into a graveyard from anywhere, exile it instead.",
          },
          {
            source_id: 11,
            source_name: "Nexus of Fate",
            description: "If ~ would be put into a graveyard from anywhere, reveal ~ and shuffle it into its owner's library instead.",
          },
        ],
        kind: { type: "Order" },
      },
    };
    seed(order);
    render(<ReplacementModal />);

    expect(
      screen.getByText(
        "If Nexus of Fate would be put into a graveyard from anywhere, reveal Nexus of Fate and shuffle it into its owner's library instead.",
      ),
    ).toBeInTheDocument();
    expect(
      screen.getByText(/If a card or token would be put into a graveyard from anywhere/),
    ).toBeInTheDocument();
    expect(screen.queryByText(/~/)).not.toBeInTheDocument();
  });

  it("keeps a same-source accept/decline pair on one replacement source", () => {
    // Clone's optional enter-as-a-copy replacement is one source shown as two
    // branches; its accept label is the card's replacement description.
    const optional: WaitingFor = {
      type: "ReplacementChoice",
      data: {
        player: 0,
        candidate_count: 2,
        candidates: [
          {
            source_id: 10,
            source_name: "Clone",
            description: "You may have ~ enter as a copy of any creature on the battlefield.",
          },
          {
            source_id: 10,
            source_name: "Clone",
            description: "Decline",
          },
        ],
        kind: { type: "OptionalBranch" },
      },
    };
    seed(optional);
    render(<ReplacementModal />);

    expect(
      screen.getByRole("button", {
        name: /You may have Clone enter as a copy of any creature on the battlefield\./,
      }),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Decline/ })).toBeInTheDocument();
    expect(screen.queryByText(/~/)).not.toBeInTheDocument();
    expect(screen.getAllByText("Clone")).toHaveLength(2);
  });
});
