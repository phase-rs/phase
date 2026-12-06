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

// The widget marks the panel's anchor with its Flex Layout zone, as the real one does; a
// drag moves it by writing its transform, which re-renders nothing in the stack.
vi.mock("../../flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: (
    { children, flexZone, style }: { children: ReactNode; flexZone: string; style?: CSSProperties },
  ) => (
    <div data-testid="stack-panel-anchor" data-flex-zone={flexZone} style={style}>{children}</div>
  ),
}));

describe("StackDisplay bubble room during a drag", () => {
  beforeEach(() => {
    room.fits = true;
    useGameStore.getState().reset();
  });

  afterEach(() => {
    cleanup();
  });

  // The panel dragged away from its dock (a transform written each frame, no re-render) loses
  // the room beside it: the bubble that opened unasked shuts. Dragged back, it opens again.
  // This depends on nothing else re-rendering the stack during the drag.
  it("shuts and reopens the unasked bubble as a drag moves the panel across its room", async () => {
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
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const widget = screen.getByTestId("stack-panel-anchor");
    const drag = async (transform: string) => {
      await act(async () => {
        widget.style.transform = transform;
        await Promise.resolve();
      });
    };

    expect(screen.getByTestId("stack-callout")).toBeInTheDocument();
    // Let every render the mount queued finish first, so only the drag can measure again.
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 50));
    });

    // Room gone, but nothing has moved yet: nothing measured, the bubble stays.
    room.fits = false;
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 50));
    });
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
