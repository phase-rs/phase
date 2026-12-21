import { act, cleanup, fireEvent, render } from "@testing-library/react";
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

// The slim bar's strip and lift wrapper take no presses in the slim layout
// (resting or raised), so what paints beneath them (the grip in Customize
// Layout, the land row always) receives the press. The cards carry the
// tap-through gate and still take their own; the resting peek band holds the
// slim empty-click surface that raises and lowers the hand. Outside the slim
// layout the strip and lift keep owning their presses as before.
describe("PlayerHand strip in Customize Layout", () => {
  const parts = (container: HTMLElement) => ({
    strip: container.querySelector<HTMLElement>("[data-player-hand]")!,
    lift: container.querySelector<HTMLElement>("[data-hand-lift]")!,
    raiseTarget: container.querySelector<HTMLElement>("[data-hand-raise-target]"),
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
    const { strip, lift, raiseTarget } = parts(container);
    expect(strip.hasAttribute("data-tap-through")).toBe(tapThrough);
    expect(lift.hasAttribute("data-tap-through")).toBe(tapThrough);
    // Only the slim layout takes pointer events off the empty boxes: the strip
    // is pointer-events-none at rest and when raised (Customize Layout marks
    // both data-tap-through for the grip), the lift wrapper only in slim.
    expect(ownsPresses(strip)).toBe(false);
    expect(ownsPresses(lift)).toBe(false);
    expect(lift.classList.contains("pointer-events-none")).toBe(slimBar);
    expect(strip.classList.contains("pointer-events-none")).toBe((slimBar && !tapThrough) || disabled);
    expect(strip.classList.contains("[--tap-through-events:none]")).toBe(disabled);
    // The peek-band raise target is the slim empty-click surface; it disappears
    // in Customize Layout and when the hand is disabled.
    expect(raiseTarget != null).toBe(slimBar && !tapThrough && !disabled);
    if (raiseTarget) {
      expect(ownsPresses(raiseTarget)).toBe(true);
      expect(raiseTarget).toHaveAttribute("aria-hidden");
      expect(raiseTarget.className).toContain("h-[var(--hand-card-peek)]");
    }
    // The cards own the press in slim, gated by --tap-through-events (and, when
    // the card carries, the existing data-carry-slot rule hands it to the face).
    const cards = container.querySelectorAll<HTMLElement>("[data-hand-card]");
    expect(cards).toHaveLength(HAND.length);
    for (const card of cards) {
      expect(lift.contains(card)).toBe(true);
      expect(ownsPresses(card)).toBe(slimBar);
    }
  });

  it("follows Customize Layout being toggled on an open hand", () => {
    setHand();
    const { container } = render(<PlayerHand slimBar />);
    expect(parts(container).strip.hasAttribute("data-tap-through")).toBe(false);
    expect(parts(container).raiseTarget).not.toBeNull();
    act(() => useUiStore.setState({ flexEditMode: true }));
    expect(parts(container).strip.hasAttribute("data-tap-through")).toBe(true);
    expect(parts(container).raiseTarget).toBeNull();
    expect(parts(container).strip.classList.contains("pointer-events-none")).toBe(false);
    act(() => useUiStore.setState({ flexEditMode: false }));
    expect(parts(container).strip.hasAttribute("data-tap-through")).toBe(false);
    expect(parts(container).strip.classList.contains("pointer-events-none")).toBe(true);
    expect(parts(container).raiseTarget).not.toBeNull();
    expect(ownsPresses(parts(container).strip)).toBe(false);
    expect(ownsPresses(parts(container).lift)).toBe(false);
    expect(parts(container).lift.classList.contains("pointer-events-none")).toBe(true);
    for (const card of parts(container).lift.querySelectorAll<HTMLElement>("[data-hand-card]")) {
      expect(ownsPresses(card)).toBe(true);
    }
  });

  it("raises and lowers the slim hand through the peek-band surface, keeping the strip transparent", () => {
    setHand();
    const { container } = render(<PlayerHand slimBar />);
    const { strip, lift, raiseTarget } = parts(container);
    expect(raiseTarget).not.toBeNull();
    expect(strip).not.toHaveAttribute("data-hand-raised");
    fireEvent.click(raiseTarget!);
    expect(strip).toHaveAttribute("data-hand-raised");
    // The raised hand keeps the strip pointer-events-none: the raise target
    // stays the only empty-click surface and is still under the cards.
    expect(strip.classList.contains("pointer-events-none")).toBe(true);
    expect(lift.classList.contains("pointer-events-none")).toBe(true);
    expect(parts(container).raiseTarget).not.toBeNull();
    expect(ownsPresses(parts(container).raiseTarget!)).toBe(true);
    fireEvent.click(parts(container).raiseTarget!);
    expect(strip).not.toHaveAttribute("data-hand-raised");
    expect(strip.classList.contains("pointer-events-none")).toBe(true);
    expect(parts(container).raiseTarget).not.toBeNull();
  });
});

describe("PlayerHand slim raise survives the pointer leaving the strip subtree", () => {
  const STRIP_RECT = {
    bottom: 1050,
    height: 150,
    left: 100,
    right: 900,
    top: 900,
    width: 800,
    x: 100,
    y: 900,
    toJSON: () => ({}),
  } as DOMRect;
  const INSIDE = { clientX: 500, clientY: 950 };
  const OUTSIDE = { clientX: 50, clientY: 200 };

  function mountRaisedSlimHand() {
    setHand();
    const { container } = render(<PlayerHand slimBar />);
    const strip = container.querySelector<HTMLElement>("[data-player-hand]")!;
    const raiseTarget = container.querySelector<HTMLElement>("[data-hand-raise-target]")!;
    const rect = vi.spyOn(strip, "getBoundingClientRect").mockReturnValue(STRIP_RECT);
    fireEvent.click(raiseTarget);
    expect(strip).toHaveAttribute("data-hand-raised");
    return { container, strip, raiseTarget, rect };
  }

  it("stays raised when mouseleave lands inside the strip box and lowers beyond it", () => {
    const { strip, rect } = mountRaisedSlimHand();
    try {
      fireEvent.mouseLeave(strip, INSIDE);
      expect(strip).toHaveAttribute("data-hand-raised");
      fireEvent.mouseLeave(strip, OUTSIDE);
      expect(strip).not.toHaveAttribute("data-hand-raised");
    } finally {
      rect.mockRestore();
    }
  });

  it("lowers on a window mousemove outside the box and strip DOM, not inside either", () => {
    const addSpy = vi.spyOn(window, "addEventListener");
    const removeSpy = vi.spyOn(window, "removeEventListener");
    const { strip, raiseTarget, rect } = mountRaisedSlimHand();
    try {
      const added = addSpy.mock.calls.filter(([type]) => type === "mousemove").map(([, listener]) => listener);
      expect(added).toHaveLength(1);

      // Inside the strip's box, with the board behind it as the event target.
      fireEvent.mouseMove(document.body, INSIDE);
      expect(strip).toHaveAttribute("data-hand-raised");
      // Outside the box but over a raised card, which is a strip descendant.
      fireEvent.mouseMove(raiseTarget, OUTSIDE);
      expect(strip).toHaveAttribute("data-hand-raised");

      fireEvent.mouseMove(document.body, OUTSIDE);
      expect(strip).not.toHaveAttribute("data-hand-raised");

      const removed = removeSpy.mock.calls.filter(([type]) => type === "mousemove").map(([, listener]) => listener);
      expect(removed).toContain(added[0]);

      // The listener is gone: a further move outside does nothing.
      fireEvent.mouseMove(document.body, OUTSIDE);
      expect(strip).not.toHaveAttribute("data-hand-raised");
    } finally {
      rect.mockRestore();
      addSpy.mockRestore();
      removeSpy.mockRestore();
    }
  });

  it("watches the window for a selected card when the slim hand is not raised", () => {
    const addSpy = vi.spyOn(window, "addEventListener");
    const removeSpy = vi.spyOn(window, "removeEventListener");
    const mine = HAND.map((id) => gameObjectFactory.withId(id).inHand().named(`Card ${id}`).build());
    const state = gameStateFactory
      .withPlayers({ id: 0, hand: HAND }, { id: 1, hand: [] })
      .withObjects(...mine)
      .activePlayer(0)
      .inPhase("PreCombatMain")
      .priority(0)
      .build();
    useGameStore.setState({
      gameMode: "local",
      gameState: state,
      waitingFor: state.waiting_for,
      spellCosts: {},
      legalActions: [],
      legalActionsByObject: {},
    });
    const { container } = render(<PlayerHand slimBar />);
    const strip = container.querySelector<HTMLElement>("[data-player-hand]")!;
    const card = container.querySelector<HTMLElement>("[data-hand-card]")!;
    const face = card.querySelector<HTMLElement>("[data-draw-hand-card]")!;
    const rect = vi.spyOn(strip, "getBoundingClientRect").mockReturnValue(STRIP_RECT);
    try {
      expect(strip).not.toHaveAttribute("data-hand-raised");
      const addedMoves = () => addSpy.mock.calls.filter(([type]) => type === "mousemove").map(([, listener]) => listener);
      const removedMoves = () => removeSpy.mock.calls.filter(([type]) => type === "mousemove").map(([, listener]) => listener);
      expect(addedMoves()).toHaveLength(0);

      // A click selects the card without raising the hand.
      fireEvent.click(card);
      expect(face).toHaveClass("hand-fan-glow");
      expect(addedMoves()).toHaveLength(1);
      const handler = addedMoves()[0];

      // Inside the strip's box the selection and its listener stay.
      fireEvent.mouseMove(document.body, INSIDE);
      expect(face).toHaveClass("hand-fan-glow");
      expect(removedMoves()).not.toContain(handler);

      // Outside the box, over the board, the selection clears and the listener goes.
      fireEvent.mouseMove(document.body, OUTSIDE);
      expect(face).not.toHaveClass("hand-fan-glow");
      expect(removedMoves()).toContain(handler);
    } finally {
      rect.mockRestore();
      addSpy.mockRestore();
      removeSpy.mockRestore();
    }
  });

  it("classic hand lowers on strip mouseleave even with the pointer inside its box", () => {
    setHand();
    const { container } = render(<PlayerHand />);
    const strip = container.querySelector<HTMLElement>("[data-player-hand]")!;
    const rect = vi.spyOn(strip, "getBoundingClientRect").mockReturnValue(STRIP_RECT);
    try {
      fireEvent.click(strip);
      expect(strip.style.zIndex).toBe("40");
      fireEvent.mouseLeave(strip, INSIDE);
      expect(strip.style.zIndex).toBe("");
    } finally {
      rect.mockRestore();
    }
  });
});
