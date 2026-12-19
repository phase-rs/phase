import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useArrowBounds } from "../useArrowBounds.ts";

const widthDescriptor = Object.getOwnPropertyDescriptor(window, "innerWidth");
const heightDescriptor = Object.getOwnPropertyDescriptor(window, "innerHeight");

function setViewport(width: number, height: number) {
  Object.defineProperty(window, "innerWidth", { configurable: true, value: width });
  Object.defineProperty(window, "innerHeight", { configurable: true, value: height });
}

function mountBoard(left: number, top: number, width: number, height: number): HTMLElement {
  const board = document.createElement("div");
  board.setAttribute("data-game-board-column", "");
  board.getBoundingClientRect = () => new DOMRect(left, top, width, height);
  document.body.append(board);
  return board;
}

const observed = new Set<Element>();
const unobserved: Element[] = [];

class FakeResizeObserver {
  observe(target: Element) {
    observed.add(target);
  }

  unobserve(target: Element) {
    observed.delete(target);
    unobserved.push(target);
  }

  disconnect() {
    observed.clear();
  }
}

beforeEach(() => {
  observed.clear();
  unobserved.length = 0;
  setViewport(1280, 720);
  vi.stubGlobal("ResizeObserver", FakeResizeObserver);
});

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  if (widthDescriptor) Object.defineProperty(window, "innerWidth", widthDescriptor);
  else Reflect.deleteProperty(window, "innerWidth");
  if (heightDescriptor) Object.defineProperty(window, "innerHeight", heightDescriptor);
  else Reflect.deleteProperty(window, "innerHeight");
});

describe("useArrowBounds", () => {
  it("returns the viewport when no board is mounted", () => {
    const { result } = renderHook(() => useArrowBounds(true));

    expect(result.current).toEqual({ left: 0, top: 0, width: 1280, height: 720 });
  });

  it("picks up a board mounted later on the next viewport-size tick and observes it", () => {
    const { result } = renderHook(() => useArrowBounds(true));
    expect(result.current).toEqual({ left: 0, top: 0, width: 1280, height: 720 });

    const board = mountBoard(100, 50, 800, 600);
    act(() => {
      window.dispatchEvent(new Event("resize"));
    });

    expect(result.current).toEqual({ left: 100, top: 50, width: 800, height: 600 });
    expect(observed.has(board)).toBe(true);
  });

  it("clips the board rect to the viewport", () => {
    mountBoard(-40, 30, 1400, 900);
    const { result } = renderHook(() => useArrowBounds(true));

    expect(result.current).toEqual({ left: 0, top: 30, width: 1280, height: 690 });
  });

  it("moves observation from a replaced board to the new one", () => {
    const first = mountBoard(0, 0, 1000, 600);
    const { result } = renderHook(() => useArrowBounds(true));
    expect(result.current).toEqual({ left: 0, top: 0, width: 1000, height: 600 });
    expect(observed.has(first)).toBe(true);

    first.remove();
    const second = mountBoard(50, 20, 700, 500);
    act(() => {
      window.dispatchEvent(new Event("resize"));
    });

    expect(result.current).toEqual({ left: 50, top: 20, width: 700, height: 500 });
    expect(observed.has(second)).toBe(true);
    expect(observed.has(first)).toBe(false);
    expect(unobserved).toContain(first);
  });
});
