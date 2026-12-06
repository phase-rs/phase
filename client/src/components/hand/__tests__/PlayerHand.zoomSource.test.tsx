import { act, cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { GameCardPreview } from "../../card/GameCardPreview.tsx";
import { clearPromptOverlayState } from "../../../game/sessionCleanup.ts";
import { PlayerHand } from "../PlayerHand.tsx";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardBackImage: () => ({ src: "card-back.png", isLoading: false }),
  useCardImage: () => ({ src: "card.png", isLoading: false, isRotated: false, isFlip: false }),
}));

// jsdom cannot drive framer-motion's pan session, so the hand card's own
// `onDragStart` handler is captured per object id and invoked directly. The
// handler under test is production code; only the gesture that calls it is stubbed.
const dragStarts = vi.hoisted(() => new Map<number, () => void>());
vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof import("framer-motion")>();
  const React = await import("react");
  const Div = React.forwardRef<HTMLDivElement, Record<string, unknown>>((props, ref) => {
    const id = props["data-object-id"];
    const onDragStart = props.onDragStart;
    if (props["data-hand-card"] !== undefined && typeof id === "number" && typeof onDragStart === "function") {
      dragStarts.set(id, onDragStart as () => void);
    }
    return React.createElement(actual.motion.div as React.ElementType, { ...props, ref });
  });
  const motion = new Proxy(actual.motion, {
    get: (target, key, receiver) => (key === "div" ? Div : Reflect.get(target, key, receiver)),
  });
  return { ...actual, motion };
});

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

/** The card face: the only part the zoom hides. */
function face(container: HTMLElement, id: number) {
  return outer(container, id).querySelector<HTMLElement>("[data-hand-card-face]")!;
}

const ringOf = (container: HTMLElement, id: number) =>
  outer(container, id).querySelector<HTMLElement>('[data-ability-choice-ring="true"]');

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
    // and its hover keeps the zoom alive. One assertion per "gone" class, since
    // `.not.toHaveClass(a, b)` passes when any one of them is missing.
    const kept = outer(container, 402);
    for (const gone of ["hidden", "invisible", "w-0", "opacity-0", "pointer-events-none"]) {
      expect(kept).not.toHaveClass(gone);
    }
    expect(getComputedStyle(kept).display).not.toBe("none");
    expect(getComputedStyle(kept).visibility).not.toBe("hidden");
    expect(getComputedStyle(kept).pointerEvents).not.toBe("none");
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

    // Dismiss synchronously (inspectObject(null) is deferred 50 ms): the zoom
    // starts its exit, still owns the id, and the card stays hidden until it ends.
    act(() => useUiStore.getState().dismissPreview());
    expect(container.querySelector("[data-card-preview]")).not.toBeNull();
    expect(useUiStore.getState().handZoomSourceId).toBe(402);
    expect(face(container, 402)).toHaveClass("opacity-0");

    await waitFor(() => expect(container.querySelector("[data-card-preview]")).toBeNull());
    expect(useUiStore.getState().handZoomSourceId).toBeNull();
    expect(face(container, 402)).not.toHaveClass("opacity-0");
  });

  it("keeps the cues the zoom does not draw on the zoomed card", async () => {
    setHand(2);
    const { container } = render(
      <>
        <PlayerHand />
        <GameCardPreview />
      </>,
    );
    // A chooser names the card the pointer is still resting on.
    act(() => useUiStore.getState().setPendingAbilityChoice({
      objectId: 402,
      actions: [{ type: "CastSpell", data: { object_id: 402, card_id: 1, targets: [] } }],
    }));
    hoverCard(container, 402);
    await waitFor(() => expect(face(container, 402)).toHaveClass("opacity-0"));

    const ring = ringOf(container, 402);
    expect(ring).not.toBeNull();
    // Not inside anything faded: the ring is a sibling of the hidden face.
    expect(ring!.closest(".opacity-0")).toBeNull();
    expect(face(container, 402).contains(ring)).toBe(false);
    act(() => useUiStore.getState().setPendingAbilityChoice(null));
  });

  it("releases the card the moment a drag of it starts, while the zoom is still exiting", async () => {
    setHand(2);
    const { container } = render(
      <>
        <PlayerHand />
        <GameCardPreview />
      </>,
    );
    hoverCard(container, 402);
    await waitFor(() => expect(face(container, 402)).toHaveClass("opacity-0"));

    // The zoom is up and owns the id; the hand card's drag start fires.
    expect(useUiStore.getState().handZoomSourceId).toBe(402);
    act(() => dragStarts.get(402)!());

    expect(useUiStore.getState().isDragging).toBe(true);
    // The zoom is still on screen (exiting), the id is already released.
    expect(container.querySelector("[data-card-preview]")).not.toBeNull();
    expect(useUiStore.getState().handZoomSourceId).toBeNull();
    expect(face(container, 402)).not.toHaveClass("opacity-0");
  });

  it("a game boundary dismisses a live zoom and the owner then releases the card", async () => {
    setHand(2);
    const { container } = render(
      <>
        <PlayerHand />
        <GameCardPreview />
      </>,
    );
    hoverCard(container, 402);
    await waitFor(() => expect(face(container, 402)).toHaveClass("opacity-0"));
    useUiStore.setState({ previewSticky: true });

    act(() => clearPromptOverlayState());

    // The boundary did not write the id: the zoom is exiting and still owns it.
    expect(container.querySelector("[data-card-preview]")).not.toBeNull();
    expect(useUiStore.getState().handZoomSourceId).toBe(402);
    await waitFor(() => expect(container.querySelector("[data-card-preview]")).toBeNull());
    expect(useUiStore.getState().handZoomSourceId).toBeNull();
    expect(face(container, 402)).not.toHaveClass("opacity-0");
  });
});
