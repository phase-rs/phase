import { act, cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { GameCardPreview } from "../../card/GameCardPreview.tsx";
import { PlayerHand } from "../PlayerHand.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardBackImage: () => ({ src: "card-back.png", isLoading: false }),
  useCardImage: () => ({ src: "card.png", isLoading: false, isRotated: false, isFlip: false }),
}));

vi.mock("../../../hooks/useEngineCardData.ts", () => ({
  useEngineCardData: () => null,
  useCardParseDetails: () => null,
  useCardRulings: () => [],
}));

const HAND = [401, 402, 403];

/** `seats` real players: seat 0 holds the hand, every other seat holds one card of its own. */
function setHand(seats: number) {
  const mine = HAND.map((id) => gameObjectFactory.withId(id).inHand().named(`Card ${id}`).build());
  const theirs = Array.from({ length: seats - 1 }, (_, i) =>
    gameObjectFactory.withId(500 + i).inHand().named(`Theirs ${i}`).build(),
  );
  const players = [
    { id: 0, hand: HAND },
    ...theirs.map((card, i) => ({ id: i + 1, hand: [card.id] })),
  ];
  useGameStore.setState({
    gameState: gameStateFactory
      .withPlayers(...players)
      .withObjects(...mine, ...theirs)
      .build(),
    spellCosts: {},
    legalActionsByObject: {},
  });
}

function outer(container: HTMLElement, id: number) {
  return container.querySelector<HTMLElement>(`[data-hand-card][data-object-id="${id}"]`)!;
}

function face(container: HTMLElement, id: number) {
  return outer(container, id).querySelector<HTMLElement>(":scope > div")!;
}

/** The pieces jsdom lacks: the hovered hand card reports `:hover` and a rect. */
function hoverCard(container: HTMLElement, id: number) {
  const source = outer(container, id);
  vi.spyOn(source, "matches").mockImplementation((selector) => selector === ":hover");
  vi.spyOn(source, "getBoundingClientRect").mockReturnValue({
    bottom: 700, height: 140, left: 400, right: 500, top: 560, width: 100, x: 400, y: 560,
    toJSON: () => ({}),
  });
  Object.defineProperty(source, "offsetWidth", { configurable: true, value: 100 });
  fireEvent.mouseEnter(source);
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  useUiStore.setState({
    handZoomSourceId: null,
    inspectedObjectId: null,
    previewSource: null,
    isDragging: false,
  });
  useGameStore.setState({ gameState: null, spellCosts: {}, legalActionsByObject: {} });
});

// The hand fan stays visible around a hand zoom, but the one card the zoom grew
// out of must not draw a second copy behind it.
describe.each([2, 3, 4, 6])("PlayerHand zoom source, %i seats", (seats) => {
  it("hides only the zoomed card's face and keeps its neighbours", () => {
    setHand(seats);
    expect(useGameStore.getState().gameState?.players).toHaveLength(seats);
    const { container } = render(<PlayerHand />);
    for (const id of HAND) expect(face(container, id)).not.toHaveClass("opacity-0");

    act(() => useUiStore.setState({ handZoomSourceId: 402 }));

    expect(face(container, 402)).toHaveClass("opacity-0");
    expect(face(container, 401)).not.toHaveClass("opacity-0");
    expect(face(container, 403)).not.toHaveClass("opacity-0");

    // The outer element stays in layout and hit-testable: the zoom measures it
    // and its hover keeps the zoom alive. None of the "gone" classes, no inline
    // visibility, same box as its neighbours.
    const kept = outer(container, 402);
    expect(kept).not.toHaveClass("hidden", "invisible", "w-0", "opacity-0", "pointer-events-none");
    expect(kept.style.visibility).toBe("");
    expect(kept.style.display).toBe("");
    expect(kept.style.pointerEvents).toBe("");
    expect(kept.getAttribute("data-hand-held-source")).toBeNull();

    act(() => useUiStore.setState({ handZoomSourceId: 403 }));
    expect(face(container, 402)).not.toHaveClass("opacity-0");
    expect(face(container, 403)).toHaveClass("opacity-0");

    act(() => useUiStore.setState({ handZoomSourceId: null }));
    for (const id of HAND) expect(face(container, id)).not.toHaveClass("opacity-0");
  });
});

describe("PlayerHand zoom source with the real preview", () => {
  it("stays hidden through the zoom's exit and is released after it", async () => {
    setHand(3);
    const { container } = render(
      <>
        <PlayerHand />
        <GameCardPreview />
      </>,
    );

    hoverCard(container, 402);
    await waitFor(() => expect(face(container, 402)).toHaveClass("opacity-0"));
    expect(face(container, 401)).not.toHaveClass("opacity-0");
    expect(face(container, 403)).not.toHaveClass("opacity-0");

    // Dismiss: the zoom starts its exit, and the card stays hidden until it ends.
    act(() => useUiStore.getState().inspectObject(null));
    expect(container.querySelector("[data-card-preview]")).not.toBeNull();
    expect(face(container, 402)).toHaveClass("opacity-0");

    await waitFor(() => expect(container.querySelector("[data-card-preview]")).toBeNull());
    expect(useUiStore.getState().handZoomSourceId).toBeNull();
    expect(face(container, 402)).not.toHaveClass("opacity-0");
  });

  it("never hides the card being dragged, even while the zoom is still exiting", async () => {
    setHand(2);
    const { container } = render(
      <>
        <PlayerHand />
        <GameCardPreview />
      </>,
    );

    hoverCard(container, 402);
    await waitFor(() => expect(face(container, 402)).toHaveClass("opacity-0"));

    // What a drag start does (PlayerHand onDragStart): flag the drag and dismiss.
    act(() => {
      useUiStore.getState().setDragging(true);
      useUiStore.getState().inspectObject(null);
    });

    // The zoom is still exiting and still owns the id...
    expect(container.querySelector("[data-card-preview]")).not.toBeNull();
    expect(useUiStore.getState().handZoomSourceId).toBe(402);
    // ...but the dragged card is already back on screen.
    expect(face(container, 402)).not.toHaveClass("opacity-0");
  });
});
