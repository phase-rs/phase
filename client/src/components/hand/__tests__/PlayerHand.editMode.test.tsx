import { act, cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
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

function setHand() {
  const mine = HAND.map((id) => gameObjectFactory.withId(id).inHand().named(`Card ${id}`).build());
  useGameStore.setState({
    gameState: gameStateFactory.withPlayers({ id: 0, hand: HAND }, { id: 1, hand: [] }).withObjects(...mine).build(),
    spellCosts: {},
    legalActionsByObject: {},
  });
}

afterEach(() => {
  cleanup();
  useUiStore.setState({ flexEditMode: false });
  useGameStore.setState({ gameMode: null, gameState: null, waitingFor: null, spellCosts: {}, legalActions: [], legalActionsByObject: {} });
});

// The slim bar's resting hand strip lies over the table's lands/support seam
// grip. In Customize Layout the empty strip takes no presses so the grip can be
// grabbed, while the cards (children of the tap-through lift wrapper) still do.
describe("PlayerHand strip in Customize Layout", () => {
  const parts = (container: HTMLElement) => ({
    strip: container.querySelector<HTMLElement>("[data-player-hand]")!,
    lift: container.querySelector<HTMLElement>("[data-hand-lift]")!,
  });
  const ownsPresses = (element: HTMLElement) => element.className.includes("[pointer-events:var(--tap-through-events,auto)]");

  it.each([
    { slimBar: true, edit: true, disabled: false, tapThrough: true },
    { slimBar: true, edit: false, disabled: false, tapThrough: false },
    { slimBar: false, edit: true, disabled: false, tapThrough: false },
    { slimBar: false, edit: false, disabled: false, tapThrough: false },
    // A board choice that disables the hand keeps its cards disabled in Customize Layout too.
    { slimBar: true, edit: true, disabled: true, tapThrough: false },
  ])("slimBar=$slimBar edit=$edit disabled=$disabled: tap-through=$tapThrough", ({ slimBar, edit, disabled, tapThrough }) => {
    setHand();
    useUiStore.setState({ flexEditMode: edit });
    const { container } = render(<PlayerHand slimBar={slimBar} interactionDisabled={disabled} />);
    const { strip, lift } = parts(container);
    expect(strip.hasAttribute("data-tap-through")).toBe(tapThrough);
    expect(lift.hasAttribute("data-tap-through")).toBe(tapThrough);
    // The strip's own press utility goes only with the tap-through box: a utility would beat the components-layer rule.
    expect(ownsPresses(strip)).toBe(slimBar && !tapThrough && !disabled);
    expect(strip.classList.contains("pointer-events-none")).toBe(disabled);
    // Cards sit under the tap-through lift wrapper (the slim hand interposes its
    // own clipping layer) and carry no pointer-events of their own.
    const cards = container.querySelectorAll<HTMLElement>("[data-hand-card]");
    expect(cards).toHaveLength(HAND.length);
    for (const card of cards) {
      expect(lift.contains(card)).toBe(true);
      expect(card.className).not.toMatch(/pointer-events/);
    }
  });

  it("follows Customize Layout being toggled on an open hand", () => {
    setHand();
    const { container } = render(<PlayerHand slimBar />);
    expect(parts(container).strip.hasAttribute("data-tap-through")).toBe(false);
    act(() => useUiStore.setState({ flexEditMode: true }));
    expect(parts(container).strip.hasAttribute("data-tap-through")).toBe(true);
    act(() => useUiStore.setState({ flexEditMode: false }));
    expect(parts(container).strip.hasAttribute("data-tap-through")).toBe(false);
    expect(ownsPresses(parts(container).strip)).toBe(true);
  });
});
