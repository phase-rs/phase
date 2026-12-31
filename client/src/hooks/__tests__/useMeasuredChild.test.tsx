import { act, cleanup, render, waitFor } from "@testing-library/react";
import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useMeasuredChild, type MeasuredBox } from "../useMeasuredChild.ts";

// jsdom lays nothing out: each child reports the size its data attributes name, and a stub
// ResizeObserver lets a test fire a resize by hand.
const resizeObservers = new Set<{ callback: () => void; target: Element | null }>();

class StubResizeObserver {
  entry: { callback: () => void; target: Element | null };
  constructor(callback: () => void) {
    this.entry = { callback, target: null };
    resizeObservers.add(this.entry);
  }
  observe(target: Element) {
    this.entry.target = target;
  }
  disconnect() {
    resizeObservers.delete(this.entry);
  }
  unobserve() {}
}

const original = Object.getOwnPropertyDescriptor(Element.prototype, "getBoundingClientRect");

beforeEach(() => {
  resizeObservers.clear();
  vi.stubGlobal("ResizeObserver", StubResizeObserver);
  Element.prototype.getBoundingClientRect = function sized(this: Element) {
    const w = Number(this.getAttribute("data-w") ?? 0);
    const h = Number(this.getAttribute("data-h") ?? 0);
    return { x: 0, y: 0, left: 0, top: 0, right: w, bottom: h, width: w, height: h, toJSON: () => ({}) } as DOMRect;
  };
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  if (original) Object.defineProperty(Element.prototype, "getBoundingClientRect", original);
});

function Probe({ onBox, seat, children }: { onBox: (box: MeasuredBox) => void; seat: number; children?: React.ReactNode }) {
  const [host, setHost] = useState<HTMLElement | null>(null);
  onBox(useMeasuredChild(host, seat));
  return <div ref={setHost} style={{ display: "contents" }}>{children}</div>;
}

describe("useMeasuredChild", () => {
  it("reads the first child's size on mount, rounded up, and 0 x 0 for an empty host", async () => {
    const boxes: MeasuredBox[] = [];
    const { rerender } = render(<Probe seat={1} onBox={(b) => boxes.push(b)}><div data-w="69.2" data-h="106.1" /></Probe>);
    expect(boxes.at(-1)).toEqual({ w: 70, h: 107 });
    rerender(<Probe seat={1} onBox={(b) => boxes.push(b)} />);
    await waitFor(() => expect(boxes.at(-1), "a child that goes away leaves nothing").toEqual({ w: 0, h: 0 }));
  });

  it("never reports one seat's size for another", () => {
    const seen: [number, number][] = [];
    const probe = (seat: number, w: number) => (
      <Probe seat={seat} onBox={(box) => seen.push([seat, box.w])}><div data-w={w} data-h="100" /></Probe>
    );
    const { rerender } = render(probe(1, 69));
    rerender(probe(2, 40));
    expect(seen.filter(([seat]) => seat === 2).map(([, w]) => w).filter((w) => w !== 0 && w !== 40)).toEqual([]);
    expect(seen.at(-1)).toEqual([2, 40]);
  });

  it("follows a resize of the child and a replacement of the child", async () => {
    const boxes: MeasuredBox[] = [];
    const { container, rerender } = render(<Probe seat={1} onBox={(b) => boxes.push(b)}><div data-testid="a" data-w="50" data-h="60" /></Probe>);
    expect(boxes.at(-1)).toEqual({ w: 50, h: 60 });
    expect(resizeObservers.size, "one observer for the current child").toBe(1);
    expect([...resizeObservers][0]!.target, "the observed element is the current first child").toBe(container.querySelector("[data-testid=a]"));
    container.querySelector("[data-testid=a]")!.setAttribute("data-w", "80");
    act(() => resizeObservers.forEach((entry) => entry.callback()));
    expect(boxes.at(-1)).toEqual({ w: 80, h: 60 });
    expect(resizeObservers.size, "a resize keeps the single observer").toBe(1);
    rerender(<Probe seat={1} onBox={(b) => boxes.push(b)}><section data-w="30" data-h="40" /></Probe>);
    await waitFor(() => expect(boxes.at(-1), "the replacement child is measured").toEqual({ w: 30, h: 40 }));
    expect([...resizeObservers][0]?.target, "the replacement child is the observed one").toBe(container.querySelector("section"));
    expect(resizeObservers.size, "the replaced child's observer is gone").toBe(1);
  });

  it("measures again when the key changes, so another seat's size is never kept", () => {
    const boxes: MeasuredBox[] = [];
    const { rerender } = render(<Probe seat={1} onBox={(b) => boxes.push(b)}><div data-w="50" data-h="60" /></Probe>);
    expect(boxes.at(-1)).toEqual({ w: 50, h: 60 });
    rerender(<Probe seat={2} onBox={(b) => boxes.push(b)}><div data-w="0" data-h="0" /></Probe>);
    expect(boxes.at(-1)).toEqual({ w: 0, h: 0 });
  });

  it("still reads the child where there is no ResizeObserver", () => {
    vi.stubGlobal("ResizeObserver", undefined);
    const boxes: MeasuredBox[] = [];
    render(<Probe seat={1} onBox={(b) => boxes.push(b)}><div data-w="50" data-h="60" /></Probe>);
    expect(boxes.at(-1)).toEqual({ w: 50, h: 60 });
  });
});
