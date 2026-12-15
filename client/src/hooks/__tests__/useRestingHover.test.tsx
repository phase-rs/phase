import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { useRestingHover } from "../useRestingHover.ts";

afterEach(() => {
  vi.useRealTimers();
  cleanup();
});

function Probe({ onRest }: { onRest: () => void }) {
  const { handlers } = useRestingHover(onRest);
  return <div data-testid="probe" {...handlers} />;
}

function setup() {
  vi.useFakeTimers();
  const onRest = vi.fn();
  const probe = render(<Probe onRest={onRest} />).getByTestId("probe");
  const wait = () => act(() => vi.advanceTimersByTime(200));
  return { onRest, probe, wait };
}

describe("useRestingHover", () => {
  it("rests once a pointer stops on the element", () => {
    const { onRest, probe, wait } = setup();
    fireEvent.pointerEnter(probe, { pointerType: "mouse", buttons: 0 });
    expect(onRest).not.toHaveBeenCalled();
    wait();
    expect(onRest).toHaveBeenCalledTimes(1);
  });

  it("ignores a pointer that leaves at once, and one that presses", () => {
    const { onRest, probe, wait } = setup();
    fireEvent.pointerEnter(probe, { pointerType: "mouse", buttons: 0 });
    fireEvent.pointerLeave(probe, { pointerType: "mouse" });
    wait();
    fireEvent.pointerEnter(probe, { pointerType: "pen", buttons: 0 });
    fireEvent.pointerDown(probe, { pointerType: "pen", buttons: 1 });
    wait();
    expect(onRest).not.toHaveBeenCalled();
  });

  it("leaves touch alone", () => {
    const { onRest, probe, wait } = setup();
    fireEvent.pointerEnter(probe, { pointerType: "touch" });
    wait();
    expect(onRest).not.toHaveBeenCalled();
  });

  it("drops its window listener when a touch leaves a card the mouse is holding", () => {
    vi.useFakeTimers();
    const added = vi.spyOn(window, "addEventListener");
    const removed = vi.spyOn(window, "removeEventListener");
    const moves = (spy: typeof added) => spy.mock.calls.filter(([type]) => type === "pointermove").length;
    const corner_ = { release: vi.fn(), back: vi.fn() };
    const Held = () => <div data-testid="held" {...useRestingHover(() => {}, corner_).handlers} />;
    const held = render(<Held />).getByTestId("held");
    held.getBoundingClientRect = () => new DOMRect(0, 0, 100, 140);
    const corner = { clientX: 4, clientY: 136 };
    fireEvent.pointerEnter(held, { pointerType: "mouse", buttons: 0 });
    act(() => vi.advanceTimersByTime(200));
    fireEvent.pointerLeave(held, { pointerType: "mouse", relatedTarget: document.body, ...corner });
    expect(moves(added)).toBe(1);
    fireEvent.pointerLeave(held, { pointerType: "touch", ...corner });
    fireEvent.pointerMove(window, { pointerType: "mouse", clientX: 400, clientY: 400 });
    expect(moves(removed)).toBe(moves(added));
    added.mockRestore();
    removed.mockRestore();
  });

  it("measures once, and lets go of a pen lifted out of range over the bare corner", () => {
    vi.useFakeTimers();
    const onRest = vi.fn();
    const hand = { release: vi.fn(), back: vi.fn() };
    const Held = () => {
      const { resting, handlers } = useRestingHover(onRest, hand);
      return <div data-testid="held" data-resting={resting} {...handlers} />;
    };
    const held = render(<Held />).getByTestId("held");
    held.getBoundingClientRect = () => new DOMRect(0, 0, 100, 140);
    const rest = () => {
      fireEvent.pointerEnter(held, { pointerType: "pen", buttons: 0 });
      act(() => vi.advanceTimersByTime(200));
    };
    const toCorner = (relatedTarget: Element | null = document.body) =>
      fireEvent.pointerLeave(held, { pointerType: "pen", clientX: 4, clientY: 136, relatedTarget });
    rest();
    toCorner();
    rest();
    expect(hand.back).toHaveBeenCalledTimes(1);
    expect(onRest).toHaveBeenCalledTimes(1);
    toCorner();
    fireEvent.pointerOut(document.body, { pointerType: "pen", relatedTarget: null });
    expect(hand.release).toHaveBeenCalledTimes(1);
    expect(held.dataset.resting).toBe("false");
    // Lifted away straight from the face, over the corner band: no hold at all.
    rest();
    toCorner(null);
    expect(held.dataset.resting).toBe("false");
  });
});
