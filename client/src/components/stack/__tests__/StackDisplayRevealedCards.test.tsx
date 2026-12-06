import { act, type ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";

import { StackDisplay } from "../StackDisplay.tsx";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { buildGameState, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false }),
}));

vi.mock("../StackTargetArcs.tsx", () => ({
  StackTargetArcs: () => null,
}));

vi.mock("../../flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: ({ children }: { children: ReactNode }) => <div>{children}</div>,
}));

describe("StackDisplay revealed cards", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    useGameStore.getState().reset();
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  it("renders each entry's engine-authored revealed card when the engine keeps them ungrouped", () => {
    // CR 701.20a: two reflexives with the same target but different revealed
    // cards arrive as two engine groups; each renders its own public reveal.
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

    // An ability's details sit in the callout beside the panel: the entry that resolves
    // next shows its own, and hovering the other entry shows that one's instead.
    // The open bubble's chips; one that is fading out no longer counts.
    const shown = () => within(screen.getByTestId("stack-callout")).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent);
    expect(shown()).toEqual(["Revealed: Three Drop"]);
    const covered = document.querySelector<HTMLElement>('[data-stack-entry="6"]')!;
    fireEvent.mouseEnter(covered);
    expect(shown()).toEqual(["Revealed: Two Drop"]);
    fireEvent.mouseLeave(covered);
    // The callout is held for a moment so the pointer can reach it, then the top entry's returns.
    act(() => vi.advanceTimersByTime(300));
    expect(shown()).toEqual(["Revealed: Three Drop"]);
  });

  // A narrow phone with large cards: no room beside the panel, so a callout opened unasked
  // would cover other rows. It waits until an entry is focused, hovered or tapped.
  it("opens no callout unasked when none fits beside the panel", () => {
    const width = window.innerWidth;
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 320 });
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    const rect = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      return this.dataset.testid === "stack-panel" ? new DOMRect(12, 60, 296, 500) : originalRect.call(this);
    });
    try {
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

      expect(screen.queryByTestId("stack-callout")).not.toBeInTheDocument();
      const covered = document.querySelector<HTMLElement>('[data-stack-entry="6"]')!;
      act(() => covered.focus());
      expect(within(screen.getByTestId("stack-callout")).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent)).toEqual(["Revealed: Two Drop"]);
      act(() => covered.blur());
      expect(screen.queryByTestId("stack-callout")).not.toBeInTheDocument();
    } finally {
      rect.mockRestore();
      Object.defineProperty(window, "innerWidth", { configurable: true, value: width });
    }
  });

  // A spectator acts on nothing, but reads every ability the same way: the next one's
  // bubble beside the panel, another's on hover or focus, and Escape shuts it.
  it("shows a spectator the same bubbles, and Escape shuts the focused one", () => {
    const { isSpectator, activePlayerId } = useMultiplayerStore.getState();
    try {
      useMultiplayerStore.setState({ isSpectator: true, activePlayerId: null });
      const reflexive = (id: number) =>
        buildStackEntry({
          id,
          source_id: 0,
          controller: 1,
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

      const shown = () => within(screen.getByTestId("stack-callout")).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent);
      expect(shown()).toEqual(["Revealed: Three Drop"]);
      const covered = document.querySelector<HTMLElement>('[data-stack-entry="6"]')!;
      act(() => covered.focus());
      expect(shown()).toEqual(["Revealed: Two Drop"]);
      fireEvent.keyDown(covered, { key: "Escape" });
      expect(screen.queryByTestId("stack-callout")).not.toBeInTheDocument();
      expect(covered).toHaveFocus();
    } finally {
      useMultiplayerStore.setState({ isSpectator, activePlayerId });
    }
  });

  // Escape shuts the bubble that opened unasked, and it stays shut when focus leaves or
  // another entry is asked for; asking for that entry again (focus arriving at it, or a
  // click on it while it already has focus) reopens it.
  it("keeps an Escaped bubble shut until its own entry is asked for again", () => {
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
    render(
      <>
        <button type="button">Elsewhere</button>
        <StackDisplay effectiveMultiplayerBoardLayout="focused" />
      </>,
    );

    const shown = () => screen.queryByTestId("stack-callout") === null
      ? []
      : within(screen.getByTestId("stack-callout")).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent);
    const top = document.querySelector<HTMLElement>('[data-stack-entry="7"]')!;
    const covered = document.querySelector<HTMLElement>('[data-stack-entry="6"]')!;
    act(() => top.focus());
    expect(shown()).toEqual(["Revealed: Three Drop"]);
    fireEvent.keyDown(top, { key: "Escape" });
    expect(shown()).toEqual([]);

    // Focus leaves for a control outside the stack: the default bubble stays shut.
    act(() => screen.getByRole("button", { name: "Elsewhere" }).focus());
    expect(shown()).toEqual([]);
    // Another entry asked for shows its own; when it lets go, the shut one stays shut.
    fireEvent.mouseEnter(covered);
    expect(shown()).toEqual(["Revealed: Two Drop"]);
    fireEvent.mouseLeave(covered);
    act(() => vi.advanceTimersByTime(300));
    expect(shown()).toEqual([]);

    // Asking for it again (focus arriving at it) reopens it.
    act(() => top.focus());
    expect(shown()).toEqual(["Revealed: Three Drop"]);
  });

  // Escape leaves focus on the card, so a click on it fires no focus or hover: the click
  // itself, by any pointer, asks for the bubble again.
  for (const pointerType of ["mouse", "touch", "pen"] as const) {
    it(`reopens an Escaped bubble on a ${pointerType} click on its already-focused card`, () => {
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

      const shown = () => screen.queryByTestId("stack-callout") === null
        ? []
        : within(screen.getByTestId("stack-callout")).getAllByTestId("stack-revealed-cards").map((chip) => chip.textContent);
      const top = document.querySelector<HTMLElement>('[data-stack-entry="7"]')!;
      act(() => top.focus());
      fireEvent.keyDown(top, { key: "Escape" });
      expect(shown()).toEqual([]);
      expect(top).toHaveFocus();
      fireEvent.pointerDown(top, { pointerType });
      fireEvent.click(top);
      expect(shown()).toEqual(["Revealed: Three Drop"]);
    });
  }
});
