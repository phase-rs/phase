import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  TARGETS_ILLEGAL_HOLD_MS,
  endTargetsIllegalHolds,
  getTargetsIllegalCuesSnapshot,
  holdTargetsIllegal,
  resetTargetsIllegalCues,
  subscribeTargetsIllegalCues,
  targetsIllegalHoldFor,
} from "../targetsIllegalCues.ts";

const reportBoundaryError = vi.hoisted(() => vi.fn());
vi.mock("../../services/telemetryEvents", () => ({ reportBoundaryError }));

const OBJECT = 42;

beforeEach(() => {
  vi.useFakeTimers();
  resetTargetsIllegalCues();
  reportBoundaryError.mockClear();
});

afterEach(() => {
  resetTargetsIllegalCues();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("holdTargetsIllegal", () => {
  it("holds a slot cue for TARGETS_ILLEGAL_HOLD_MS at pace 1", () => {
    const hold = holdTargetsIllegal(OBJECT, 1)!;

    expect(TARGETS_ILLEGAL_HOLD_MS).toBe(450);
    expect(getTargetsIllegalCuesSnapshot()).toEqual([
      { key: hold.key, objectId: OBJECT, mode: "slot" },
    ]);
    expect(targetsIllegalHoldFor(OBJECT)).toBe(hold);

    vi.advanceTimersByTime(449);
    expect(getTargetsIllegalCuesSnapshot()).toHaveLength(1);
    expect(targetsIllegalHoldFor(OBJECT)).toBe(hold);

    vi.advanceTimersByTime(1);
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
    expect(targetsIllegalHoldFor(OBJECT)).toBeUndefined();
  });

  it("scales its life with pace", () => {
    holdTargetsIllegal(OBJECT, 0.5);

    vi.advanceTimersByTime(224);
    expect(getTargetsIllegalCuesSnapshot()).toHaveLength(1);
    vi.advanceTimersByTime(1);
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
  });

  it("shows nothing at pace 0 or below, already aborted, or while hidden", () => {
    const controller = new AbortController();
    controller.abort();
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");

    expect(holdTargetsIllegal(OBJECT, 0)).toBeNull();
    expect(holdTargetsIllegal(OBJECT, -1)).toBeNull();
    expect(holdTargetsIllegal(OBJECT, 1, controller.signal)).toBeNull();
    expect(holdTargetsIllegal(OBJECT, 1)).toBeNull();
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
    visibility.mockRestore();

    expect(holdTargetsIllegal(OBJECT, 1)).not.toBeNull();
  });

  it("keeps the hold open while a gate is open and ends at once when the last gate releases after the time", () => {
    const hold = holdTargetsIllegal(OBJECT, 1)!;
    const ended = vi.fn();
    hold.whenEnded(ended);
    const release = hold.keepOpen();

    vi.advanceTimersByTime(450);
    expect(getTargetsIllegalCuesSnapshot()).toHaveLength(1);
    expect(ended).not.toHaveBeenCalled();

    vi.advanceTimersByTime(100);
    expect(getTargetsIllegalCuesSnapshot()).toHaveLength(1);
    release();
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
    expect(ended).toHaveBeenCalledExactlyOnceWith("left");
  });

  it("ends at its own time when every gate releases before it", () => {
    const hold = holdTargetsIllegal(OBJECT, 1)!;
    const ended = vi.fn();
    hold.whenEnded(ended);
    const first = hold.keepOpen();
    const second = hold.keepOpen();

    vi.advanceTimersByTime(100);
    first();
    first();
    second();
    vi.advanceTimersByTime(349);
    expect(getTargetsIllegalCuesSnapshot()).toHaveLength(1);
    expect(ended).not.toHaveBeenCalled();

    vi.advanceTimersByTime(1);
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
    expect(ended).toHaveBeenCalledExactlyOnceWith("left");
  });

  it("ignores system clock changes while a hold is running", () => {
    const hold = holdTargetsIllegal(OBJECT, 1)!;
    const ended = vi.fn();
    hold.whenEnded(ended);
    vi.advanceTimersByTime(100);

    const wall = Date.now();
    const release = hold.keepOpen();
    vi.setSystemTime(wall + 60 * 60 * 1000);
    release();
    vi.setSystemTime(wall - 60 * 60 * 1000);

    expect(getTargetsIllegalCuesSnapshot()).toHaveLength(1);
    expect(ended).not.toHaveBeenCalled();

    vi.advanceTimersByTime(349);
    expect(getTargetsIllegalCuesSnapshot()).toHaveLength(1);
    expect(ended).not.toHaveBeenCalled();

    vi.advanceTimersByTime(1);
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
    expect(ended).toHaveBeenCalledExactlyOnceWith("left");
  });

  it("keeps the timer from ending the hold while any gate remains open", () => {
    const hold = holdTargetsIllegal(OBJECT, 1)!;
    const first = hold.keepOpen();
    const second = hold.keepOpen();

    vi.advanceTimersByTime(450);
    first();
    expect(getTargetsIllegalCuesSnapshot()).toHaveLength(1);
    second();
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
  });

  it("ends once, even when cancelled or ended again after leaving", () => {
    const hold = holdTargetsIllegal(OBJECT, 1)!;
    const ended = vi.fn();
    hold.whenEnded(ended);

    vi.advanceTimersByTime(450);
    hold.cancel();
    endTargetsIllegalHolds();
    vi.advanceTimersByTime(5000);

    expect(ended).toHaveBeenCalledExactlyOnceWith("left");
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
  });

  it("calls callbacks before removing the cue and publishing, in one turn", () => {
    const hold = holdTargetsIllegal(OBJECT, 1)!;
    const order: string[] = [];
    subscribeTargetsIllegalCues(() => {
      order.push(`published:${getTargetsIllegalCuesSnapshot().length}`);
    });
    hold.whenEnded((how) => {
      order.push(`ended:${how}:${getTargetsIllegalCuesSnapshot().length}`);
    });

    vi.advanceTimersByTime(450);

    expect(order).toEqual(["ended:left:1", "published:0"]);
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
  });

  it("calls a callback registered after the end at once, with how it ended", () => {
    const hold = holdTargetsIllegal(OBJECT, 1)!;
    hold.cancel();

    const late = vi.fn();
    const unregister = hold.whenEnded(late);

    expect(late).toHaveBeenCalledExactlyOnceWith("cancelled");
    unregister();
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
  });

  it("unregisters a callback before the end", () => {
    const hold = holdTargetsIllegal(OBJECT, 1)!;
    const removed = vi.fn();
    const kept = vi.fn();
    const unregister = hold.whenEnded(removed);
    hold.whenEnded(kept);
    unregister();

    vi.advanceTimersByTime(450);

    expect(removed).not.toHaveBeenCalled();
    expect(kept).toHaveBeenCalledExactlyOnceWith("left");
  });

  it("keeps removing the cue and calling later callbacks when one callback throws", () => {
    const hold = holdTargetsIllegal(OBJECT, 1)!;
    const after = vi.fn();
    const failure = new Error("boom");
    expect(() => hold.whenEnded(() => {
      throw failure;
    })).not.toThrow();
    hold.whenEnded(after);

    expect(() => vi.advanceTimersByTime(450)).not.toThrow();
    expect(reportBoundaryError).toHaveBeenCalledExactlyOnceWith(failure);
    expect(after).toHaveBeenCalledExactlyOnceWith("left");
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
    expect(targetsIllegalHoldFor(OBJECT)).toBeUndefined();
  });

  it.each(["cancel", "abort", "hidden"] as const)("ends as cancelled on %s", (method) => {
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    const controller = new AbortController();
    const hold = holdTargetsIllegal(OBJECT, 1, method === "abort" ? controller.signal : undefined)!;
    const ended = vi.fn();
    hold.whenEnded(ended);

    if (method === "cancel") hold.cancel();
    else if (method === "abort") controller.abort();
    else {
      visibility.mockReturnValue("hidden");
      document.dispatchEvent(new Event("visibilitychange"));
    }

    expect(ended).toHaveBeenCalledExactlyOnceWith("cancelled");
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);

    vi.advanceTimersByTime(1000);
    expect(ended).toHaveBeenCalledTimes(1);
  });

  it.each(["endAll", "cancel", "abort", "hidden"] as const)("ignores gates on %s", (method) => {
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    const controller = new AbortController();
    const hold = holdTargetsIllegal(OBJECT, 1, method === "abort" ? controller.signal : undefined)!;
    hold.keepOpen();
    const ended = vi.fn();
    hold.whenEnded(ended);

    if (method === "endAll") endTargetsIllegalHolds();
    else if (method === "cancel") hold.cancel();
    else if (method === "abort") controller.abort();
    else {
      visibility.mockReturnValue("hidden");
      document.dispatchEvent(new Event("visibilitychange"));
    }

    expect(ended).toHaveBeenCalledExactlyOnceWith(method === "endAll" ? "left" : "cancelled");
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
    vi.advanceTimersByTime(1000);
    expect(ended).toHaveBeenCalledTimes(1);
  });

  it("ends every live hold as left", () => {
    const first = holdTargetsIllegal(10, 1)!;
    const second = holdTargetsIllegal(11, 1)!;
    const ends = [vi.fn(), vi.fn()];
    first.whenEnded(ends[0]);
    second.whenEnded(ends[1]);

    endTargetsIllegalHolds();

    expect(ends[0]).toHaveBeenCalledExactlyOnceWith("left");
    expect(ends[1]).toHaveBeenCalledExactlyOnceWith("left");
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
    expect(targetsIllegalHoldFor(10)).toBeUndefined();
    expect(targetsIllegalHoldFor(11)).toBeUndefined();
  });

  it("keeps two holds for one object and reports the newest live one", () => {
    const first = holdTargetsIllegal(OBJECT, 1)!;
    vi.advanceTimersByTime(100);
    const second = holdTargetsIllegal(OBJECT, 1)!;
    expect(getTargetsIllegalCuesSnapshot().map((cue) => cue.key)).toEqual([first.key, second.key]);
    expect(targetsIllegalHoldFor(OBJECT)).toBe(second);

    second.cancel();
    expect(targetsIllegalHoldFor(OBJECT)).toBe(first);
    expect(getTargetsIllegalCuesSnapshot().map((cue) => cue.key)).toEqual([first.key]);

    vi.advanceTimersByTime(350);
    expect(getTargetsIllegalCuesSnapshot()).toEqual([]);
    expect(targetsIllegalHoldFor(OBJECT)).toBeUndefined();
  });
});
