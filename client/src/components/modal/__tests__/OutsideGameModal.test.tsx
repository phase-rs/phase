import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { WaitingFor } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { CardChoiceModal } from "../CardChoiceModal.tsx";

const dispatchMock = vi.fn();

vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => dispatchMock,
}));

function outsideGameChoice(count: number): WaitingFor {
  return {
    type: "OutsideGameChoice",
    data: {
      player: 0,
      source_id: 1,
      choices: [
        {
          source: {
            type: "Sideboard",
            data: { sideboard_index: 0, card: { name: "Pyroclasm" } },
          },
          count,
          name: "Pyroclasm",
        },
      ],
      count: 1,
      reveal: true,
      up_to: false,
      destination: "Hand",
    },
  };
}

// CR 406.3: Face-up exile candidate, addressed by `ObjectId`. Used to verify
// the modal renders exile rows distinguishably and dispatches the
// `OutsideGameSelection::FaceUpExile` wire shape.
function outsideGameChoiceWithExile(): WaitingFor {
  return {
    type: "OutsideGameChoice",
    data: {
      player: 0,
      source_id: 1,
      choices: [
        {
          source: {
            type: "Sideboard",
            data: { sideboard_index: 0, card: { name: "Pyroclasm" } },
          },
          count: 1,
          name: "Pyroclasm",
        },
        {
          source: { type: "FaceUpExile", data: { object_id: 42 } },
          count: 1,
          name: "Pithing Needle",
        },
      ],
      count: 1,
      reveal: true,
      up_to: false,
      destination: "Hand",
    },
  };
}

function setWaitingFor(waitingFor: WaitingFor) {
  useGameStore.setState({
    gameMode: "online",
    gameState: buildGameState({ waiting_for: waitingFor, next_object_id: 100 }),
    waitingFor,
  });
}

describe("OutsideGameModal", () => {
  beforeEach(() => {
    dispatchMock.mockClear();
    useMultiplayerStore.setState({ activePlayerId: 0 });
  });

  afterEach(() => {
    cleanup();
  });

  it("clears selected copies synchronously when a new outside-game prompt replaces the old one", () => {
    setWaitingFor(outsideGameChoice(2));
    const { rerender } = render(<CardChoiceModal />);

    fireEvent.click(screen.getByRole("button", { name: /Pyroclasm/ }));
    expect(screen.getByRole("button", { name: "Confirm" })).toBeEnabled();

    setWaitingFor(outsideGameChoice(1));
    rerender(<CardChoiceModal />);

    expect(screen.getByRole("button", { name: "Confirm" })).toBeDisabled();
    expect(dispatchMock).not.toHaveBeenCalled();
  });

  it("renders a face-up exile candidate distinguishably and dispatches FaceUpExile on confirm", () => {
    // CR 406.3 + CR 400.11: Karn-class disjunction exposes both source pools
    // in a single choice list; selecting the exile candidate must produce an
    // `OutsideGameSelection::FaceUpExile` on the wire.
    setWaitingFor(outsideGameChoiceWithExile());
    render(<CardChoiceModal />);

    expect(screen.getByText("Pyroclasm")).toBeInTheDocument();
    expect(screen.getByText("Pithing Needle")).toBeInTheDocument();
    expect(screen.getByText("From exile")).toBeInTheDocument();
    expect(screen.getByText("From sideboard")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /Pithing Needle/ }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));

    expect(dispatchMock).toHaveBeenCalledTimes(1);
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChooseOutsideGameCards",
      data: {
        selections: [{ type: "FaceUpExile", data: { object_id: 42 } }],
      },
    });
  });

  it("offers the revealed companion as a card outside the game and dispatches Companion on confirm", () => {
    // CR 702.139a + CR 400.11: a revealed, not-yet-used companion is still outside
    // the game, so a Living Wish-class search offers it beside the sideboard.
    const waitingFor: WaitingFor = {
      type: "OutsideGameChoice",
      data: {
        player: 0,
        source_id: 1,
        choices: [
          {
            source: {
              type: "Sideboard",
              data: { sideboard_index: 0, card: { name: "Pyroclasm" } },
            },
            count: 1,
            name: "Pyroclasm",
          },
          {
            source: { type: "Companion", data: { card: { name: "Lurrus of the Dream-Den" } } },
            count: 1,
            name: "Lurrus of the Dream-Den",
          },
        ],
        count: 1,
        reveal: true,
        up_to: false,
        destination: "Hand",
      },
    };
    setWaitingFor(waitingFor);
    render(<CardChoiceModal />);

    expect(screen.getByText("From companion")).toBeInTheDocument();
    expect(screen.getByText("From sideboard")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /Lurrus of the Dream-Den/ }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));

    expect(dispatchMock).toHaveBeenCalledTimes(1);
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChooseOutsideGameCards",
      data: { selections: [{ type: "Companion" }] },
    });
  });

  it("caps per-entry selection at engine max_selectable while preserving sideboard copy count for DifferentNames prompts", () => {
    const waitingFor: WaitingFor = {
      type: "OutsideGameChoice",
      data: {
        player: 0,
        source_id: 1,
        choices: [
          {
            source: {
              type: "Sideboard",
              data: { sideboard_index: 0, card: { name: "Pyroclasm" } },
            },
            count: 2,
            name: "Pyroclasm",
            max_selectable: 1,
            conflict_keys: ["Name:pyroclasm"],
          },
          {
            source: {
              type: "Sideboard",
              data: { sideboard_index: 1, card: { name: "Dark Ritual" } },
            },
            count: 1,
            name: "Dark Ritual",
            max_selectable: 1,
            conflict_keys: ["Name:dark ritual"],
          },
        ],
        count: 2,
        reveal: true,
        up_to: false,
        destination: "Hand",
        selection_mode: "DifferentNames",
        stage: {
          type: "RevealForSubsetChoice",
          data: { chooser: "Opponent", choose_count: 1 },
        },
      },
    };
    setWaitingFor(waitingFor);
    render(<CardChoiceModal />);

    expect(
      screen.getByText("Choose 2 with different names"),
    ).toBeInTheDocument();
    expect(screen.getByText("x2")).toBeInTheDocument();

    const pyroBtn = screen.getByRole("button", { name: /Pyroclasm/ });
    const confirmBtn = screen.getByRole("button", { name: "Confirm" });

    // First click selects 1 copy (1/x2); Confirm still disabled (need 2).
    fireEvent.click(pyroBtn);
    expect(screen.getByText("1/x2")).toBeInTheDocument();
    expect(confirmBtn).toBeDisabled();

    // Second click toggles Pyroclasm back off (0 ↔ 1), never 2/x2.
    fireEvent.click(pyroBtn);
    expect(screen.getByText("x2")).toBeInTheDocument();
    expect(confirmBtn).toBeDisabled();

    // Selecting both distinct cards enables Confirm and dispatches both.
    fireEvent.click(pyroBtn);
    fireEvent.click(screen.getByRole("button", { name: /Dark Ritual/ }));
    expect(confirmBtn).toBeEnabled();
    fireEvent.click(confirmBtn);

    expect(dispatchMock).toHaveBeenCalledTimes(1);
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChooseOutsideGameCards",
      data: {
        selections: [
          { type: "Sideboard", data: { sideboard_index: 0 } },
          { type: "Sideboard", data: { sideboard_index: 1 } },
        ],
      },
    });
  });

  it("renders revealed-cards title on Stage 2 ChooseRevealedSubset and dispatches the chosen entry", () => {
    const waitingFor: WaitingFor = {
      type: "OutsideGameChoice",
      data: {
        player: 0,
        source_id: 1,
        choices: [
          {
            source: {
              type: "Sideboard",
              data: { sideboard_index: 0, card: { name: "Pyroclasm" } },
            },
            count: 1,
            name: "Pyroclasm",
          },
          {
            source: {
              type: "Sideboard",
              data: { sideboard_index: 1, card: { name: "Dark Ritual" } },
            },
            count: 1,
            name: "Dark Ritual",
          },
        ],
        count: 1,
        reveal: false,
        up_to: false,
        destination: "Hand",
        stage: { type: "ChooseRevealedSubset", data: { owner: 1 } },
      },
    };
    setWaitingFor(waitingFor);
    render(<CardChoiceModal />);

    expect(screen.getByText("Choose From Revealed Cards")).toBeInTheDocument();
    expect(screen.getByText("Choose 1")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /Dark Ritual/ }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));

    expect(dispatchMock).toHaveBeenCalledTimes(1);
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChooseOutsideGameCards",
      data: {
        selections: [{ type: "Sideboard", data: { sideboard_index: 1 } }],
      },
    });
  });

  it("renders subtitleUpToDifferentNames from engine selection_mode without reading constraint", () => {
    const waitingFor: WaitingFor = {
      type: "OutsideGameChoice",
      data: {
        player: 0,
        source_id: 1,
        choices: [
          {
            source: {
              type: "Sideboard",
              data: { sideboard_index: 0, card: { name: "Pyroclasm" } },
            },
            count: 2,
            name: "Pyroclasm",
            max_selectable: 1,
            conflict_keys: ["Name:pyroclasm"],
          },
          {
            source: {
              type: "Sideboard",
              data: { sideboard_index: 1, card: { name: "Dark Ritual" } },
            },
            count: 1,
            name: "Dark Ritual",
            max_selectable: 1,
            conflict_keys: ["Name:dark ritual"],
          },
        ],
        count: 2,
        reveal: true,
        up_to: true,
        destination: "Hand",
        selection_mode: "DifferentNames",
      },
    };
    setWaitingFor(waitingFor);
    render(<CardChoiceModal />);

    expect(
      screen.getByText("Choose up to 2 with different names"),
    ).toBeInTheDocument();

    // Up-to allows confirming 0 or 1 distinct card while capping per-entry at 1.
    const confirmBtn = screen.getByRole("button", { name: "Confirm" });
    expect(confirmBtn).toBeEnabled();

    fireEvent.click(screen.getByRole("button", { name: /Pyroclasm/ }));
    expect(screen.getByText("1/x2")).toBeInTheDocument();
    fireEvent.click(confirmBtn);

    expect(dispatchMock).toHaveBeenCalledTimes(1);
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChooseOutsideGameCards",
      data: {
        selections: [{ type: "Sideboard", data: { sideboard_index: 0 } }],
      },
    });
  });

  it("prevents confirming same-name Sideboard + Companion Lurrus pair while allowing either distinct pair", () => {
    // F3 (CR 201.2b + CR 702.139a): Vintage sideboard Lurrus + Companion Lurrus
    // share engine-published conflict_keys; selecting one disables the other
    // without React interpreting `constraint`.
    const waitingFor: WaitingFor = {
      type: "OutsideGameChoice",
      data: {
        player: 0,
        source_id: 1,
        choices: [
          {
            source: {
              type: "Sideboard",
              data: {
                sideboard_index: 0,
                card: { name: "Lurrus of the Dream-Den" },
              },
            },
            count: 2,
            name: "Lurrus of the Dream-Den",
            max_selectable: 1,
            conflict_keys: ["Name:lurrus of the dream-den"],
          },
          {
            source: {
              type: "Sideboard",
              data: { sideboard_index: 1, card: { name: "Dark Ritual" } },
            },
            count: 1,
            name: "Dark Ritual",
            max_selectable: 1,
            conflict_keys: ["Name:dark ritual"],
          },
          {
            source: {
              type: "Companion",
              data: { card: { name: "Lurrus of the Dream-Den" } },
            },
            count: 1,
            name: "Lurrus of the Dream-Den",
            max_selectable: 1,
            conflict_keys: ["Name:lurrus of the dream-den"],
          },
        ],
        count: 2,
        reveal: true,
        up_to: false,
        destination: "Hand",
        selection_mode: "DifferentNames",
        stage: {
          type: "RevealForSubsetChoice",
          data: { chooser: "Opponent", choose_count: 1 },
        },
      },
    };
    setWaitingFor(waitingFor);
    render(<CardChoiceModal />);

    const sideboardLurrus = screen.getByRole("button", {
      name: /Lurrus of the Dream-Den.*From sideboard/i,
    });
    const companionLurrus = screen.getByRole("button", {
      name: /Lurrus of the Dream-Den.*From companion/i,
    });
    const darkRitual = screen.getByRole("button", { name: /Dark Ritual/i });
    const confirmBtn = screen.getByRole("button", { name: "Confirm" });

    // Selecting Sideboard Lurrus disables Companion Lurrus; Confirm stays disabled.
    fireEvent.click(sideboardLurrus);
    expect(companionLurrus).toBeDisabled();
    fireEvent.click(companionLurrus);
    expect(confirmBtn).toBeDisabled();

    // Selecting Dark Ritual enables Confirm and dispatches [Sideboard(0), Sideboard(1)].
    fireEvent.click(darkRitual);
    expect(confirmBtn).toBeEnabled();
    fireEvent.click(confirmBtn);
    expect(dispatchMock).toHaveBeenLastCalledWith({
      type: "ChooseOutsideGameCards",
      data: {
        selections: [
          { type: "Sideboard", data: { sideboard_index: 0 } },
          { type: "Sideboard", data: { sideboard_index: 1 } },
        ],
      },
    });

    // Deselecting Sideboard Lurrus re-enables Companion Lurrus; selecting
    // Companion Lurrus + Dark Ritual dispatches [Sideboard(1), Companion].
    dispatchMock.mockClear();
    fireEvent.click(sideboardLurrus);
    expect(companionLurrus).toBeEnabled();
    fireEvent.click(companionLurrus);
    expect(sideboardLurrus).toBeDisabled();
    expect(confirmBtn).toBeEnabled();
    fireEvent.click(confirmBtn);
    expect(dispatchMock).toHaveBeenCalledTimes(1);
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChooseOutsideGameCards",
      data: {
        selections: [
          { type: "Sideboard", data: { sideboard_index: 1 } },
          { type: "Companion" },
        ],
      },
    });
  });

  it("prevents confirming split-card Fire + Ice pair using engine conflict_keys without constraint", () => {
    // F2 + F3 (CR 709.4a + CR 201.2b): Fire and Ice have different display names
    // but share conflict_keys `["Name:fire", "Name:ice"]`.
    const waitingFor: WaitingFor = {
      type: "OutsideGameChoice",
      data: {
        player: 0,
        source_id: 1,
        choices: [
          {
            source: {
              type: "Sideboard",
              data: { sideboard_index: 0, card: { name: "Fire" } },
            },
            count: 1,
            name: "Fire",
            max_selectable: 1,
            conflict_keys: ["Name:fire", "Name:ice"],
          },
          {
            source: {
              type: "Sideboard",
              data: { sideboard_index: 1, card: { name: "Ice" } },
            },
            count: 1,
            name: "Ice",
            max_selectable: 1,
            conflict_keys: ["Name:fire", "Name:ice"],
          },
          {
            source: {
              type: "Sideboard",
              data: { sideboard_index: 2, card: { name: "Dark Ritual" } },
            },
            count: 1,
            name: "Dark Ritual",
            max_selectable: 1,
            conflict_keys: ["Name:dark ritual"],
          },
        ],
        count: 2,
        reveal: true,
        up_to: false,
        destination: "Hand",
        selection_mode: "DifferentNames",
      },
    };
    setWaitingFor(waitingFor);
    render(<CardChoiceModal />);

    const fireBtn = screen.getByRole("button", { name: /^Fire/i });
    const iceBtn = screen.getByRole("button", { name: /^Ice/i });
    const ritualBtn = screen.getByRole("button", { name: /Dark Ritual/i });
    const confirmBtn = screen.getByRole("button", { name: "Confirm" });

    fireEvent.click(fireBtn);
    expect(iceBtn).toBeDisabled();
    fireEvent.click(iceBtn);
    expect(confirmBtn).toBeDisabled();

    fireEvent.click(ritualBtn);
    expect(confirmBtn).toBeEnabled();
    fireEvent.click(confirmBtn);
    expect(dispatchMock).toHaveBeenCalledTimes(1);
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChooseOutsideGameCards",
      data: {
        selections: [
          { type: "Sideboard", data: { sideboard_index: 0 } },
          { type: "Sideboard", data: { sideboard_index: 2 } },
        ],
      },
    });
  });

  it("renders LimitedBasicLand rows, enforces conflict_keys against physical sideboard Forest, and dispatches LimitedBasicLand on confirm", () => {
    // F4 (CR 100.4b + CR 305.6 + CR 201.2b): Limited basic-land supply rows
    // render with "From basic land supply", respect mutual exclusion with a
    // physical sideboard Forest via `conflict_keys`, and dispatch the typed
    // `OutsideGameSelection::LimitedBasicLand` wire shape.
    const waitingFor: WaitingFor = {
      type: "OutsideGameChoice",
      data: {
        player: 0,
        source_id: 1,
        choices: [
          {
            source: {
              type: "Sideboard",
              data: { sideboard_index: 0, card: { name: "Forest" } },
            },
            count: 1,
            name: "Forest",
            max_selectable: 1,
            conflict_keys: ["Name:forest"],
          },
          {
            source: {
              type: "LimitedBasicLand",
              data: { land_type: "Forest", card: { name: "Forest" } },
            },
            count: 2,
            name: "Forest",
            max_selectable: 1,
            conflict_keys: ["Name:forest"],
          },
          {
            source: {
              type: "LimitedBasicLand",
              data: { land_type: "Swamp", card: { name: "Swamp" } },
            },
            count: 2,
            name: "Swamp",
            max_selectable: 1,
            conflict_keys: ["Name:swamp"],
          },
        ],
        count: 2,
        reveal: true,
        up_to: false,
        destination: "Hand",
        selection_mode: "DifferentNames",
        stage: {
          type: "RevealForSubsetChoice",
          data: { chooser: "Opponent", choose_count: 1 },
        },
      },
    };
    setWaitingFor(waitingFor);
    render(<CardChoiceModal />);

    expect(screen.getAllByText("From basic land supply")).toHaveLength(2);

    const sideboardForest = screen.getByRole("button", {
      name: /Forest.*From sideboard/i,
    });
    const supplyForest = screen.getByRole("button", {
      name: /Forest.*From basic land supply/i,
    });
    const supplySwamp = screen.getByRole("button", {
      name: /Swamp.*From basic land supply/i,
    });
    const confirmBtn = screen.getByRole("button", { name: "Confirm" });

    // Selecting physical sideboard Forest disables LimitedBasicLand(Forest).
    fireEvent.click(sideboardForest);
    expect(supplyForest).toBeDisabled();
    fireEvent.click(supplyForest);
    expect(confirmBtn).toBeDisabled();

    // Deselecting sideboard Forest re-enables LimitedBasicLand(Forest); selecting
    // [LimitedBasicLand(Forest), LimitedBasicLand(Swamp)] dispatches both.
    fireEvent.click(sideboardForest);
    expect(supplyForest).toBeEnabled();
    fireEvent.click(supplyForest);
    expect(sideboardForest).toBeDisabled();
    fireEvent.click(supplySwamp);
    expect(confirmBtn).toBeEnabled();
    fireEvent.click(confirmBtn);

    expect(dispatchMock).toHaveBeenCalledTimes(1);
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChooseOutsideGameCards",
      data: {
        selections: [
          { type: "LimitedBasicLand", data: { land_type: "Forest" } },
          { type: "LimitedBasicLand", data: { land_type: "Swamp" } },
        ],
      },
    });
  });
});
