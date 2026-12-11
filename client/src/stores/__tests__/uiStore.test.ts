import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { usePreferencesStore } from "../preferencesStore";
import { blockerAssignmentPairs, useUiStore } from "../uiStore";

// Read through loose types so these tests also compile against a tree without the request store.
const pendingRequest = () =>
  (useUiStore.getState() as unknown as { deliberateInspection?: { id: number } | null }).deliberateInspection;
const restoreSince = (mark: number) => ({ restoreRequestsSince: mark }) as never;

describe("uiStore", () => {
  beforeEach(() => {
    act(() => {
      useUiStore.setState({
        selectedObjectId: null,
        hoveredObjectId: null,
        inspectedObjectId: null,
        inspectedCardName: null,
        inspectedFaceIndex: 0,
        altHeld: false,
        selectedCardIds: [],
        autoPass: false,
        blockerAssignments: new Map(),
      });
    });
  });

  it("selectObject sets selectedObjectId", () => {
    act(() => useUiStore.getState().selectObject(42));
    expect(useUiStore.getState().selectedObjectId).toBe(42);
  });

  it("hoverObject sets hoveredObjectId", () => {
    act(() => useUiStore.getState().hoverObject(7));
    expect(useUiStore.getState().hoveredObjectId).toBe(7);
  });

  it("inspectObject sets inspectedObjectId", () => {
    act(() => useUiStore.getState().inspectObject(99));
    expect(useUiStore.getState().inspectedObjectId).toBe(99);
  });

  it("keeps a public log card name when its live object is unavailable", () => {
    act(() => useUiStore.getState().inspectObjectSticky(99, 0, "cursor", "Pithing Needle"));

    expect(useUiStore.getState()).toMatchObject({
      inspectedObjectId: 99,
      inspectedCardName: "Pithing Needle",
      previewSticky: true,
    });

    act(() => useUiStore.getState().dismissPreview());
    expect(useUiStore.getState().inspectedCardName).toBeNull();
  });

  it("inspecting a different object resets a pinned altHeld", () => {
    act(() => {
      useUiStore.getState().inspectObject(1);
      useUiStore.getState().setAltHeld(true);
    });
    expect(useUiStore.getState().altHeld).toBe(true);

    // Switching to a new card dismisses the old preview — Alt must not leak.
    act(() => useUiStore.getState().inspectObject(2));
    expect(useUiStore.getState().inspectedObjectId).toBe(2);
    expect(useUiStore.getState().altHeld).toBe(false);
  });

  it("re-inspecting the same object preserves a pinned altHeld", () => {
    act(() => {
      useUiStore.getState().inspectObject(5);
      useUiStore.getState().setAltHeld(true);
    });

    // Re-hover / face flip on the same card keeps the reader pinned.
    act(() => useUiStore.getState().inspectObject(5, 1));
    expect(useUiStore.getState().inspectedObjectId).toBe(5);
    expect(useUiStore.getState().inspectedFaceIndex).toBe(1);
    expect(useUiStore.getState().altHeld).toBe(true);
  });

  it("keeps Alt pinned for the same sticky inspection but resets it for a different object", () => {
    act(() => {
      useUiStore.getState().inspectObjectSticky(5);
      useUiStore.getState().setAltHeld(true);
    });

    act(() => useUiStore.getState().inspectObjectSticky(5, 1));
    expect(useUiStore.getState()).toMatchObject({
      inspectedObjectId: 5,
      inspectedFaceIndex: 1,
      previewSticky: true,
      altHeld: true,
    });

    act(() => useUiStore.getState().inspectObjectSticky(6));
    expect(useUiStore.getState()).toMatchObject({
      inspectedObjectId: 6,
      previewSticky: true,
      altHeld: false,
    });
  });

  it("closing one surface's sticky preview keeps another surface's pending request", () => {
    const store = useUiStore.getState();
    act(() => {
      store.inspectObjectSticky(5);
      // A hover from another surface replaces the shown card, then closes its own sticky flag.
      store.inspectObject(9, undefined, "immediate");
      store.setPreviewSticky(false);
    });
    expect(pendingRequest()?.id).toBe(5);

    act(() => {
      useUiStore.getState().inspectObjectSticky(5);
      useUiStore.getState().setPreviewSticky(false);
    });
    expect(pendingRequest()).toBeNull();
  });

  it("closing a stack preview of the same card keeps the board's request, and clears a queued one", () => {
    act(() => {
      useUiStore.getState().inspectObjectSticky(5, 0, "cursor", undefined, "playerHand");
      // The stack's own preview of the same card replaces what is shown.
      useUiStore.getState().inspectObject(5, undefined, "immediate", "cursor", "stack");
      useUiStore.getState().setPreviewSticky(false);
    });
    expect(pendingRequest()?.id).toBe(5);

    act(() => {
      useUiStore.getState().suppressCardReturnPreview("refusal");
      useUiStore.getState().inspectObjectSticky(7, 0, "cursor", undefined, "stack");
      useUiStore.getState().setPreviewSticky(false);
      useUiStore.getState().releaseCardReturnPreview("refusal");
    });
    expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: null, deliberateInspection: null });
  });

  describe("the leave of a card whose enter a refusal swallowed", () => {
    beforeEach(() => vi.useFakeTimers());
    afterEach(() => vi.useRealTimers());

    it("retires a hover that came and went during the refusal, so a later close still closes", () => {
      act(() => {
        useUiStore.getState().suppressCardReturnPreview("refusal");
        useUiStore.getState().inspectObjectSticky(42, 0, "cursor", undefined, "stack");
        useUiStore.getState().inspectObject(9, undefined, "immediate");
        useUiStore.getState().inspectObject(null);
        useUiStore.getState().releaseCardReturnPreview("refusal");
      });
      expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 42, previewSticky: true, swallowedHovers: 0 });

      // Focus leaving the request's own card, unrelated to the retired hover, closes it.
      act(() => {
        useUiStore.getState().inspectObject(null);
        vi.advanceTimersByTime(80);
      });
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
    });

    it("keeps the request for the matching leave after the refusal, when the hover entered during it", () => {
      act(() => {
        useUiStore.getState().suppressCardReturnPreview("refusal");
        useUiStore.getState().inspectObjectSticky(42);
        useUiStore.getState().inspectObject(9, undefined, "immediate");
        useUiStore.getState().releaseCardReturnPreview("refusal");
      });
      expect(useUiStore.getState().swallowedHovers).toBe(1);
      act(() => {
        useUiStore.getState().inspectObject(null);
        vi.advanceTimersByTime(80);
      });
      expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 42, previewSticky: true, swallowedHovers: 0 });
    });

    it("drops the sticky flag when a hover replaces another card's request", () => {
      act(() => {
        useUiStore.getState().inspectObjectSticky(42);
        useUiStore.getState().inspectObject(9, undefined, "immediate");
      });
      expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 9, previewSticky: false });
    });

    it("keeps a request made during the refusal; an unswallowed leave clears it", () => {
      act(() => {
        useUiStore.getState().suppressCardReturnPreview("refusal");
        useUiStore.getState().inspectObject(9, undefined, "immediate");
        useUiStore.getState().inspectObjectSticky(42);
        useUiStore.getState().releaseCardReturnPreview("refusal");
      });
      act(() => {
        useUiStore.getState().inspectObject(null);
        vi.advanceTimersByTime(80);
      });
      expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 42, previewSticky: true });

      // No enter was swallowed this time: the leave closes the preview as before.
      act(() => {
        useUiStore.getState().inspectObject(null);
        vi.advanceTimersByTime(80);
      });
      expect(useUiStore.getState().inspectedObjectId).toBeNull();
    });
  });

  it("restores only requests made after the release, and none after a dismissal", () => {
    const store = useUiStore.getState();
    act(() => store.inspectObjectSticky(5));
    const mark = store.previewRequestMark();
    act(() => store.suppressCardReturnPreview("a", restoreSince(mark)));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    act(() => useUiStore.getState().releaseCardReturnPreview("a"));

    act(() => useUiStore.getState().inspectObjectSticky(6));
    act(() => useUiStore.getState().dismissPreview());
    act(() => useUiStore.getState().suppressCardReturnPreview("b", restoreSince(mark)));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    act(() => useUiStore.getState().releaseCardReturnPreview("b"));
  });

  it("addSelectedCard appends to selectedCardIds", () => {
    act(() => {
      useUiStore.getState().addSelectedCard(5);
      useUiStore.getState().addSelectedCard(10);
    });
    expect(useUiStore.getState().selectedCardIds).toEqual([5, 10]);
  });

  it("cycleSelectedCard deselects an already-selected card", () => {
    act(() => {
      useUiStore.getState().cycleSelectedCard(5, 2);
      useUiStore.getState().cycleSelectedCard(10, 2);
      useUiStore.getState().cycleSelectedCard(5, 2);
    });
    expect(useUiStore.getState().selectedCardIds).toEqual([10]);
  });

  it("cycleSelectedCard adds while under the cap", () => {
    act(() => {
      useUiStore.getState().cycleSelectedCard(5, 2);
      useUiStore.getState().cycleSelectedCard(10, 2);
    });
    expect(useUiStore.getState().selectedCardIds).toEqual([5, 10]);
  });

  it("cycleSelectedCard swaps the single selection at max === 1", () => {
    act(() => {
      useUiStore.getState().cycleSelectedCard(5, 1);
      useUiStore.getState().cycleSelectedCard(10, 1);
    });
    expect(useUiStore.getState().selectedCardIds).toEqual([10]);
  });

  it("cycleSelectedCard evicts the oldest selection at the cap", () => {
    act(() => {
      useUiStore.getState().cycleSelectedCard(5, 2);
      useUiStore.getState().cycleSelectedCard(10, 2);
      useUiStore.getState().cycleSelectedCard(15, 2);
    });
    expect(useUiStore.getState().selectedCardIds).toEqual([10, 15]);
  });

  it("clearSelectedCards resets selectedCardIds", () => {
    act(() => {
      useUiStore.getState().addSelectedCard(1);
      useUiStore.getState().clearSelectedCards();
    });

    expect(useUiStore.getState().selectedCardIds).toEqual([]);
  });

  it("toggleAutoPass flips autoPass boolean", () => {
    expect(useUiStore.getState().autoPass).toBe(false);
    act(() => useUiStore.getState().toggleAutoPass());
    expect(useUiStore.getState().autoPass).toBe(true);
  });

  it("retains multiple attackers for one blocker and removes only the chosen pair", () => {
    act(() => {
      useUiStore.getState().assignBlocker(10, 100);
      useUiStore.getState().assignBlocker(10, 101);
      useUiStore.getState().assignBlocker(10, 100);
    });

    expect(blockerAssignmentPairs(useUiStore.getState().blockerAssignments)).toEqual([
      [10, 100],
      [10, 101],
    ]);

    act(() => useUiStore.getState().removeBlockerAssignment(10, 100));
    expect(blockerAssignmentPairs(useUiStore.getState().blockerAssignments)).toEqual([[10, 101]]);
  });

  it("setGroupBlockerAssignments replaces only in-group attackers, keeping out-of-group ones", () => {
    act(() => {
      useUiStore.getState().assignBlocker(10, 100);
      useUiStore.getState().assignBlocker(10, 200);
      useUiStore.getState().setGroupBlockerAssignments(10, [100, 101], [101]);
    });

    expect(blockerAssignmentPairs(useUiStore.getState().blockerAssignments).sort()).toEqual([
      [10, 101],
      [10, 200],
    ].sort());
  });

  it("setGroupBlockerAssignments deletes the blocker's key when the result is empty", () => {
    act(() => {
      useUiStore.getState().assignBlocker(10, 100);
      useUiStore.getState().setGroupBlockerAssignments(10, [100], []);
    });

    expect(useUiStore.getState().blockerAssignments.has(10)).toBe(false);
  });

  it("clearCombatSelection resets pendingBlocker", () => {
    act(() => {
      useUiStore.getState().setPendingBlocker(100);
      useUiStore.getState().clearCombatSelection();
    });

    expect(useUiStore.getState().pendingBlocker).toBeNull();
  });

  it("toggleDebugClickModeButtonVisible flips the pinned click-mode control", () => {
    expect(useUiStore.getState().debugClickModeButtonVisible).toBe(false);
    act(() => useUiStore.getState().toggleDebugClickModeButtonVisible());
    expect(useUiStore.getState().debugClickModeButtonVisible).toBe(true);
    act(() => useUiStore.getState().toggleDebugClickModeButtonVisible());
    expect(useUiStore.getState().debugClickModeButtonVisible).toBe(false);
  });

  it("toggleLogPanel closes the panel and remembers the closed choice", () => {
    act(() => {
      useUiStore.setState({ logPanelOpen: true });
      usePreferencesStore.setState({ logPanelLastChoice: "open" });
    });

    act(() => useUiStore.getState().toggleLogPanel());

    expect(useUiStore.getState().logPanelOpen).toBe(false);
    expect(usePreferencesStore.getState().logPanelLastChoice).toBe("closed");
  });

  it("toggleLogPanel opens the panel and remembers the open choice", () => {
    act(() => {
      useUiStore.setState({ logPanelOpen: false });
      usePreferencesStore.setState({ logPanelLastChoice: "closed" });
    });

    act(() => useUiStore.getState().toggleLogPanel());

    expect(useUiStore.getState().logPanelOpen).toBe(true);
    expect(usePreferencesStore.getState().logPanelLastChoice).toBe("open");
  });

  it("setLogPanelOpenByUser(false) remembers the closed choice", () => {
    act(() => {
      useUiStore.setState({ logPanelOpen: true });
      usePreferencesStore.setState({ logPanelLastChoice: "open" });
    });

    act(() => useUiStore.getState().setLogPanelOpenByUser(false));

    expect(useUiStore.getState().logPanelOpen).toBe(false);
    expect(usePreferencesStore.getState().logPanelLastChoice).toBe("closed");
  });

  it("setLogPanelOpen is engine-initiated and does not touch the remembered choice", () => {
    act(() => {
      useUiStore.setState({ logPanelOpen: false });
      usePreferencesStore.setState({ logPanelLastChoice: "closed" });
    });

    act(() => useUiStore.getState().setLogPanelOpen(true));

    expect(useUiStore.getState().logPanelOpen).toBe(true);
    expect(usePreferencesStore.getState().logPanelLastChoice).toBe("closed");
  });
});
