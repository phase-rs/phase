import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { TURN_BANNER_DURATION_MS } from "../../animation/types";
import { usePreferencesStore } from "../preferencesStore";
import { useUiStore } from "../uiStore";

describe("flashTurnBanner", () => {
  let restorePreferences: () => void;
  let updateVisibility: (value: DocumentVisibilityState) => void;

  beforeEach(() => {
    vi.useFakeTimers();
    const getter = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    updateVisibility = (value) => { getter.mockReturnValue(value); };
    const preferences = usePreferencesStore.getState();
    restorePreferences = () => usePreferencesStore.setState({
      animationSpeedMultiplier: preferences.animationSpeedMultiplier,
      pacingMultipliers: preferences.pacingMultipliers,
    });
    usePreferencesStore.setState({
      animationSpeedMultiplier: 1,
      pacingMultipliers: { ...preferences.pacingMultipliers, banners: 1 },
    });
    useUiStore.setState({ showTurnBanner: false });
  });

  afterEach(() => {
    // Optional only so the baseline's red leg fails at assertions, not teardown.
    useUiStore.getState().resetTurnBanner?.();
    restorePreferences();
    vi.clearAllTimers();
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  function visibility(value: DocumentVisibilityState) {
    updateVisibility(value);
    document.dispatchEvent(new Event("visibilitychange"));
  }

  it("gives a replacement banner its full duration instead of the previous timer's remainder", () => {
    useUiStore.getState().flashTurnBanner("YOUR TURN", 3, true);
    vi.advanceTimersByTime(TURN_BANNER_DURATION_MS - 1);
    useUiStore.getState().flashTurnBanner("SEAT 4'S TURN", 5, false);
    vi.advanceTimersByTime(1);
    expect(useUiStore.getState()).toMatchObject({
      showTurnBanner: true,
      turnBannerText: "SEAT 4'S TURN",
      turnBannerNumber: 5,
      turnBannerIsYours: false,
    });
    vi.advanceTimersByTime(TURN_BANNER_DURATION_MS - 2);
    expect(useUiStore.getState().showTurnBanner).toBe(true);
    vi.advanceTimersByTime(1);
    expect(useUiStore.getState().showTurnBanner).toBe(false);
  });

  it("defers a hidden tab's banner and starts its full duration on becoming visible", () => {
    visibility("hidden");
    useUiStore.getState().flashTurnBanner("YOUR TURN", 3, true);
    expect(useUiStore.getState().showTurnBanner).toBe(false);
    vi.advanceTimersByTime(TURN_BANNER_DURATION_MS * 10);
    visibility("visible");
    expect(useUiStore.getState()).toMatchObject({ showTurnBanner: true, turnBannerText: "YOUR TURN" });
    vi.advanceTimersByTime(TURN_BANNER_DURATION_MS - 1);
    expect(useUiStore.getState().showTurnBanner).toBe(true);
    vi.advanceTimersByTime(1);
    expect(useUiStore.getState().showTurnBanner).toBe(false);
  });

  it("drops a deferred banner when a committed takeback replaces its turn", () => {
    visibility("hidden");
    let current = true;
    const isCurrent = vi.fn(() => current);
    useUiStore.getState().flashTurnBanner("YOUR TURN", 3, true, isCurrent);
    current = false;
    visibility("visible");
    expect(useUiStore.getState().showTurnBanner).toBe(false);
    expect(isCurrent).toHaveBeenCalledTimes(1);
    expect(vi.getTimerCount()).toBe(0);
    visibility("visible");
    expect(isCurrent).toHaveBeenCalledTimes(1);
  });

  it("shows a still-current deferred turn for its full duration on return", () => {
    visibility("hidden");
    const isCurrent = vi.fn(() => true);
    useUiStore.getState().flashTurnBanner("YOUR TURN", 3, true, isCurrent);
    expect(isCurrent).not.toHaveBeenCalled();
    vi.advanceTimersByTime(TURN_BANNER_DURATION_MS * 10);
    visibility("visible");
    expect(isCurrent).toHaveBeenCalledTimes(1);
    expect(useUiStore.getState().showTurnBanner).toBe(true);
    vi.advanceTimersByTime(TURN_BANNER_DURATION_MS - 1);
    expect(useUiStore.getState().showTurnBanner).toBe(true);
    vi.advanceTimersByTime(1);
    expect(useUiStore.getState().showTurnBanner).toBe(false);
    const notYetCommitted = vi.fn(() => false);
    useUiStore.getState().flashTurnBanner("SEAT 2'S TURN", 4, false, notYetCommitted);
    expect(notYetCommitted).not.toHaveBeenCalled();
    expect(useUiStore.getState().showTurnBanner).toBe(true);
  });

  it("retains only the latest hidden turn and consumes its visibility listener once", () => {
    visibility("hidden");
    useUiStore.getState().flashTurnBanner("SEAT 2'S TURN", 3, false);
    useUiStore.getState().flashTurnBanner("YOUR TURN", 4, true);
    expect(useUiStore.getState().showTurnBanner).toBe(false);
    visibility("visible");
    expect(useUiStore.getState()).toMatchObject({
      showTurnBanner: true, turnBannerText: "YOUR TURN", turnBannerNumber: 4, turnBannerIsYours: true,
    });
    vi.advanceTimersByTime(TURN_BANNER_DURATION_MS - 1);
    visibility("visible");
    vi.advanceTimersByTime(1);
    expect(useUiStore.getState().showTurnBanner).toBe(false);
    visibility("hidden");
    visibility("visible");
    expect(useUiStore.getState().showTurnBanner).toBe(false);
  });

  it("cancels a visible banner's timer when its replacement arrives hidden", () => {
    useUiStore.getState().flashTurnBanner("YOUR TURN", 3, true);
    vi.advanceTimersByTime(TURN_BANNER_DURATION_MS - 1);
    visibility("hidden");
    useUiStore.getState().flashTurnBanner("SEAT 3'S TURN", 4, false);
    visibility("visible");
    vi.advanceTimersByTime(1);
    expect(useUiStore.getState()).toMatchObject({ showTurnBanner: true, turnBannerText: "SEAT 3'S TURN" });
  });

  it("does not resurrect a deferred banner after switching to instant while hidden", () => {
    visibility("hidden");
    useUiStore.getState().flashTurnBanner("YOUR TURN", 3, true);
    usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
    visibility("visible");
    expect(useUiStore.getState().showTurnBanner).toBe(false);
  });

  it("clears the previous banner when its replacement has zero pacing", () => {
    useUiStore.getState().flashTurnBanner("YOUR TURN", 3, true);
    const preferences = usePreferencesStore.getState();
    usePreferencesStore.setState({ pacingMultipliers: { ...preferences.pacingMultipliers, banners: 0 } });
    useUiStore.getState().flashTurnBanner("SEAT 2'S TURN", 4, false);
    expect(useUiStore.getState().showTurnBanner).toBe(false);
  });
});
