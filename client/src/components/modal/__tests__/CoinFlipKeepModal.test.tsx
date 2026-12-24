import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { InteractionId } from "../../../adapter/generated/interaction";
import type { WaitingFor } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { CardChoiceModal } from "../CardChoiceModal.tsx";
import { CoinFlipKeepModal } from "../cardChoice/libraryModals.tsx";

const dispatchMock = vi.fn();

vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => dispatchMock,
}));

type Sets = Extract<WaitingFor, { type: "CoinFlipKeepChoice" }>["data"]["sets"];

function mount(sets: Sets) {
  render(<CoinFlipKeepModal data={{ player: 0, sets }} />);
}

function pick(flip: number, coin: number) {
  const row = screen.getByRole("group", { name: `Flip ${flip}` });
  fireEvent.click(within(row).getAllByRole("button")[coin - 1]);
}

const confirm = () => screen.getByRole("button", { name: /confirm/i });

describe("CoinFlipKeepModal", () => {
  beforeEach(() => dispatchMock.mockClear());
  afterEach(() => cleanup());

  it("keeps a coin of a single flip with one click", () => {
    mount([["Won", "Lost"]]);
    expect(screen.queryByRole("button", { name: /confirm/i })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: /tails/i }));

    expect(dispatchMock).toHaveBeenCalledExactlyOnceWith({
      type: "SelectCoinFlips",
      data: { keep_indices: [1] },
    });
  });

  it("shows every flip and sends one coin of each together", () => {
    mount([
      ["Won", "Lost"],
      ["Lost", "Won"],
      ["Won", "Lost"],
    ]);
    expect(screen.getAllByRole("group", { name: /^Flip \d$/ })).toHaveLength(3);

    pick(1, 1);
    pick(3, 2);
    expect(confirm()).toBeDisabled();
    expect(dispatchMock).not.toHaveBeenCalled();

    pick(2, 2);
    // A pick can be changed until it is sent.
    pick(3, 1);
    fireEvent.click(confirm());

    expect(dispatchMock).toHaveBeenCalledExactlyOnceWith({
      type: "SelectCoinFlips",
      data: { keep_indices: [0, 1, 0] },
    });
  });

  it("asks nothing for a flip with one coin", () => {
    mount([["Lost"], ["Won", "Lost"]]);

    pick(2, 1);
    fireEvent.click(confirm());

    expect(dispatchMock).toHaveBeenCalledExactlyOnceWith({
      type: "SelectCoinFlips",
      data: { keep_indices: [0, 0] },
    });
  });
});

/** The engine's keep prompt `serial`, over the same two flips each time. */
function setPrompt(serial: number) {
  const waitingFor: WaitingFor = {
    type: "CoinFlipKeepChoice",
    data: { player: 0, sets: [["Won", "Lost"], ["Lost", "Won"]] },
  };
  useGameStore.setState({
    gameMode: "online",
    gameState: gameStateFactory.build({
      waiting_for: waitingFor,
      // A digest of the prompt's contents: equal for equal prompts.
      derived: { waiting_for_identity: "same coins", unique_authorized_submitter: 0 },
    }),
    waitingFor,
    viewerInteraction: {
      waitingForKind: { code: "sequence", terminal: false, simultaneous: null },
      authorizedSubmitters: [0],
      canSubmit: true,
      autoPassRecommended: false,
      opportunities: [{
        interactionId: `session.0.${serial}` as InteractionId,
        response: {
          type: "schema",
          data: {
            spec: {
              type: "groupedSequence",
              data: {
                groups: [{ group: 0, min: 1, max: 1 }, { group: 1, min: 1, max: 1 }],
                unique: true,
                confirm: "explicit",
              },
            },
            candidates: [],
          },
        },
        surfaces: [],
        progress: { selected: 0, minimum: 2, maximum: 2, aggregate: null, confirmable: false },
      }],
      attachmentFans: {},
      attachmentViews: {},
      availability: { type: "inputRequired" },
    },
  });
}

describe("CardChoiceModal coin keep prompt", () => {
  beforeEach(() => {
    dispatchMock.mockClear();
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
  });
  afterEach(() => {
    cleanup();
    useGameStore.setState({ gameMode: null, gameState: null, waitingFor: null, viewerInteraction: null });
    useMultiplayerStore.setState({ activePlayerId: null });
  });

  // Two attacking Goblin Traprunners make two flip triggers. When every player is on the
  // standing Auto-pass, the answer to the first prompt brings the second one at once.
  it("starts without picks when the next prompt offers the same coins", () => {
    setPrompt(1);
    render(<CardChoiceModal />);
    pick(1, 1);
    pick(2, 2);
    // The same prompt, delivered again, keeps the picks.
    act(() => setPrompt(1));
    expect(confirm()).toBeEnabled();
    fireEvent.click(confirm());

    act(() => setPrompt(2));

    expect(confirm()).toBeDisabled();
    pick(1, 2);
    pick(2, 1);
    fireEvent.click(confirm());
    expect(dispatchMock.mock.calls.map(([action]) => action.data.keep_indices)).toEqual([
      [0, 1],
      [1, 0],
    ]);
  });
});
