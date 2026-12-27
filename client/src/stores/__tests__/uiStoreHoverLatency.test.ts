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

  it.each([["a hover's", false], ["a sticky", true]] as const)("keeps %s preview while the stack's moving bubble covers the still mouse, and closes it once the bubble rests there", (_name, sticky) => {
    let moving = true;
    vi.spyOn(document, "querySelector").mockImplementation((sel) =>
      moving && sel === "[data-stack-callout-moving]:not([data-stack-callout-mouse-moved]):hover" ? document.createElement("div") : null,
    );
    useUiStore.getState().inspectObject(5);
    useUiStore.setState({ previewSticky: sticky });
    useUiStore.getState().inspectObject(null);
    vi.advanceTimersByTime(1000);
    expect(useUiStore.getState().inspectedObjectId).toBe(5);
    moving = false;
    vi.advanceTimersByTime(50);
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });

  it("shows no delayed preview once the stack's bubble has come to rest over the card", () => {
    let moving = true;
    vi.spyOn(document, "querySelector").mockImplementation((sel) =>
      moving && sel === "[data-stack-callout-moving]:not([data-stack-callout-mouse-moved]):hover" ? document.createElement("div") : null,
    );
    usePreferencesStore.setState({ cardPreviewHoverDelayMs: 300 });
    useUiStore.getState().inspectObject(5);
    vi.advanceTimersByTime(100);
    useUiStore.getState().inspectObject(null);
    vi.advanceTimersByTime(150);
    moving = false;
    vi.advanceTimersByTime(1000);
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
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

  it("waits at least the asked time, also with no hover delay or with a shorter one", () => {
    useUiStore.getState().inspectObject(5, undefined, { atLeastMs: 120 });
    vi.advanceTimersByTime(119);
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    expect(useUiStore.getState().isPreviewShownOrPending()).toBe(true);
    vi.advanceTimersByTime(1);
    expect(useUiStore.getState().inspectedObjectId).toBe(5);

    useUiStore.getState().dismissPreview();
    usePreferencesStore.setState({ cardPreviewHoverDelayMs: 50 });
    useUiStore.getState().inspectObject(6, undefined, { atLeastMs: 120 });
    vi.advanceTimersByTime(119);
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    vi.advanceTimersByTime(1);
    expect(useUiStore.getState().inspectedObjectId).toBe(6);
  });

  it("waits the hover delay when that is longer than the asked time", () => {
    usePreferencesStore.setState({ cardPreviewHoverDelayMs: 300 });
    useUiStore.getState().inspectObject(5, undefined, { atLeastMs: 120 });
    vi.advanceTimersByTime(299);
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    vi.advanceTimersByTime(1);
    expect(useUiStore.getState().inspectedObjectId).toBe(5);
  });

  it("cancels a show that waits at least so long when the cursor leaves first", () => {
    vi.spyOn(document, "querySelector").mockReturnValue(null);
    useUiStore.getState().inspectObject(5, undefined, { atLeastMs: 120 });
    vi.advanceTimersByTime(60);
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    useUiStore.getState().inspectObject(null);
    vi.advanceTimersByTime(500);
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    expect(useUiStore.getState().isPreviewShownOrPending()).toBe(false);
  });

  it("drops a waiting show when the cursor leaves with Alt on and no preview open", () => {
    vi.spyOn(document, "querySelector").mockReturnValue(null);
    useUiStore.getState().setAltHeld(true);
    useUiStore.getState().inspectObject(5, undefined, { atLeastMs: 120 });
    vi.advanceTimersByTime(60);
    useUiStore.getState().inspectObject(null);
    vi.advanceTimersByTime(500);
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
    expect(useUiStore.getState().isPreviewShownOrPending()).toBe(false);
  });

  it("leaves an Alt-pinned preview and its owner alone when a waiting show for another card is dropped", () => {
    vi.spyOn(document, "querySelector").mockReturnValue(null);
    useUiStore.getState().inspectObject(9, undefined, "hover", "cursor", undefined, "stack:9");
    useUiStore.getState().setAltHeld(true);
    useUiStore.getState().inspectObject(5, undefined, { atLeastMs: 120 });
    expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 9, previewOwner: "stack:9" });
    vi.advanceTimersByTime(60);
    useUiStore.getState().inspectObject(null);
    vi.advanceTimersByTime(500);
    expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 9, altHeld: true, previewOwner: "stack:9" });
  });

  it("still shows a waiting show for the card the cursor stays on while Alt pins another", () => {
    const hoveredCard = document.createElement("div");
    hoveredCard.dataset.cardHover = "true";
    vi.spyOn(document, "querySelector").mockImplementation((sel) =>
      sel === "[data-card-hover]:hover" ? hoveredCard : null,
    );
    useUiStore.getState().inspectObject(9);
    useUiStore.getState().setAltHeld(true);
    useUiStore.getState().inspectObject(5, undefined, { atLeastMs: 120 });
    vi.advanceTimersByTime(120);
    expect(useUiStore.getState().inspectedObjectId).toBe(5);
  });
});
