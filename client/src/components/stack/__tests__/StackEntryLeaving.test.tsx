import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render } from "@testing-library/react";

import { StackEntry } from "../StackEntry.tsx";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import type { StackEntry as StackEntryType } from "../../../adapter/types.ts";
import { buildGameState, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false }),
}));

// The stack's AnimatePresence keeps a resolved entry on screen while its exit plays (a
// triggered card's exit waits its arrival delay too). Whether it is still present is the
// presence hook's answer, set here directly.
const presence = vi.hoisted(() => ({ present: true }));
vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof import("framer-motion")>();
  return { ...actual, useIsPresent: () => presence.present };
});

const ability: StackEntryType = buildStackEntry({
  id: 77,
  source_id: 42,
  controller: 0,
  kind: {
    type: "TriggeredAbility",
    data: { source_id: 42, ability: { targets: [], source_card_id: 7 }, source_name: "Ophiomancer" },
  },
});

function view() {
  return <StackEntry entry={ability} index={0} isTop={false} cardSize={{ width: 112, height: 156 }} />;
}

const card = () => document.querySelector<HTMLElement>('[data-stack-entry="77"]')!;

describe("a stack entry leaving the stack", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    presence.present = true;
    useGameStore.getState().reset();
    const gameState = buildGameState({ objects: {}, stack: [ability] });
    act(() => {
      useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    });
    useUiStore.getState().dismissPreview();
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    presence.present = true;
  });

  // Sol, 2026-12-06: the preview's rest timer must not open a resolved entry's preview.
  it("opens no card preview once it has left, though the pointer rested on it", () => {
    const { rerender } = render(view());
    fireEvent.mouseOver(card());
    act(() => vi.advanceTimersByTime(100));
    presence.present = false;
    rerender(view());
    act(() => vi.advanceTimersByTime(1000));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    // Nor is it a card the preview may stay open for.
    expect(card()).not.toHaveAttribute("data-card-hover");
  });

  // Sol, 2026-12-06 (second round): the other preview paths too.
  it("opens no sticky preview from a touch hold that began before it left", () => {
    const { rerender } = render(view());
    fireEvent.pointerDown(card(), { pointerType: "touch", pointerId: 1, isPrimary: true, button: 0 });
    act(() => vi.advanceTimersByTime(200));
    presence.present = false;
    rerender(view());
    act(() => vi.advanceTimersByTime(1000));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    expect(useUiStore.getState().previewSticky).toBe(false);
  });

  it("closes a preview opened by keyboard focus when it leaves", () => {
    const { rerender } = render(view());
    act(() => card().focus());
    expect(useUiStore.getState().inspectedObjectId).toBe(42);
    presence.present = false;
    rerender(view());
    act(() => vi.advanceTimersByTime(1000));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });

  it("closes a sticky preview from a completed touch hold when it leaves", () => {
    const { rerender } = render(view());
    fireEvent.pointerDown(card(), { pointerType: "touch", pointerId: 1, isPrimary: true, button: 0 });
    act(() => vi.advanceTimersByTime(600));
    expect(useUiStore.getState().inspectedObjectId).toBe(42);
    expect(useUiStore.getState().previewSticky).toBe(true);
    presence.present = false;
    rerender(view());
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    expect(useUiStore.getState().previewSticky).toBe(false);
  });

  // The ability's source previews the same card from the battlefield: leaving the stack does
  // not close a preview the stack entry did not open.
  it("leaves a preview it did not open", () => {
    const { rerender } = render(view());
    act(() => useUiStore.getState().inspectObject(42, undefined, "immediate"));
    presence.present = false;
    rerender(view());
    act(() => vi.advanceTimersByTime(1000));
    expect(useUiStore.getState().inspectedObjectId).toBe(42);
  });

  it("closes the card preview it opened when it leaves", () => {
    const { rerender } = render(view());
    fireEvent.mouseOver(card());
    act(() => vi.advanceTimersByTime(300));
    expect(useUiStore.getState().inspectedObjectId).toBe(42);
    presence.present = false;
    rerender(view());
    act(() => vi.advanceTimersByTime(1000));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });
});
