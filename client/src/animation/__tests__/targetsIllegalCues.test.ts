import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  getTargetsIllegalCuesSnapshot,
  resetTargetsIllegalCues,
  showTargetsIllegalCue,
  showTargetsIllegalNotice,
} from "../targetsIllegalCues.ts";

const RECT = { left: 10, top: 20, width: 80, height: 112 };

beforeEach(() => {
  vi.useFakeTimers();
  resetTargetsIllegalCues();
});

afterEach(() => {
  resetTargetsIllegalCues();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("targetsIllegalCues", () => {
  it("gives one object two cues under unique keys and removes each independently", () => {
    const removeFirst = showTargetsIllegalCue({ key: "bolt-1", objectId: 42, mode: "slot" });
    const removeSecond = showTargetsIllegalCue({ key: "bolt-2", objectId: 42, mode: "slot" });

    expect(getTargetsIllegalCuesSnapshot().map((cue) => cue.key)).toEqual(["bolt-1", "bolt-2"]);

    removeFirst();
    removeFirst();
    expect(getTargetsIllegalCuesSnapshot().map((cue) => cue.key)).toEqual(["bolt-2"]);

    removeSecond();
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
  });

  it("shows nothing when the signal is already aborted", () => {
    const controller = new AbortController();
    controller.abort();

    const remove = showTargetsIllegalCue(
      { key: "bolt-1", objectId: 42, mode: "slot" },
      controller.signal,
    );

    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
    remove();
  });

  it("removes a cue when its signal aborts afterwards", () => {
    const controller = new AbortController();
    const remove = showTargetsIllegalCue(
      { key: "bolt-1", objectId: 42, mode: "slot" },
      controller.signal,
    );
    expect(getTargetsIllegalCuesSnapshot()).toHaveLength(1);

    controller.abort();
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);

    remove();
  });

  it("keeps a notice for 1200 ms at pace 1", () => {
    showTargetsIllegalNotice(42, RECT, 1);

    expect(getTargetsIllegalCuesSnapshot()).toEqual([
      expect.objectContaining({ objectId: 42, mode: "notice", rect: RECT }),
    ]);
    vi.advanceTimersByTime(1199);
    expect(getTargetsIllegalCuesSnapshot()).toHaveLength(1);
    vi.advanceTimersByTime(1);
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
  });

  it("keeps a notice for 1200 ms at pace 0.5 too", () => {
    showTargetsIllegalNotice(42, RECT, 0.5);

    expect(getTargetsIllegalCuesSnapshot()).toHaveLength(1);
    vi.advanceTimersByTime(1199);
    expect(getTargetsIllegalCuesSnapshot()).toHaveLength(1);
    vi.advanceTimersByTime(1);
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
  });

  it("shows no notice at pace 0 or below", () => {
    showTargetsIllegalNotice(42, RECT, 0);
    showTargetsIllegalNotice(42, RECT, -1);

    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
    vi.advanceTimersByTime(5000);
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
  });

  it("removes every cue when the document becomes hidden", () => {
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    showTargetsIllegalCue({ key: "slot", objectId: 42, mode: "slot" });
    showTargetsIllegalNotice(42, RECT, 1);
    expect(getTargetsIllegalCuesSnapshot()).toHaveLength(2);

    visibility.mockReturnValue("hidden");
    document.dispatchEvent(new Event("visibilitychange"));

    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
    vi.advanceTimersByTime(5000);
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
  });

  it("shows nothing while the document is already hidden", () => {
    vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");

    showTargetsIllegalCue({ key: "slot", objectId: 42, mode: "slot" });
    showTargetsIllegalNotice(42, RECT, 1);

    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
  });
});
