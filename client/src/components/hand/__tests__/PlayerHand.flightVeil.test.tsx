import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction } from "../../../adapter/types.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { handFanVerticalMetrics } from "../handFanPresentation.ts";
import { PlayerHand } from "../PlayerHand.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({
    src: "card.png",
    isLoading: false,
    isRotated: false,
    isFlip: false,
  }),
}));

const GRAVEYARD_CARD = 301;
const HAND_CARD = 302;

function castSpell(objectId: number): GameAction {
  return { type: "CastSpell", data: { object_id: objectId, card_id: 1, targets: [] } };
}

/** Hand card H plus a castable graveyard card G, which the fan renders as a wing card. */
function setGraveyardWingState({
  hand = [HAND_CARD],
  graveyard = [GRAVEYARD_CARD],
}: { hand?: number[]; graveyard?: number[] } = {}) {
  const gyCard = gameObjectFactory.withId(GRAVEYARD_CARD).inGraveyard().named("Encore Card").build();
  const handCard = gameObjectFactory.withId(HAND_CARD).inHand().named("Hand Card").build();
  const gameState = gameStateFactory
    .withPlayers({ id: 0, hand, graveyard }, 1)
    .withObjects(gyCard, handCard)
    .build();
  useGameStore.setState({
    gameState,
    spellCosts: {},
    legalActionsByObject: graveyard.includes(GRAVEYARD_CARD)
      ? { [String(GRAVEYARD_CARD)]: [castSpell(GRAVEYARD_CARD)] }
      : {},
  });
}

const surfaces = [
  {
    name: "own-hand card",
    id: HAND_CARD,
    selector: `[data-hand-card][data-object-id="${HAND_CARD}"]`,
    remove: () => setGraveyardWingState({ hand: [] }),
  },
  {
    name: "castable graveyard fan card",
    id: GRAVEYARD_CARD,
    selector: `[data-zone-fan-card][data-object-id="${GRAVEYARD_CARD}"]`,
    remove: () => setGraveyardWingState({ graveyard: [] }),
  },
];

beforeEach(() => {
  useAnimationStore.getState().clearQueue();
  setGraveyardWingState();
});

afterEach(() => {
  cleanup();
  useAnimationStore.getState().clearQueue();
  useGameStore.setState({ gameState: null, spellCosts: {}, legalActionsByObject: {} });
});

describe.each(surfaces)("PlayerHand flight veil: $name", ({ id, selector, remove }) => {
  function node(container: HTMLElement) {
    return container.querySelector<HTMLElement>(selector);
  }

  it("mounts hidden with no entrance when its object is already flight-veiled", () => {
    useAnimationStore.getState().veilFlight(id);

    const { container } = render(<PlayerHand />);

    expect(node(container)!.style.visibility).toBe("hidden");
    expect(node(container)!.classList.contains("invisible")).toBe(true);
    expect(node(container)!.style.opacity).toBe("1");
  });

  it("stays hidden through its exit when the layout projection clears the inline visibility", () => {
    const { container } = render(<PlayerHand />);
    const surface = node(container)!;

    // The real order: the board flight's veil is held before the zone commit
    // removes the hand card and starts its exit. The exit runs while the
    // fan re-lays out, and framer's layout projection writes its own styles
    // onto the motion element every frame, resetting the inline visibility.
    act(() => useAnimationStore.getState().veilFlight(id));
    expect(surface.style.visibility).toBe("hidden");
    act(() => remove());
    surface.style.visibility = "";

    expect(surface.classList.contains("invisible")).toBe(true);

    // The flight settles while the exit fade is still running: the exit latch
    // must keep it hidden without relying on the cleared inline style.
    act(() => useAnimationStore.getState().unveilFlight(id));
    surface.style.visibility = "";
    expect(surface.classList.contains("invisible")).toBe(true);
  });

  it("keeps today's entrance when it mounts unveiled", () => {
    const { container } = render(<PlayerHand />);

    const restingY = handFanVerticalMetrics(false).restingY;
    expect(node(container)!.style.opacity).toBe("0");
    expect(node(container)!.style.transform).toBe(`translateY(${restingY + 10}px)`);
    expect(node(container)!.style.visibility).toBe("");
  });

  it("shows without replaying the entrance once the flight releases it", () => {
    useAnimationStore.getState().veilFlight(id);
    const { container } = render(<PlayerHand />);

    act(() => useAnimationStore.getState().unveilFlight(id));

    expect(node(container)!.style.visibility).toBe("");
    expect(node(container)!.style.opacity).toBe("1");
  });

  it("stays hidden through an exit that began while veiled", () => {
    useAnimationStore.getState().veilFlight(id);
    const { container } = render(<PlayerHand />);

    act(() => remove());
    act(() => useAnimationStore.getState().unveilFlight(id));

    // Still mounted: the exit animation is running.
    expect(node(container)).not.toBeNull();
    expect(node(container)!.style.visibility).toBe("hidden");
  });

  it("shows again once it re-enters mid-exit and the flight releases it", () => {
    useAnimationStore.getState().veilFlight(id);
    const { container } = render(<PlayerHand />);
    const surface = node(container);

    act(() => remove());
    act(() => setGraveyardWingState());
    act(() => useAnimationStore.getState().unveilFlight(id));

    // Same node: the re-added card reused the exiting instance.
    expect(node(container)).toBe(surface);
    expect(node(container)!.style.visibility).toBe("");
  });
});

describe("PlayerHand flight veil: launch takeover", () => {
  it("keeps the hand copy hidden when it begins leaving in the same batch a board flight veils it", () => {
    const { container } = render(<PlayerHand />);
    const surface = container.querySelector<HTMLElement>(
      `[data-hand-card][data-object-id="${HAND_CARD}"]`,
    );

    // The launch commit removes the card from the hand while the landing's
    // flight takes the veil for it: its exit fade must never paint.
    act(() => {
      setGraveyardWingState({ hand: [] });
      useAnimationStore.getState().veilFlight(HAND_CARD);
    });

    expect(surface).not.toBeNull();
    expect(surface!.style.visibility).toBe("hidden");
    act(() => useAnimationStore.getState().unveilFlight(HAND_CARD));
  });

  it("leaves the hand copy visible when it leaves the hand with no flight", () => {
    const { container } = render(<PlayerHand />);
    const surface = container.querySelector<HTMLElement>(
      `[data-hand-card][data-object-id="${HAND_CARD}"]`,
    );

    act(() => setGraveyardWingState({ hand: [] }));

    expect(surface).not.toBeNull();
    expect(surface!.style.visibility).toBe("");
    expect(surface!.classList.contains("invisible")).toBe(false);
  });

  it("hides an already-exiting hand copy once the flight veil reaches it", () => {
    const { container } = render(<PlayerHand />);
    const surface = container.querySelector<HTMLElement>(
      `[data-hand-card][data-object-id="${HAND_CARD}"]`,
    );

    act(() => setGraveyardWingState({ hand: [] }));
    expect(surface!.style.visibility).toBe("");

    act(() => useAnimationStore.getState().veilFlight(HAND_CARD));

    expect(surface).not.toBeNull();
    expect(surface!.style.visibility).toBe("hidden");
    act(() => useAnimationStore.getState().unveilFlight(HAND_CARD));
  });
});

describe("PlayerHand flight veil: per-object keying", () => {
  it("hides only the veiled card's surface", () => {
    useAnimationStore.getState().veilFlight(GRAVEYARD_CARD);

    const { container } = render(<PlayerHand />);

    const fanCard = container.querySelector<HTMLElement>(
      `[data-zone-fan-card][data-object-id="${GRAVEYARD_CARD}"]`,
    );
    const handCard = container.querySelector<HTMLElement>(
      `[data-hand-card][data-object-id="${HAND_CARD}"]`,
    );
    expect(fanCard!.style.visibility).toBe("hidden");
    expect(handCard!.style.visibility).toBe("");
  });
});
