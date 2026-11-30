import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";

import { StackDisplay } from "../StackDisplay.tsx";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { buildGameState, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";

// The real presence layer, widget wrapper and portaled menu: what an exiting
// panel still accepts depends on where each of them renders.
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false }),
}));

function seed(entryCount: number, firstId = 10) {
  const entries = Array.from({ length: entryCount }, (_, index) =>
    buildStackEntry({
      id: firstId + index,
      source_id: firstId + 1_000 + index,
      controller: 0,
      kind: {
        type: "TriggeredAbility",
        data: { source_id: firstId + 1_000 + index, ability: { targets: [] }, source_name: "Soul Warden" },
      },
    } as unknown as Parameters<typeof buildStackEntry>[0]),
  );
  act(() => setGameStoreForTest({ gameState: buildGameState({ stack: entries }) }));
}

describe("StackDisplay while its panel leaves", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
  });

  afterEach(() => {
    cleanup();
    useUiStore.setState({ flexEditMode: false });
  });

  it("closes an open auto-pass menu with the last entry, while the panel still exits", () => {
    seed(1);
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    fireEvent.click(screen.getByRole("button", { name: /auto-pass/i }));
    expect(screen.getAllByRole("menuitem").length).toBeGreaterThan(0);

    seed(0);

    expect(screen.queryAllByRole("menuitem")).toHaveLength(0);
    expect(screen.getByTestId("stack-panel")).toBeInTheDocument();
  });

  it("makes the edit-mode drag target and resize grip inert, then live again", () => {
    useUiStore.setState({ flexEditMode: true });
    seed(1);
    render(<StackDisplay effectiveMultiplayerBoardLayout="focused" />);
    const widget = () => document.querySelector<HTMLElement>('[data-flex-zone="stackPanel"]')!;
    const interactive = () => [widget(), widget().lastElementChild as HTMLElement];
    // Reach guard: the real wrapper is grabbable and carries its grip.
    expect(widget().style.pointerEvents).toBe("auto");
    expect(widget().childElementCount).toBeGreaterThan(1);
    for (const element of interactive()) expect(element.closest("[inert]")).toBeNull();

    seed(0);
    for (const element of interactive()) expect(element.closest("[inert]")).not.toBeNull();

    seed(1, 20);
    for (const element of interactive()) expect(element.closest("[inert]")).toBeNull();
  });
});
