import { describe, expect, it, beforeEach, afterEach, vi } from "vitest";

import { useUiStore } from "../uiStore";
import { usePreferencesStore } from "../preferencesStore";

/**
 * Covers the configurable card-hover latency wired into `inspectObject`. The
 * delay is the whole feature, so these exercise the branches a regression would
 * silently break: delayed first show, cancel-on-hover-out, instant retarget
 * while a preview is already open, the "shift" bind-key exclusion, and the
 * "immediate" timing bypass used by long-press.
 */
describe("uiStore inspectObject hover latency", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    // jsdom has no matchMedia; the latency only applies on hover-capable
    // devices, so stub "(hover: hover)" → true for these tests.
    window.matchMedia = ((query: string) => ({
      matches: true,
      media: query,
      onchange: null,
      addEventListener: () => {},
      removeEventListener: () => {},
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => false,
    })) as unknown as typeof window.matchMedia;
    useUiStore.getState().dismissPreview();
    useUiStore.setState({ inspectedObjectId: null });
    usePreferencesStore.setState({ cardPreviewMode: "follow", cardPreviewHoverDelayMs: 0 });
  });

  afterEach(() => {
    useUiStore.getState().dismissPreview();
    vi.clearAllTimers();
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("defers the first preview by cardPreviewHoverDelayMs", () => {
    usePreferencesStore.setState({ cardPreviewHoverDelayMs: 300 });
    useUiStore.getState().inspectObject(5);

    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    vi.advanceTimersByTime(299);
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    vi.advanceTimersByTime(1);
    expect(useUiStore.getState().inspectedObjectId).toBe(5);
  });

  it("shows instantly when the delay is 0 (default)", () => {
    useUiStore.getState().inspectObject(7);
    expect(useUiStore.getState().inspectedObjectId).toBe(7);
  });

  it("cancels a pending show when the cursor leaves before the delay elapses", () => {
    // The clear path asks the browser for its `:hover` element; null = the
    // cursor is over nothing inspectable, so the deferred show is cancelled.
    vi.spyOn(document, "querySelector").mockReturnValue(null);
    usePreferencesStore.setState({ cardPreviewHoverDelayMs: 300 });
    useUiStore.getState().inspectObject(5);
    vi.advanceTimersByTime(100);
    useUiStore.getState().inspectObject(null);
    vi.advanceTimersByTime(500);
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });

  it("keeps a pending show through a transient leave while the pointer remains over a card", () => {
    const hoveredCard = document.createElement("div");
    hoveredCard.dataset.cardHover = "true";
    // `:hover` resolves to a card element → the transient leave is ignored.
    vi.spyOn(document, "querySelector").mockImplementation((sel) =>
      sel === "[data-card-hover]:hover" ? hoveredCard : null,
    );
    usePreferencesStore.setState({ cardPreviewHoverDelayMs: 300 });

    useUiStore.getState().inspectObject(5);
    vi.advanceTimersByTime(100);
    useUiStore.getState().inspectObject(null);
    vi.advanceTimersByTime(50);

    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    vi.advanceTimersByTime(150);
    expect(useUiStore.getState().inspectedObjectId).toBe(5);
  });

  it("does not clear an open preview on a stale leave while the pointer remains over a card", () => {
    const hoveredCard = document.createElement("div");
    hoveredCard.dataset.cardHover = "true";
    // The card is still the browser's `:hover` target, so the stale mouseleave
    // must not dismiss the open preview.
    vi.spyOn(document, "querySelector").mockImplementation((sel) =>
      sel === "[data-card-hover]:hover" ? hoveredCard : null,
    );
    usePreferencesStore.setState({ cardPreviewHoverDelayMs: 300 });

    useUiStore.getState().inspectObject(5);
    vi.advanceTimersByTime(300);
    useUiStore.getState().inspectObject(null);
    vi.advanceTimersByTime(50);

    expect(useUiStore.getState().inspectedObjectId).toBe(5);
  });

  it("switches instantly while a preview is already open", () => {
    usePreferencesStore.setState({ cardPreviewHoverDelayMs: 300 });
    useUiStore.getState().inspectObject(5);
    vi.advanceTimersByTime(300);
    expect(useUiStore.getState().inspectedObjectId).toBe(5);

    // Retarget without leaving: a preview is open, so the swap is immediate.
    useUiStore.getState().inspectObject(6);
    expect(useUiStore.getState().inspectedObjectId).toBe(6);
  });

  it.each([0, 100, 300])("keeps the slim hand's 150ms minimum when retargeting with a %ims preference", (delay) => {
    usePreferencesStore.setState({ cardPreviewHoverDelayMs: delay });
    useUiStore.getState().inspectObject(5, undefined, "immediate");

    useUiStore.getState().inspectObject(6, undefined, "hover", "cursor", "playerHand", 150);
    expect(useUiStore.getState().inspectedObjectId).toBe(5);
    vi.advanceTimersByTime(149);
    expect(useUiStore.getState().inspectedObjectId).toBe(5);
    vi.advanceTimersByTime(1);
    expect(useUiStore.getState().inspectedObjectId).toBe(6);
  });

  it.each([0, 100, 300])("uses the longer of the first-show preference (%ims) and the slim hand's minimum", (delay) => {
    usePreferencesStore.setState({ cardPreviewHoverDelayMs: delay });
    useUiStore.getState().inspectObject(5, undefined, "hover", "cursor", "playerHand", 150);
    vi.advanceTimersByTime(Math.max(delay, 150) - 1);
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    vi.advanceTimersByTime(1);
    expect(useUiStore.getState().inspectedObjectId).toBe(5);
  });

  it("keeps the old preview while briefly crossing another hand card, then waits afresh on the next card", () => {
    usePreferencesStore.setState({ cardPreviewHoverDelayMs: 300 });
    useUiStore.getState().inspectObject(5, undefined, "immediate");
    useUiStore.getState().inspectObject(6, undefined, "hover", "cursor", "playerHand", 150);
    vi.advanceTimersByTime(60);
    useUiStore.getState().inspectObject(null);
    useUiStore.getState().inspectObject(7, undefined, "hover", "cursor", "playerHand", 150);
    vi.advanceTimersByTime(149);
    expect(useUiStore.getState().inspectedObjectId).toBe(5);
    vi.advanceTimersByTime(1);
    expect(useUiStore.getState().inspectedObjectId).toBe(7);
  });

  it("cancels the slim hand's pending retarget when the pointer leaves all cards", () => {
    vi.spyOn(document, "querySelector").mockReturnValue(null);
    usePreferencesStore.setState({ cardPreviewHoverDelayMs: 300 });
    useUiStore.getState().inspectObject(5, undefined, "immediate");
    useUiStore.getState().inspectObject(6, undefined, "hover", "cursor", "playerHand", 150);
    vi.advanceTimersByTime(60);
    useUiStore.getState().inspectObject(null);
    vi.advanceTimersByTime(500);
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });

  it("does not apply the slim hand minimum to explicit immediate inspections", () => {
    usePreferencesStore.setState({ cardPreviewHoverDelayMs: 300 });
    useUiStore.getState().inspectObject(5, undefined, "immediate", "cursor", "playerHand", 150);
    expect(useUiStore.getState().inspectedObjectId).toBe(5);
  });

  it("ignores the latency in shift bind-key mode", () => {
    usePreferencesStore.setState({ cardPreviewMode: "shift", cardPreviewHoverDelayMs: 300 });
    useUiStore.getState().inspectObject(5);
    expect(useUiStore.getState().inspectedObjectId).toBe(5);
  });

  it("bypasses the latency for immediate (long-press) inspects", () => {
    usePreferencesStore.setState({ cardPreviewHoverDelayMs: 300 });
    useUiStore.getState().inspectObject(5, undefined, "immediate");
    expect(useUiStore.getState().inspectedObjectId).toBe(5);
  });
});
