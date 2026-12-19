import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { type GameLayout, watchGameLayout } from "../gameLayout";

let width = 1500;
const observers: FakeResizeObserver[] = [];

class FakeResizeObserver {
  targets: Element[] = [];
  constructor(readonly callback: () => void) { observers.push(this); }
  observe(target: Element) { this.targets.push(target); }
  disconnect() { this.targets = []; }
}

function board(): HTMLElement {
  const element = document.createElement("div");
  vi.spyOn(element, "getBoundingClientRect").mockImplementation(() => ({
    left: 0, right: width, width, top: 0, bottom: 800, height: 800, x: 0, y: 0, toJSON: () => ({}),
  }) as DOMRect);
  return element;
}

const live = () => observers.filter((observer) => observer.targets.length);

beforeEach(() => {
  width = 1500;
  observers.length = 0;
  vi.stubGlobal("ResizeObserver", FakeResizeObserver);
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("watchGameLayout", () => {
  it("gives every reader the layout at once, from one set of observers per board", () => {
    const column = board();
    const add = vi.spyOn(window, "addEventListener");
    const first = vi.fn<(layout: GameLayout) => void>();
    const second = vi.fn<(layout: GameLayout) => void>();
    const stopFirst = watchGameLayout(column, first);
    const stopSecond = watchGameLayout(column, second);
    expect(first).toHaveBeenCalledTimes(1);
    expect(second).toHaveBeenCalledTimes(1);
    expect(second.mock.calls[0][0].boardColumn).toMatchObject({ left: 0, right: 1500, width: 1500 });
    expect(live()).toHaveLength(1);
    expect(live()[0].targets).toEqual([column]);
    expect(add.mock.calls.filter(([type]) => type === "resize")).toHaveLength(1);

    width = 1180;
    live()[0].callback();
    expect(first).toHaveBeenLastCalledWith(expect.objectContaining({ boardColumn: expect.objectContaining({ right: 1180 }) }));
    expect(second).toHaveBeenCalledTimes(2);

    stopFirst();
    expect(live()).toHaveLength(1);
    stopSecond();
    expect(live()).toHaveLength(0);
  });

  it("does not tell a reader that another unsubscribed while being told", () => {
    const column = board();
    let stopSecond = () => {};
    // The first reader, told of a change, unsubscribes the second before its turn.
    const stopFirst = watchGameLayout(column, (layout) => {
      if (layout.boardColumn?.right === 1180) stopSecond();
    });
    const second = vi.fn();
    stopSecond = watchGameLayout(column, second);
    expect(second).toHaveBeenCalledTimes(1);
    width = 1180;
    live()[0].callback();
    expect(second).toHaveBeenCalledTimes(1);
    stopFirst();
  });

  it("measures afresh for a reader that joins after the column moved without resizing", () => {
    const column = board();
    const stopFirst = watchGameLayout(column, vi.fn());
    width = 1300;
    const next = vi.fn<(layout: GameLayout) => void>();
    const stop = watchGameLayout(column, next);
    expect(next.mock.calls[0][0].boardColumn).toMatchObject({ right: 1300 });
    stop();
    stopFirst();
  });

  it("tells no one when a resize leaves the layout as it was", () => {
    const listener = vi.fn();
    const stop = watchGameLayout(board(), listener);
    live()[0].callback();
    window.dispatchEvent(new Event("resize"));
    expect(listener).toHaveBeenCalledTimes(1);
    stop();
  });

  it("reports no board column before it is laid out, then its box", () => {
    width = 0;
    const listener = vi.fn<(layout: GameLayout) => void>();
    const stop = watchGameLayout(board(), listener);
    expect(listener.mock.calls[0][0].boardColumn).toBeNull();
    width = 1500;
    live()[0].callback();
    expect(listener.mock.calls[1][0].boardColumn).toMatchObject({ left: 0, right: 1500 });
    stop();
  });

  it("stops listening to the window once the last reader leaves, and starts afresh for the next", () => {
    const column = board();
    const remove = vi.spyOn(window, "removeEventListener");
    const listener = vi.fn();
    watchGameLayout(column, listener)();
    expect(remove.mock.calls.filter(([type]) => type === "resize")).toHaveLength(1);
    expect(live()).toHaveLength(0);
    const measured = vi.mocked(column.getBoundingClientRect);
    measured.mockClear();
    width = 900;
    window.dispatchEvent(new Event("resize"));
    expect(measured).not.toHaveBeenCalled();
    expect(listener).toHaveBeenCalledTimes(1);
    const next = vi.fn<(layout: GameLayout) => void>();
    const stop = watchGameLayout(column, next);
    expect(next.mock.calls[0][0].boardColumn).toMatchObject({ right: 900 });
    stop();
  });
});
