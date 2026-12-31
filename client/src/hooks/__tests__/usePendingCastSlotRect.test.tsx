import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { usePendingCastSlotRect } from "../usePendingCastSlotRect.ts";

const ID = 7;

function mountSlot(container: Element, attributes: Record<string, string>, rect: DOMRect): HTMLElement {
  const el = document.createElement("div");
  for (const [name, value] of Object.entries(attributes)) el.setAttribute(name, value);
  el.getBoundingClientRect = () => rect;
  container.appendChild(el);
  return el;
}

function mountPanelAndEntry(
  entryRect: DOMRect,
  container: Element = document.body,
): { panel: HTMLElement; entry: HTMLElement } {
  const panel = mountSlot(container, { "data-testid": "stack-panel" }, new DOMRect(100, 60, 300, 300));
  panel.style.overflow = "hidden";
  const scroller = mountSlot(panel, { "data-stack-pile-scroller": "" }, new DOMRect(100, 60, 300, 300));
  scroller.style.overflowY = "auto";
  const entry = mountSlot(scroller, { "data-stack-entry": String(ID) }, entryRect);
  return { panel, entry };
}

describe("usePendingCastSlotRect", () => {
  const frames = new Map<number, FrameRequestCallback>();
  let nextFrameId = 1;
  let rafCalls = 0;

  function flushFrames(count = 1) {
    for (let i = 0; i < count; i++) {
      const pending = Array.from(frames.entries());
      frames.clear();
      for (const [, callback] of pending) callback(performance.now());
    }
  }

  beforeEach(() => {
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
      rafCalls += 1;
      const id = nextFrameId;
      nextFrameId += 1;
      frames.set(id, callback);
      return id;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
      frames.delete(id);
    });
  });

  afterEach(() => {
    cleanup();
    frames.clear();
    rafCalls = 0;
    nextFrameId = 1;
    document.body.innerHTML = "";
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("stops polling after ten unchanged frames", () => {
    const { entry } = mountPanelAndEntry(new DOMRect(120, 80, 100, 140));
    const { result } = renderHook(() => usePendingCastSlotRect(ID));

    expect(result.current?.mode).toBe("in-slot");
    expect(result.current?.rect.left).toBe(120);
    expect(result.current?.rect.top).toBe(80);
    expect(result.current?.rect.width).toBe(100);
    expect(result.current?.rect.height).toBe(140);
    expect(result.current?.panel.left).toBe(100);
    expect(result.current?.panel.top).toBe(60);
    expect(result.current?.panel.width).toBe(300);
    expect(result.current?.panel.height).toBe(300);
    expect(frames.size).toBe(1);

    act(() => flushFrames(10));
    expect(frames.size).toBe(0);
    expect(rafCalls).toBe(10);
    const callsAtRest = rafCalls;

    act(() => flushFrames(10));
    expect(rafCalls).toBe(callsAtRest);
    expect(entry.isConnected).toBe(true);
  });

  it("moves into a stack entry added to the stack panel after mount", async () => {
    const panel = document.createElement("div");
    panel.setAttribute("data-testid", "stack-panel");
    panel.style.overflow = "hidden";
    panel.getBoundingClientRect = () => new DOMRect(100, 60, 300, 300);
    document.body.appendChild(panel);
    const { result } = renderHook(() => usePendingCastSlotRect(ID));

    act(() => flushFrames(10));
    expect(result.current?.mode).toBe("none");
    expect(frames.size).toBe(0);

    await act(async () => {
      mountSlot(panel, { "data-stack-entry": String(ID) }, new DOMRect(120, 80, 100, 140));
      // Let the MutationObserver deliver; its callback must only wake the poll.
      await Promise.resolve();
    });
    expect(result.current?.mode).toBe("none");
    expect(frames.size).toBe(1);

    act(() => flushFrames(1));
    expect(result.current?.mode).toBe("in-slot");
    expect(result.current?.rect.left).toBe(120);
    expect(result.current?.rect.top).toBe(80);
    expect(result.current?.rect.width).toBe(100);
    expect(result.current?.rect.height).toBe(140);
    expect(result.current?.panel.left).toBe(100);
    expect(result.current?.panel.top).toBe(60);
    expect(result.current?.panel.width).toBe(300);
    expect(result.current?.panel.height).toBe(300);
  });

  it("updates only past half a pixel on any edge", () => {
    let rect = new DOMRect(120, 80, 100, 140);
    const panel = document.createElement("div");
    panel.setAttribute("data-testid", "stack-panel");
    panel.style.overflow = "hidden";
    panel.getBoundingClientRect = () => new DOMRect(100, 60, 300, 300);
    document.body.appendChild(panel);
    mountSlot(panel, { "data-stack-entry": String(ID) }, rect);
    Object.defineProperty(panel, "getBoundingClientRect", { value: () => new DOMRect(100, 60, 300, 300) });
    const entry = panel.querySelector<HTMLElement>('[data-stack-entry="7"]')!;
    entry.getBoundingClientRect = () => rect;
    const { result } = renderHook(() => usePendingCastSlotRect(ID));
    act(() => flushFrames(10));
    expect(result.current?.rect.left).toBe(120);

    rect = new DOMRect(120.4, 80, 100, 140);
    act(() => {
      window.dispatchEvent(new Event("scroll"));
      flushFrames(1);
    });
    expect(result.current?.rect.left).toBe(120);

    rect = new DOMRect(120.6, 80, 100, 140);
    act(() => {
      window.dispatchEvent(new Event("scroll"));
      flushFrames(1);
    });
    expect(result.current?.rect.left).toBeCloseTo(120.6, 5);
  });

  it("wakes when a ResizeObserver callback fires for the stack panel", () => {
    const callbacks = new Map<Element, ResizeObserverCallback>();
    class FakeResizeObserver {
      constructor(readonly callback: ResizeObserverCallback) {}
      observe(element: Element) {
        callbacks.set(element, this.callback);
      }
      unobserve(element: Element) {
        if (callbacks.get(element) === this.callback) callbacks.delete(element);
      }
      disconnect() {
        for (const [element, callback] of callbacks) {
          if (callback === this.callback) callbacks.delete(element);
        }
      }
    }
    vi.stubGlobal("ResizeObserver", FakeResizeObserver as unknown as typeof ResizeObserver);
    const { panel } = mountPanelAndEntry(new DOMRect(120, 80, 100, 140));
    const { result } = renderHook(() => usePendingCastSlotRect(ID));
    act(() => flushFrames(10));
    expect(result.current?.mode).toBe("in-slot");
    expect(frames.size).toBe(0);
    expect(callbacks.has(panel)).toBe(true);
    expect(callbacks.has(panel.firstElementChild!)).toBe(true);

    act(() => {
      callbacks.get(panel)!([], {} as ResizeObserver);
    });
    expect(frames.size).toBe(1);
    act(() => flushFrames(1));
    expect(result.current?.mode).toBe("in-slot");
  });

  it("does not wake for a class change on an ancestor once the poll is at rest", async () => {
    const wrapper = document.createElement("div");
    document.body.appendChild(wrapper);
    mountPanelAndEntry(new DOMRect(120, 80, 100, 140), wrapper);
    const { result } = renderHook(() => usePendingCastSlotRect(ID));
    act(() => flushFrames(10));
    expect(result.current?.mode).toBe("in-slot");
    expect(frames.size).toBe(0);
    const callsAtRest = rafCalls;

    await act(async () => {
      wrapper.className = "cards-flying";
      await Promise.resolve();
    });
    expect(frames.size).toBe(0);
    expect(rafCalls).toBe(callsAtRest);
  });

  it("wakes when the panel host's style changes once the poll is at rest", async () => {
    const host = document.createElement("div");
    host.setAttribute("data-flex-zone", "stackPanel");
    document.body.appendChild(host);
    mountPanelAndEntry(new DOMRect(120, 80, 100, 140), host);
    const { result } = renderHook(() => usePendingCastSlotRect(ID));
    act(() => flushFrames(10));
    expect(result.current?.mode).toBe("in-slot");
    expect(frames.size).toBe(0);

    await act(async () => {
      host.style.top = "40px";
      await Promise.resolve();
    });
    expect(frames.size).toBe(1);
    act(() => flushFrames(1));
    expect(result.current?.mode).toBe("in-slot");
  });

  it("wakes when the hand lift container's style changes once the poll is at rest", async () => {
    const hand = document.createElement("div");
    hand.setAttribute("data-hand-lift", "");
    document.body.appendChild(hand);
    mountPanelAndEntry(new DOMRect(120, 80, 100, 140));
    const { result } = renderHook(() => usePendingCastSlotRect(ID));
    act(() => flushFrames(10));
    expect(result.current?.mode).toBe("in-slot");
    expect(frames.size).toBe(0);

    await act(async () => {
      hand.style.transform = "translateY(-50px)";
      await Promise.resolve();
    });
    expect(frames.size).toBe(1);
    act(() => flushFrames(1));
    expect(result.current?.mode).toBe("in-slot");
  });

  it("does not wake for a style change on an element outside the panel host", async () => {
    const host = document.createElement("div");
    host.setAttribute("data-flex-zone", "stackPanel");
    document.body.appendChild(host);
    mountPanelAndEntry(new DOMRect(120, 80, 100, 140), host);
    const unrelated = document.createElement("div");
    document.body.appendChild(unrelated);
    const { result } = renderHook(() => usePendingCastSlotRect(ID));
    act(() => flushFrames(10));
    expect(result.current?.mode).toBe("in-slot");
    expect(frames.size).toBe(0);
    const callsAtRest = rafCalls;

    await act(async () => {
      unrelated.style.left = "10px";
      await Promise.resolve();
    });
    expect(frames.size).toBe(0);
    expect(rafCalls).toBe(callsAtRest);
  });

  it("observes no body subtree when the stack panel is absent and wakes on a revision change", () => {
    const observe = vi.fn();
    class RecordingMutationObserver {
      observe = observe;
      disconnect = vi.fn();
      takeRecords = () => [];
    }
    vi.stubGlobal("MutationObserver", RecordingMutationObserver as unknown as typeof MutationObserver);
    const { result, rerender } = renderHook(
      ({ revision }) => usePendingCastSlotRect(ID, revision),
      { initialProps: { revision: 1 } },
    );
    act(() => flushFrames(10));
    expect(result.current?.mode).toBe("fallback");
    expect(frames.size).toBe(0);
    expect(observe).not.toHaveBeenCalled();

    rerender({ revision: 2 });
    expect(frames.size).toBe(1);
    act(() => flushFrames(1));
    expect(result.current?.mode).toBe("fallback");
  });

  it("unmounting cancels the pending frame, disconnects observers and removes listeners", () => {
    const resizeObservers: FakeResizeObserver[] = [];
    class FakeResizeObserver {
      observe = vi.fn();
      unobserve = vi.fn();
      disconnect = vi.fn();
      constructor() {
        resizeObservers.push(this);
      }
    }
    vi.stubGlobal("ResizeObserver", FakeResizeObserver as unknown as typeof ResizeObserver);
    const mutationDisconnect = vi.spyOn(MutationObserver.prototype, "disconnect");
    const removeListener = vi.spyOn(window, "removeEventListener");
    const host = document.createElement("div");
    host.setAttribute("data-flex-zone", "stackPanel");
    document.body.appendChild(host);
    mountPanelAndEntry(new DOMRect(120, 80, 100, 140), host);
    const { unmount } = renderHook(() => usePendingCastSlotRect(ID));
    expect(frames.size).toBe(1);
    const mutationDisconnectsAtMount = mutationDisconnect.mock.calls.length;
    // The size observers are re-synced (disconnect, then observe) on the first read.
    const resizeDisconnectsAtMount = resizeObservers.map((observer) => observer.disconnect.mock.calls.length);

    unmount();
    expect(frames.size).toBe(0);
    expect(mutationDisconnect.mock.calls.length - mutationDisconnectsAtMount).toBe(2);
    expect(resizeObservers.length).toBeGreaterThan(0);
    expect(resizeObservers.map((observer, index) => observer.disconnect.mock.calls.length - resizeDisconnectsAtMount[index]))
      .toEqual(resizeObservers.map(() => 1));
    expect(removeListener).toHaveBeenCalledWith("resize", expect.any(Function));
    expect(removeListener).toHaveBeenCalledWith("scroll", expect.any(Function), true);
  });
});
