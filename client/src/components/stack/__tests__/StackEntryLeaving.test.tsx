import { act } from "react";
import { AnimatePresence } from "framer-motion";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";

import { StackEntry } from "../StackEntry.tsx";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import type { StackEntry as StackEntryType } from "../../../adapter/types.ts";
import { buildGameState, buildStackEntry } from "../../../test/factories/gameStateFactory.ts";

vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "/test-card.png", isLoading: false }),
}));

// The stack's AnimatePresence keeps a resolved entry on screen while its exit plays (a
// triggered card's exit waits its arrival delay too). Whether it is still present is the
// presence hook's answer: set here directly for one entry, or left to a real AnimatePresence
// (`present: undefined`) when several entries share the stack.
const presence = vi.hoisted(() => ({ present: true as boolean | undefined }));
vi.mock("framer-motion", async (importOriginal) => {
  const actual = await importOriginal<typeof import("framer-motion")>();
  return {
    ...actual,
    useIsPresent: () => {
      const real = actual.useIsPresent();
      return presence.present ?? real;
    },
  };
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
  // Each case runs with the entry staying too: that control opens the preview, so the leaving
  // case's empty preview comes from the departure, not from a rest or hold that never fired.
  it.each([
    { leaves: false, preview: 42 },
    { leaves: true, preview: null },
  ])("opens a card preview after the pointer rests on it only while it stays (leaves: $leaves)", ({ leaves, preview }) => {
    const { rerender } = render(view());
    fireEvent.mouseOver(card());
    act(() => vi.advanceTimersByTime(100));
    presence.present = !leaves;
    rerender(view());
    act(() => vi.advanceTimersByTime(1000));
    expect(useUiStore.getState().inspectedObjectId).toBe(preview);
    // Once it has left, it is not a card the preview may stay open for.
    if (leaves) expect(card()).not.toHaveAttribute("data-card-hover");
  });

  // Sol, 2026-12-06 (second round): the other preview paths too.
  it.each([
    { leaves: false, preview: 42, sticky: true },
    { leaves: true, preview: null, sticky: false },
  ])("opens a sticky preview from a touch hold only while it stays (leaves: $leaves)", ({ leaves, preview, sticky }) => {
    const { rerender } = render(view());
    fireEvent.pointerDown(card(), { pointerType: "touch", pointerId: 1, isPrimary: true, button: 0 });
    act(() => vi.advanceTimersByTime(200));
    presence.present = !leaves;
    rerender(view());
    act(() => vi.advanceTimersByTime(1000));
    expect(useUiStore.getState().inspectedObjectId).toBe(preview);
    expect(useUiStore.getState().previewSticky).toBe(sticky);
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
  // not close a preview the stack entry did not open, even one that replaced its own.
  it("leaves a preview it did not open", () => {
    const { rerender } = render(view());
    act(() => useUiStore.getState().inspectObject(42, undefined, "immediate"));
    presence.present = false;
    rerender(view());
    act(() => vi.advanceTimersByTime(1000));
    expect(useUiStore.getState().inspectedObjectId).toBe(42);
  });

  it("leaves a battlefield preview that replaced its own", () => {
    const { rerender } = render(view());
    act(() => card().focus());
    expect(useUiStore.getState().inspectedObjectId).toBe(42);
    act(() => useUiStore.getState().inspectObject(42, undefined, "immediate"));
    presence.present = false;
    rerender(view());
    act(() => vi.advanceTimersByTime(1000));
    expect(useUiStore.getState().inspectedObjectId).toBe(42);
  });

  // Sol, 2026-12-06 (third round): the preview is one entry's, not the stack's. Two entries
  // from one source (Ophiomancer's trigger twice), under the stack's real AnimatePresence.
  describe("beside another entry", () => {
    const second: StackEntryType = { ...ability, id: 78 };
    const other: StackEntryType = buildStackEntry({
      id: 79,
      source_id: 43,
      controller: 0,
      kind: {
        type: "TriggeredAbility",
        data: { source_id: 43, ability: { targets: [], source_card_id: 8 }, source_name: "Source 43" },
      },
    });
    const pile = (entries: StackEntryType[]) => (
      <AnimatePresence>
        {entries.map((item, index) => (
          <StackEntry key={item.id} entry={item} index={index} isTop={false} cardSize={{ width: 112, height: 156 }} />
        ))}
      </AnimatePresence>
    );
    const row = (id: number) => document.querySelector<HTMLElement>(`[data-stack-entry="${id}"]`)!;

    beforeEach(() => {
      presence.present = undefined;
      const gameState = buildGameState({ objects: {}, stack: [ability, second, other] });
      act(() => {
        useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
      });
    });

    it("leaves another entry's sticky preview of the same card", () => {
      const { rerender } = render(pile([ability, second]));
      act(() => row(77).focus());
      expect(useUiStore.getState().inspectedObjectId).toBe(42);
      fireEvent.pointerDown(row(78), { pointerType: "touch", pointerId: 1, isPrimary: true, button: 0 });
      act(() => vi.advanceTimersByTime(600));
      expect(useUiStore.getState().previewSticky).toBe(true);
      rerender(pile([second]));
      // Precondition: the first entry is leaving, still drawn while its exit plays.
      expect(row(77)).not.toBeNull();
      act(() => vi.advanceTimersByTime(1000));
      expect(useUiStore.getState().inspectedObjectId).toBe(42);
      expect(useUiStore.getState().previewSticky).toBe(true);
    });

    // Sol, 2026-12-06 (fourth round): the pointer leaving a card (or the card leaving from under
    // it) closed whatever preview was open, past the owner token.
    describe("with the pointer resting on the leaving entry", () => {
      const hoverOpen = () => {
        fireEvent.mouseOver(row(77));
        act(() => vi.advanceTimersByTime(300));
        expect(useUiStore.getState().inspectedObjectId).toBe(42);
      };

      it("leaves the preview keyboard focus opened on another entry", () => {
        const { rerender } = render(pile([ability, other]));
        hoverOpen();
        act(() => row(79).focus());
        expect(useUiStore.getState().inspectedObjectId).toBe(43);
        rerender(pile([other]));
        act(() => vi.advanceTimersByTime(1000));
        expect(useUiStore.getState().inspectedObjectId).toBe(43);
      });

      it("leaves another entry's preview still waiting out the hover delay", () => {
        const matchMedia = Object.getOwnPropertyDescriptor(window, "matchMedia");
        const preferences = usePreferencesStore.getState();
        try {
          const { rerender } = render(pile([ability, other]));
          hoverOpen();
          act(() => useUiStore.getState().dismissPreview());
          Object.defineProperty(window, "matchMedia", {
            configurable: true,
            writable: true,
            value: (query: string) => ({ matches: query === "(hover: hover)", media: query, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} }),
          });
          usePreferencesStore.setState({ cardPreviewHoverDelayMs: 300 });
          act(() => row(79).focus());
          expect(useUiStore.getState().inspectedObjectId).toBeNull();
          rerender(pile([other]));
          act(() => vi.advanceTimersByTime(400));
          expect(useUiStore.getState().inspectedObjectId).toBe(43);
        } finally {
          usePreferencesStore.setState(preferences);
          if (matchMedia) Object.defineProperty(window, "matchMedia", matchMedia);
          else Reflect.deleteProperty(window, "matchMedia");
        }
      });

      it("leaves a battlefield preview that replaced its own", () => {
        const { rerender } = render(pile([ability, other]));
        hoverOpen();
        act(() => useUiStore.getState().inspectObject(42, undefined, "immediate"));
        rerender(pile([other]));
        act(() => vi.advanceTimersByTime(1000));
        expect(useUiStore.getState().inspectedObjectId).toBe(42);
      });

      it("leaves another entry's preview when the pointer moves off it", () => {
        render(pile([ability, other]));
        hoverOpen();
        act(() => row(79).focus());
        fireEvent.mouseLeave(row(77));
        act(() => vi.advanceTimersByTime(1000));
        expect(useUiStore.getState().inspectedObjectId).toBe(43);
      });
    });

    // Sol, 2026-12-06 (fifth round): a card leaving the stack beside entries still there is
    // out of reach: nothing it is asked opens a preview or takes focus, and focus leaves it.
    it("opens nothing from a click, focus, hover or hold while another entry stays", () => {
      const { rerender } = render(pile([ability, other]));
      act(() => row(79).focus());
      expect(useUiStore.getState().inspectedObjectId).toBe(43);
      rerender(pile([other]));
      const leaving = row(77);
      expect(leaving).not.toBeNull();
      expect(leaving).toHaveAttribute("inert");
      expect(leaving).toHaveAttribute("aria-hidden", "true");
      expect(leaving.style.pointerEvents).toBe("none");
      fireEvent.click(leaving);
      expect(useUiStore.getState().inspectedObjectId).toBe(43);
      act(() => leaving.focus());
      expect(useUiStore.getState().inspectedObjectId).toBe(43);
      fireEvent.mouseOver(leaving);
      act(() => vi.advanceTimersByTime(300));
      expect(useUiStore.getState().inspectedObjectId).toBe(43);
      fireEvent.pointerDown(leaving, { pointerType: "touch", pointerId: 1, isPrimary: true, button: 0 });
      act(() => vi.advanceTimersByTime(600));
      expect(useUiStore.getState().inspectedObjectId).toBe(43);
      expect(useUiStore.getState().previewSticky).toBe(false);
    });

    it("moves focus off a focused card that leaves", () => {
      const { rerender } = render(pile([ability, other]));
      act(() => row(77).focus());
      expect(document.activeElement).toBe(row(77));
      rerender(pile([other]));
      expect(row(77)).not.toBeNull();
      expect(row(77).contains(document.activeElement)).toBe(false);
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
    });

    // The same for focus leaving a card: it closes the preview it opened, not one opened since.
    it("leaves another entry's preview when focus leaves it", () => {
      render(pile([ability, other]));
      act(() => row(77).focus());
      expect(useUiStore.getState().inspectedObjectId).toBe(42);
      fireEvent.mouseOver(row(79));
      expect(useUiStore.getState().inspectedObjectId).toBe(43);
      act(() => row(77).blur());
      act(() => vi.advanceTimersByTime(1000));
      expect(useUiStore.getState().inspectedObjectId).toBe(43);
    });

    it("leaves another entry's preview still waiting out the hover delay", () => {
      const matchMedia = Object.getOwnPropertyDescriptor(window, "matchMedia");
      const preferences = usePreferencesStore.getState();
      try {
        const { rerender } = render(pile([ability, other]));
        act(() => row(77).focus());
        expect(useUiStore.getState().inspectedObjectId).toBe(42);
        act(() => useUiStore.getState().dismissPreview());
        // A hover-capable screen with a preview delay: the other entry's preview waits.
        Object.defineProperty(window, "matchMedia", {
          configurable: true,
          writable: true,
          value: (query: string) => ({ matches: query === "(hover: hover)", media: query, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} }),
        });
        usePreferencesStore.setState({ cardPreviewHoverDelayMs: 300 });
        act(() => row(79).focus());
        expect(useUiStore.getState().inspectedObjectId).toBeNull();
        rerender(pile([other]));
        expect(row(77)).not.toBeNull();
        act(() => vi.advanceTimersByTime(400));
        expect(useUiStore.getState().inspectedObjectId).toBe(43);
      } finally {
        usePreferencesStore.setState(preferences);
        if (matchMedia) Object.defineProperty(window, "matchMedia", matchMedia);
        else Reflect.deleteProperty(window, "matchMedia");
      }
    });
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

describe("a stack card's preview from the pointer resting on it", () => {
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
    useUiStore.getState().dismissPreview();
  });

  // A preview opened elsewhere while the pointer waits out the rest (keyboard focus on another
  // card, a click on the battlefield) is the newer request: the rest must not replace it.
  it.each([
    { elsewhere: false, preview: 42 },
    { elsewhere: true, preview: 99 },
  ])("does not replace a preview opened while it waited (opened elsewhere: $elsewhere)", ({ elsewhere, preview }) => {
    render(view());
    fireEvent.mouseOver(card());
    act(() => vi.advanceTimersByTime(100));
    if (elsewhere) act(() => useUiStore.getState().inspectObject(99));
    act(() => vi.advanceTimersByTime(1000));
    expect(useUiStore.getState().inspectedObjectId).toBe(preview);
  });

  // Sol, 2026-12-06: with a preview delay set, a newer request is not shown yet while it waits
  // out that delay. The rest must not cancel it either: hover this card, then 100ms later focus
  // asks for another card's preview (due at 400ms); at 250ms the rest stands down.
  it.each([
    { elsewhere: false, preview: 42 },
    { elsewhere: true, preview: 99 },
  ])("does not cancel a preview still waiting out the preview delay (asked for elsewhere: $elsewhere)", ({ elsewhere, preview }) => {
    const matchMedia = window.matchMedia;
    const hoverDelay = usePreferencesStore.getState().cardPreviewHoverDelayMs;
    window.matchMedia = ((query: string) => ({
      matches: query === "(hover: hover)",
      media: query,
      onchange: null,
      addEventListener: () => {},
      removeEventListener: () => {},
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => false,
    })) as typeof window.matchMedia;
    usePreferencesStore.setState({ cardPreviewHoverDelayMs: 300 });
    try {
      render(view());
      fireEvent.mouseOver(card());
      act(() => vi.advanceTimersByTime(100));
      if (elsewhere) {
        act(() => useUiStore.getState().inspectObject(99));
        // Reach guard: the newer request is waiting, not shown.
        expect(useUiStore.getState().inspectedObjectId).toBeNull();
      }
      act(() => vi.advanceTimersByTime(1000));
      expect(useUiStore.getState().inspectedObjectId).toBe(preview);
    } finally {
      window.matchMedia = matchMedia;
      usePreferencesStore.setState({ cardPreviewHoverDelayMs: hoverDelay });
    }
  });

  // Review, 2026-12-07 (F1): a newer preview asked for while the pointer waits out the rest
  // supersedes it even when that preview is put away again before the rest ends (another card
  // focused and Escaped, or a sticky preview dismissed): the store is empty again, yet the rest
  // must not bring this card's preview up.
  it.each(["hover", "sticky"] as const)("stands down after a newer %s preview is opened and put away while it waited", (kind) => {
    render(view());
    fireEvent.mouseOver(card());
    act(() => vi.advanceTimersByTime(100));
    act(() => {
      if (kind === "hover") useUiStore.getState().inspectObject(99);
      else useUiStore.getState().inspectObjectSticky(99);
    });
    // Reach guard: the newer preview showed.
    expect(useUiStore.getState().inspectedObjectId).toBe(99);
    act(() => useUiStore.getState().dismissPreview());
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    act(() => vi.advanceTimersByTime(1000));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });

  // Sol, 2026-12-06: Escape puts the card's preview away, and the pointer's rest that began
  // before it does not bring the preview back: the pointer enters the card, focus arrives at it
  // (opening its preview) and moves into its bubble, and Escape there comes before the rest ends.
  it("does not reopen the preview from a rest begun before Escape", () => {
    render(<StackEntry calloutOpen entry={ability} index={0} isTop={false} cardSize={{ width: 112, height: 156 }} onDismissCallout={() => {}} />);
    // The bubble's presence settles on the next frame.
    act(() => vi.advanceTimersByTime(50));
    const bell = screen.getByRole("button", { name: /auto-pass/i });
    fireEvent.mouseOver(card());
    act(() => vi.advanceTimersByTime(50));
    act(() => card().focus());
    // Reach guard: focus arriving opened the card's preview.
    expect(useUiStore.getState().inspectedObjectId).toBe(42);
    act(() => bell.focus());
    fireEvent.keyDown(bell, { key: "Escape" });
    expect(document.activeElement).toBe(card());
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    // Past the rest, with the pointer still on the card: no preview comes back.
    act(() => vi.advanceTimersByTime(1000));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });

  // A tap's emulated mouse events (a touch screen 1024px or wider) are not a mouse resting on
  // the card: the first tap on a shut ability opens its bubble and no preview. A mouse still
  // does, after its rest.
  it.each([
    { pointerType: "mouse", preview: 42 },
    { pointerType: "touch", preview: null },
    { pointerType: "pen", preview: null },
  ])("opens a preview after the rest only for a mouse ($pointerType)", ({ pointerType, preview }) => {
    render(view());
    // The browser's order for a press: pointer events, then (for touch and pen) the emulated
    // mouse events.
    fireEvent.pointerOver(card(), { pointerType });
    fireEvent.pointerDown(card(), { pointerType, pointerId: 1, isPrimary: true, button: 0 });
    fireEvent.pointerUp(card(), { pointerType, pointerId: 1, isPrimary: true, button: 0 });
    fireEvent.mouseOver(card());
    act(() => vi.advanceTimersByTime(1000));
    expect(useUiStore.getState().inspectedObjectId).toBe(preview);
  });
});
