import { act, cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { PlayerHand } from "../PlayerHand.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "card.png", isLoading: false, isRotated: false, isFlip: false }),
}));

const HAND = [401, 402, 403];

function setHand(seats: number) {
  const objects = HAND.map((id) => gameObjectFactory.withId(id).inHand().named(`Card ${id}`).build());
  useGameStore.setState({
    gameState: gameStateFactory
      .withPlayers({ id: 0, hand: HAND }, seats - 1)
      .withObjects(...objects)
      .build(),
    spellCosts: {},
    legalActionsByObject: {},
  });
}

function surface(container: HTMLElement, id: number) {
  return container
    .querySelector(`[data-hand-card][data-object-id="${id}"]`)!
    .querySelector<HTMLElement>(":scope > div")!;
}

afterEach(() => {
  cleanup();
  useUiStore.setState({ handZoomSourceId: null });
  useGameStore.setState({ gameState: null, spellCosts: {}, legalActionsByObject: {} });
});

// The hand fan stays visible around a hand zoom, but the one card the zoom grew
// out of must not draw a second copy behind it.
describe.each([2, 3, 4, 6])("PlayerHand zoom source, %i seats", (seats) => {
  it("hides only the zoomed card and keeps its neighbours", () => {
    setHand(seats);
    const { container } = render(<PlayerHand />);
    for (const id of HAND) expect(surface(container, id)).not.toHaveClass("opacity-0");

    act(() => useUiStore.setState({ handZoomSourceId: 402 }));

    expect(surface(container, 402)).toHaveClass("opacity-0");
    expect(surface(container, 401)).not.toHaveClass("opacity-0");
    expect(surface(container, 403)).not.toHaveClass("opacity-0");
    // Still in the layout and hit-testable: the zoom measures it, hover stays.
    expect(container.querySelector('[data-hand-card][data-object-id="402"]')).not.toBeNull();

    act(() => useUiStore.setState({ handZoomSourceId: 403 }));
    expect(surface(container, 402)).not.toHaveClass("opacity-0");
    expect(surface(container, 403)).toHaveClass("opacity-0");

    act(() => useUiStore.setState({ handZoomSourceId: null }));
    for (const id of HAND) expect(surface(container, id)).not.toHaveClass("opacity-0");
  });
});
