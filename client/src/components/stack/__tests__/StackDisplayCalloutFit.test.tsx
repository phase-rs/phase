import { act, type CSSProperties, type ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";

import { StackDisplay } from "../StackDisplay.tsx";
import { useGameStore } from "../../../stores/gameStore.ts";
import { buildGameState, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";

// Whether a bubble fits beside the panel, as the room measurement answers it now.
const room = vi.hoisted(() => ({ fits: true }));

vi.mock("../stackCalloutArea.ts", async (original) => ({
  ...(await original<typeof import("../stackCalloutArea.ts")>()),
  stackCalloutFitsBeside: () => room.fits,
}));

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false }),
}));

vi.mock("../StackTargetArcs.tsx", () => ({
  StackTargetArcs: () => null,
}));

// DraggableWidget is mocked: this stand-in marks the panel's anchor with its Flex Layout
// zone, as the real one does, and the test writes the transform a drag writes (the real
// widget moves the anchor by a motion-value transform, which re-renders nothing in the
// stack). The real widget and a real drag are covered by the stackReview e2e "seventh
// review: dragging the panel across the bubble's room…".
vi.mock("../../flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: (
    { children, flexZone, style }: { children: ReactNode; flexZone: string; style?: CSSProperties },
  ) => (
    <div data-testid="stack-panel-anchor" data-flex-zone={flexZone} style={style}>{children}</div>
  ),
}));

describe("StackDisplay bubble room during a drag", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    room.fits = true;
    useGameStore.getState().reset();
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  // The panel dragged away from its dock (a transform written each frame, no re-render) loses
  // the room beside it: the bubble that opened unasked shuts. Dragged back, it opens again.
  // This depends on nothing else re-rendering the stack during the drag.
  it.each(["standalone", "docked"])("%s: shuts and reopens the unasked bubble as the available room changes", async (placement) => {
    const reflexive = (id: number) =>
      buildStackEntry({
        id,
        source_id: 0,
        controller: 0,
        kind: {
          type: "TriggeredAbility",
          data: { source_id: 0, ability: { targets: [] }, source_name: "Calibrated Blast" },
        },
      });
    const gameState = buildGameState({
      objects: {},
      stack: [reflexive(6), reflexive(7)],
      derived: {
        stack_display_groups: [
          { representative: 6, count: 1, member_ids: [6] },
          { representative: 7, count: 1, member_ids: [7] },
        ],
        stack_revealed_cards: { "6": ["Two Drop"], "7": ["Three Drop"] },
      },
    });
    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });
    const onDockWidth = placement === "docked" ? vi.fn() : undefined;
    const display = <StackDisplay effectiveMultiplayerBoardLayout="focused" onDockWidth={onDockWidth} />;
    if (placement === "docked") {
      const dock = document.body.appendChild(document.createElement("div"));
      dock.dataset.stackDock = "";
      dock.getBoundingClientRect = () => new DOMRect(0, 0, 320, 260);
      render(display, { container: dock });
      const height = parseFloat(screen.getByTestId("stack-panel").style.height);
      expect(height).toBeGreaterThan(0);
      expect(height).toBeLessThanOrEqual(260);
    } else {
      render(display);
    }
    const widget = screen.getByTestId("stack-panel-anchor");
    // Longer than anything the stack queues: the panel's entrance and the bubble's 0.18s fade.
    const SETTLE_MS = 2000;
    // Run every timer and frame queued so far to the end.
    const settle = () => act(() => vi.advanceTimersByTime(SETTLE_MS));
    // One drag frame: the transform written, then the board's MutationObserver callback, which
    // measures the room at once (in that microtask); then the fade it starts runs out.
    const drag = async (transform: string) => {
      await act(async () => {
        widget.style.transform = transform;
        await Promise.resolve();
      });
      settle();
    };

    expect(screen.getByTestId("stack-callout")).toBeInTheDocument();
    // Settled, only the drag can measure again.
    settle();

    // Room gone, but nothing has moved yet: nothing measured, the bubble stays.
    room.fits = false;
    settle();
    expect(screen.getByTestId("stack-callout")).toBeInTheDocument();
    // A drag frame moves the panel: measured, shut.
    await drag("translate(-300px, 0px)");
    expect(screen.queryByTestId("stack-callout")).not.toBeInTheDocument();

    // Dragged back beside its room: open again.
    room.fits = true;
    await drag("translate(0px, 0px)");
    expect(screen.getByTestId("stack-callout")).toBeInTheDocument();
  });
});
