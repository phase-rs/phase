import { act, cleanup, renderHook } from "@testing-library/react";
import { createRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useLaneGlide } from "../useLaneGlide.ts";

const observers: { callback: () => void; target: Element | null; disconnected: boolean }[] = [];

class StubResizeObserver {
  entry: { callback: () => void; target: Element | null; disconnected: boolean };
  constructor(callback: () => void) {
    this.entry = { callback, target: null, disconnected: false };
    observers.push(this.entry);
  }
  observe(target: Element) {
    this.entry.target = target;
  }
  disconnect() {
    this.entry.disconnected = true;
  }
  unobserve() {}
}

interface FakeAnimation {
  cancel: () => void;
  onfinish: (() => void) | null;
}

let rectLeft = 0;
let reducedMotion = false;
let animate = vi.fn();
let animations: FakeAnimation[] = [];

const originalRect = Object.getOwnPropertyDescriptor(Element.prototype, "getBoundingClientRect");
const originalAnimate = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "animate");
const originalWidth = Object.getOwnPropertyDescriptor(window, "innerWidth");
const originalHeight = Object.getOwnPropertyDescriptor(window, "innerHeight");

function setWindowSize(width: number, height: number) {
  Object.defineProperty(window, "innerWidth", { value: width, configurable: true });
  Object.defineProperty(window, "innerHeight", { value: height, configurable: true });
}

beforeEach(() => {
  observers.length = 0;
  rectLeft = 0;
  reducedMotion = false;
  animations = [];
  animate = vi.fn(() => {
    const animation: FakeAnimation = { cancel: vi.fn(), onfinish: null };
    animations.push(animation);
    return animation;
  });
  setWindowSize(1024, 768);
  vi.stubGlobal("ResizeObserver", StubResizeObserver);
  vi.stubGlobal("matchMedia", (query: string) => ({
    media: query,
    matches: query.includes("reduce") ? reducedMotion : false,
    addEventListener: () => {},
    removeEventListener: () => {},
  }));
  Element.prototype.getBoundingClientRect = () =>
    ({ x: rectLeft, y: 0, left: rectLeft, top: 0, right: rectLeft + 100, bottom: 100, width: 100, height: 100, toJSON: () => ({}) }) as DOMRect;
  Object.defineProperty(HTMLElement.prototype, "animate", { value: animate, configurable: true, writable: true });
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  if (originalRect) Object.defineProperty(Element.prototype, "getBoundingClientRect", originalRect);
  if (originalAnimate) Object.defineProperty(HTMLElement.prototype, "animate", originalAnimate);
  else Reflect.deleteProperty(HTMLElement.prototype, "animate");
  if (originalWidth) Object.defineProperty(window, "innerWidth", originalWidth);
  if (originalHeight) Object.defineProperty(window, "innerHeight", originalHeight);
});

function setup() {
  const root = createRef<HTMLDivElement>();
  const { unmount } = renderHook(() => useLaneGlide(root), {
    wrapper: ({ children }) => <div ref={root}>{children}</div>,
  });
  return { unmount };
}

function fire() {
  act(() => {
    observers[0]!.callback();
  });
}

describe("useLaneGlide", () => {
  it("glides a 45px lane change with a transform", () => {
    setup();
    rectLeft = 45;
    fire();
    expect(animate).toHaveBeenCalledTimes(1);
    expect(animate).toHaveBeenCalledWith(
      [{ transform: "translateX(-45px)" }, { transform: "translateX(0)" }],
      { duration: 200, easing: "ease-in-out" },
    );
  });

  it("plays nothing with reduced motion", () => {
    reducedMotion = true;
    setup();
    rectLeft = 45;
    fire();
    expect(animate).not.toHaveBeenCalled();
  });

  it("plays nothing when the window was resized", () => {
    setup();
    rectLeft = 45;
    setWindowSize(800, 768);
    fire();
    expect(animate).not.toHaveBeenCalled();
  });

  it("plays nothing when the left does not change", () => {
    setup();
    fire();
    expect(animate).not.toHaveBeenCalled();
  });

  it("cancels a running glide before the next one", () => {
    setup();
    rectLeft = 45;
    fire();
    expect(animations).toHaveLength(1);
    rectLeft = 0;
    fire();
    expect(animations[0]!.cancel).toHaveBeenCalledTimes(1);
    expect(animate).toHaveBeenCalledTimes(2);
  });

  it("disconnects and cancels a running glide on unmount", () => {
    const { unmount } = setup();
    rectLeft = 45;
    fire();
    expect(observers[0]!.disconnected).toBe(false);
    unmount();
    expect(observers[0]!.disconnected).toBe(true);
    expect(animations[0]!.cancel).toHaveBeenCalledTimes(1);
  });
});
