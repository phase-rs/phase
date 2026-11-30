import { act, type CSSProperties, type ReactNode } from "react";
import { MotionGlobalConfig, prefersReducedMotion } from "framer-motion";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor } from "@testing-library/react";

import { StackDisplay } from "../StackDisplay.tsx";
import { useGameStore } from "../../../stores/gameStore.ts";
import { buildGameState, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";

// StackDisplayExit.test.tsx replaces `AnimatePresence` with a timing-free
// double. This file keeps the real presence layer, so the anchor freeze and
// the exit's lifecycle are exercised as production runs them. Only the layout
// shell is doubled: it forwards the anchor style exactly as the real one does
// (the same pass-through the stack layout tests use), so the panel's frozen
// `top` is observable. `MotionGlobalConfig.skipAnimations` is the project's
// helper for the row that does not need the spring's real duration.
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false }),
}));

vi.mock("../../flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: (
    { children, flexZone, style }: { children: ReactNode; flexZone: string; style?: CSSProperties },
  ) => (
    <div data-testid="stack-panel-anchor" data-flex-zone={flexZone} style={style}>
      {children}
    </div>
  ),
}));

function seed(entryCount: number, firstId = 10) {
  const entries = Array.from({ length: entryCount }, (_, index) =>
    buildStackEntry({
      id: firstId + index,
      source_id: firstId + 1_000 + index,
      controller: 0,
    }),
  );
  setGameStoreForTest({ gameState: buildGameState({ stack: entries }) });
}

function panelAnchor(): HTMLElement {
  const anchor = document.querySelector<HTMLElement>('[data-flex-zone="stackPanel"]');
  if (!anchor) throw new Error("the stack panel anchor is not rendered");
  return anchor;
}

function anchorStyle(element: HTMLElement) {
  return {
    top: element.style.top,
    right: element.style.right,
    left: element.style.left,
  };
}

describe("StackDisplay exit under the real AnimatePresence", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    // `useReducedMotion` reads this module-level state once per hook instance;
    // reset it so each row starts from the browser's default (no reduction).
    prefersReducedMotion.current = false;
  });

  afterEach(() => {
    cleanup();
    MotionGlobalConfig.skipAnimations = false;
    MotionGlobalConfig.useManualTiming = false;
    prefersReducedMotion.current = false;
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it("keeps the exiting panel's anchor style unchanged", () => {
    seed(1);
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(screen.getByTestId("stack-panel")).toBeInTheDocument();
    const before = anchorStyle(panelAnchor());

    seed(0);

    // The real presence retains the last child for its exit, and the panel
    // keeps the geometry it had when the stack emptied.
    expect(screen.getByTestId("stack-panel")).toBeInTheDocument();
    expect(document.querySelector('[data-stack-entry="10"]')).not.toBeNull();
    expect(anchorStyle(panelAnchor())).toEqual(before);
  });

  it("makes the exiting panel inert, and a repopulated one interactive again", () => {
    seed(1);
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(screen.getByTestId("stack-panel").closest("[inert]")).toBeNull();

    seed(0);
    expect(screen.getByTestId("stack-panel").closest("[inert]")).not.toBeNull();

    seed(1, 20);
    expect(screen.getByTestId("stack-panel").closest("[inert]")).toBeNull();
  });

  it("removes the panel subtree once the exit completes", async () => {
    seed(1);
    const { container } = render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    expect(screen.getByTestId("stack-panel")).toBeInTheDocument();

    MotionGlobalConfig.skipAnimations = true;
    seed(0);

    await waitFor(() => expect(container).toBeEmptyDOMElement(), { timeout: 2_000 });
  });

  it("keeps a repopulated panel mounted while the previous exit is in flight", async () => {
    seed(1);
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    seed(0);
    expect(screen.getByTestId("stack-panel")).toBeInTheDocument();

    seed(1, 20);
    expect(document.querySelector('[data-stack-entry="20"]')).not.toBeNull();

    // Beyond the 300/30 spring's settle, so the previous exit's deferred
    // callback would have fired had the same-key child not re-armed presence.
    await act(async () => {
      // The client's ES2021 lib has no Promise.withResolvers.
      await new Promise<void>((resolve) => {
        setTimeout(resolve, 700);
      });
    });
    expect(screen.getByTestId("stack-panel")).toBeInTheDocument();
    expect(document.querySelector('[data-stack-entry="20"]')).not.toBeNull();
  });

  it("removes the panel without advancing animation time under reduced motion", async () => {
    prefersReducedMotion.current = true;
    const media = {
      matches: true,
      media: "(prefers-reduced-motion)",
      onchange: null,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      addListener: vi.fn(),
      removeListener: vi.fn(),
      dispatchEvent: vi.fn(),
    };
    vi.stubGlobal("matchMedia", vi.fn(() => media));

    // Finish the entrance first: even an ordinary fade could be a no-op
    // if the panel were still at its initial opacity of zero.
    MotionGlobalConfig.skipAnimations = true;
    seed(1);
    const { container } = render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const panel = screen.getByTestId("stack-panel");
    await waitFor(() => expect(panel.parentElement).toHaveStyle({ opacity: "1" }));
    MotionGlobalConfig.skipAnimations = false;

    // Keep dispatching real Motion frames, but freeze their timestamp. The
    // zero-duration exit can complete on the next update; a spring cannot.
    MotionGlobalConfig.useManualTiming = true;
    seed(0);

    await waitFor(() => expect(container).toBeEmptyDOMElement(), { timeout: 2_000 });
  });
});
