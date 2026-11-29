import type { ReactNode } from "react";
import type * as Motion from "framer-motion";
import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";

import { StackDisplay } from "../StackDisplay.tsx";
import { useGameStore } from "../../../stores/gameStore.ts";
import { buildGameState, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";

const presence = vi.hoisted(() => ({
  complete: null as (() => void) | null,
  retained: null as ReactNode,
}));

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false }),
}));

vi.mock("../../flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: ({ children }: { children: ReactNode }) => <div>{children}</div>,
}));

// AnimatePresence's two jobs, made observable instead of timed: retain the last
// child while it leaves, and hand the test its exit-complete callback. The real
// one runs a spring whose completion has no deterministic timing in happy-dom.
vi.mock("framer-motion", async (original) => ({
  ...await original<typeof Motion>(),
  AnimatePresence: ({
    children,
    onExitComplete,
  }: {
    children?: ReactNode;
    onExitComplete?: () => void;
  }) => {
    const present = Boolean(children);
    if (present) presence.retained = children ?? null;
    presence.complete = present ? null : onExitComplete ?? null;
    return <>{present ? children : presence.retained}</>;
  },
}));

function seed(entryCount: number) {
  const entries = Array.from({ length: entryCount }, (_, index) =>
    buildStackEntry({ id: 10 + index, source_id: 1_010 + index, controller: 0 }),
  );
  setGameStoreForTest({ gameState: buildGameState({ stack: entries }) });
}

describe("StackDisplay exit on the last resolution", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    presence.complete = null;
    presence.retained = null;
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("keeps the panel mounted for its exit, then leaves nothing behind", () => {
    seed(1);
    const { container } = render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(screen.getByTestId("stack-panel")).toBeInTheDocument();

    seed(0);
    // The last resolution removes the stack, not the panel: the frame the
    // presence layer animates out still shows the entry that resolved.
    expect(screen.getByTestId("stack-panel")).toBeInTheDocument();
    expect(document.querySelector('[data-stack-entry="10"]')).not.toBeNull();

    act(() => presence.complete?.());
    expect(container).toBeEmptyDOMElement();
  });

  it("renders nothing for a stack that was empty on mount", () => {
    seed(0);
    const { container } = render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(container).toBeEmptyDOMElement();
    expect(presence.retained).toBeNull();
  });
});
