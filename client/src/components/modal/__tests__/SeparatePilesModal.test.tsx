import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { WaitingFor } from "../../../adapter/types.ts";
import { GameCardPreview } from "../../card/GameCardPreview.tsx";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { CardChoiceModal } from "../CardChoiceModal.tsx";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";

const dispatchMock = vi.fn();

vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => dispatchMock,
}));

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardBackImage: () => ({ src: "card-back.png", isLoading: false }),
  useCardImage: () => ({ src: "card.png", isLoading: false, isRotated: false, isFlip: false }),
}));

let compactHeight = false;

vi.mock("../../../hooks/useIsCompactHeight.ts", () => ({
  useIsCompactHeight: () => compactHeight,
}));

function makeCreature(id: number, name: string, controller: number) {
  return buildGameObject({
    id,
    card_id: id,
    owner: controller,
    controller,
    zone: "Battlefield",
    name,
    power: 1,
    toughness: 1,
    card_types: { supertypes: [], core_types: ["Creature"], subtypes: [] },
    base_power: 1,
    base_toughness: 1,
    timestamp: 1,
    entered_battlefield_turn: 1,
  });
}

function baseState(waitingFor: WaitingFor) {
  return buildGameState({
    phase: "PreCombatMain",
    objects: buildObjectMap(
      makeCreature(10, "Grizzly Bears", 1),
      makeCreature(11, "Llanowar Elves", 1),
      makeCreature(12, "Birds of Paradise", 1),
    ),
    next_object_id: 100,
    battlefield: [10, 11, 12],
    waiting_for: waitingFor,
    next_timestamp: 2,
  });
}

describe("SeparatePilesPartitionModal (via CardChoiceModal)", () => {
  beforeEach(() => {
    dispatchMock.mockClear();
    compactHeight = false;
    const waitingFor: WaitingFor = {
      type: "SeparatePilesPartition",
      data: {
        player: 1,
        eligible: [10, 11, 12],
        remaining_subjects: [],
        completed: [],
        chooser: { kind: "Seat", player: 0 },
        source_id: 99,
      },
    };
    const state = baseState(waitingFor);
    useMultiplayerStore.setState({ activePlayerId: 1 });
    useGameStore.setState({
      gameMode: "online",
      gameState: state,
      waitingFor,
    });
  });

  afterEach(() => {
    cleanup();
  });

  it("submits an empty pile A when nothing is toggled (CR 700.3d)", () => {
    render(<CardChoiceModal />);
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "SubmitPilePartition",
      data: { pile_a: [] },
    });
  });

  it.each([
    { compact: false, chooser: { kind: "Opponent" }, instruction: /An opponent will choose one/ },
    { compact: true, chooser: { kind: "Opponent" }, instruction: /An opponent chooses one/ },
    { compact: false, chooser: { kind: "Seat", player: 1 }, instruction: /Player 2 will choose one/ },
    { compact: true, chooser: { kind: "Seat", player: 1 }, instruction: /Player 2 chooses one/ },
  ] as const)("renders the engine chooser and faces ($compact, $chooser.kind)", ({
    compact, chooser, instruction,
  }) => {
    compactHeight = compact;
    const current = useGameStore.getState().waitingFor;
    if (current?.type !== "SeparatePilesPartition") throw new Error("Expected a partition prompt");
    const waitingFor = { ...current, data: { ...current.data, chooser } };
    useGameStore.setState({
      waitingFor,
      gameState: {
        ...baseState(waitingFor),
        derived: {
          private_library_pile: {
            faces: "FaceDownFirst",
            face_down_count: 0,
            face_up_names: [],
          },
        },
      },
    });
    render(<CardChoiceModal />);
    expect(screen.getByText(instruction)).toBeInTheDocument();
    fireEvent.click(screen.getByLabelText("Llanowar Elves — Face up"));
    expect(screen.getByLabelText("Llanowar Elves — Face down")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "SubmitPilePartition",
      data: { pile_a: [11] },
    });
  });

  it("toggles cards into pile A in engine-provided order", () => {
    render(<CardChoiceModal />);
    // Toggle Llanowar Elves (id 11) and Birds of Paradise (id 12) into pile A;
    // Grizzly Bears (id 10) stays in pile B.
    fireEvent.click(screen.getByLabelText("Birds of Paradise — pile B"));
    fireEvent.click(screen.getByLabelText("Llanowar Elves — pile B"));
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "SubmitPilePartition",
      data: { pile_a: [11, 12] },
    });
  });
});

describe("SeparatePilesChoiceModal (via CardChoiceModal)", () => {
  beforeEach(() => {
    dispatchMock.mockClear();
    compactHeight = false;
    const waitingFor: WaitingFor = {
      type: "SeparatePilesChoice",
      data: {
        player: 0,
        pending: [],
        current: {
          subject: 1,
          pile_a: [10, 11],
          pile_b: [12],
        },
        source_id: 99,
      },
    };
    const state = baseState(waitingFor);
    useMultiplayerStore.setState({ activePlayerId: 0 });
    useGameStore.setState({
      gameMode: "online",
      gameState: state,
      waitingFor,
    });
  });

  afterEach(() => {
    cleanup();
    useUiStore.getState().dismissPreview();
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it.each([
    { width: 1920, compact: false, pointerType: "mouse" },
    { width: 1920, compact: false, pointerType: "touch" },
    { width: 800, compact: true, pointerType: "mouse" },
    { width: 800, compact: true, pointerType: "touch" },
  ])("inspects a public card with $pointerType at width $width", ({
    width, compact, pointerType,
  }) => {
    vi.useFakeTimers();
    vi.stubGlobal("innerWidth", width);
    compactHeight = compact;
    usePreferencesStore.setState({ cardPreviewMode: "follow", cardPreviewHoverDelayMs: 0 });
    const waitingFor = useGameStore.getState().waitingFor!;
    useGameStore.setState({
      gameState: {
        ...baseState(waitingFor),
        derived: {
          private_library_pile: {
            faces: "FaceDownFirst",
            face_down_count: 3,
            face_up_names: ["Curator of Destinies", "Birds of Paradise"],
          },
        },
      },
    });
    render(<><CardChoiceModal /><GameCardPreview /></>);
    const backs = screen.getAllByRole("img", { name: "Card back" });
    expect(backs).toHaveLength(3);
    for (const back of backs) expect(back.closest("[data-card-hover]")).toBeNull();
    expect(screen.queryByRole("img", { name: "Grizzly Bears" })).not.toBeInTheDocument();
    expect(screen.queryByRole("img", { name: "Llanowar Elves" })).not.toBeInTheDocument();

    const name = pointerType === "mouse" ? "Curator of Destinies" : "Birds of Paradise";
    const tile = screen.getByRole("group", { name });
    expect(document.querySelector("[data-card-preview]")).toBeNull();
    fireEvent.pointerEnter(tile, { pointerType });
    if (pointerType === "touch") {
      expect(document.querySelector("[data-card-preview]")).toBeNull();
      const touch = { pointerType, button: 0, isPrimary: true, pointerId: 1, clientX: 10, clientY: 10 };
      fireEvent.pointerDown(tile, touch);
      act(() => vi.advanceTimersByTime(500));
      fireEvent.pointerUp(tile, touch);
      fireEvent.click(tile);
    }

    expect(document.querySelector("[data-card-preview] img")).toHaveAttribute("alt", name);
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    expect(dispatchMock).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Choose Face Up" }));
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChoosePile",
      data: { pile: { type: "B" } },
    });
  });

  it("dispatches ChoosePile A", () => {
    render(<CardChoiceModal />);
    fireEvent.click(screen.getByRole("button", { name: "Choose Pile A" }));
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChoosePile",
      data: { pile: { type: "A" } },
    });
  });

  it("dispatches ChoosePile B", () => {
    render(<CardChoiceModal />);
    fireEvent.click(screen.getByRole("button", { name: "Choose Pile B" }));
    expect(dispatchMock).toHaveBeenCalledWith({
      type: "ChoosePile",
      data: { pile: { type: "B" } },
    });
  });
});
