import { act } from "react";
import { beforeEach, describe, expect, it } from "vitest";

import { usePreferencesStore } from "../preferencesStore";
import { useUiStore } from "../uiStore";

// Read through loose types so these tests also compile against a tree without the request store.
const restoreSince = (mark: number) => ({ restoreRequestsSince: mark }) as never;

describe("uiStore", () => {
  beforeEach(() => {
    act(() => {
      useUiStore.setState({
        selectedObjectId: null,
        hoveredObjectId: null,
        inspectedObjectId: null,
        inspectedCardName: null,
        inspectedFaceName: null,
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
    act(() => useUiStore.getState().inspectObjectSticky(99, undefined, "cursor", "Pithing Needle"));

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
    act(() => useUiStore.getState().inspectObject(5, "Back"));
    expect(useUiStore.getState().inspectedObjectId).toBe(5);
    expect(useUiStore.getState().inspectedFaceName).toBe("Back");
    expect(useUiStore.getState().altHeld).toBe(true);
  });

  it("keeps Alt pinned for the same sticky inspection but resets it for a different object", () => {
    act(() => {
      useUiStore.getState().inspectObjectSticky(5);
      useUiStore.getState().setAltHeld(true);
    });

    act(() => useUiStore.getState().inspectObjectSticky(5, "Back"));
    expect(useUiStore.getState()).toMatchObject({
      inspectedObjectId: 5,
      inspectedFaceName: "Back",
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

  it("ends a touch hold without closing a published card name shown since", () => {
    const store = useUiStore.getState();
    act(() => {
      store.inspectObjectSticky(5);
      store.beginTouchHold(5);
      store.inspectObject("Bala Ged Recovery", undefined, "immediate");
      store.endTouchHold(5);
    });
    expect(useUiStore.getState()).toMatchObject({
      touchHoldObjectId: null, inspectedObjectId: null, inspectedCardName: "Bala Ged Recovery", deliberateInspection: null,
    });
    act(() => useUiStore.getState().dismissPreview());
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
