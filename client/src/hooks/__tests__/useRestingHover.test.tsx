import { act, cleanup, createEvent, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { afterReorderFlight, forgetReorderFlights, landReorder, startReorderFlight, useRestingHover } from "../useRestingHover.ts";

// The test DOM's hit test always finds nothing. Without one the hook takes the card to be there;
// `hitTestAt` gives a test its own.
beforeEach(() => {
  Object.defineProperty(document, "elementFromPoint", { configurable: true, value: undefined });
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  cleanup();
  forgetReorderFlights();
  // Remove the own property so `document` falls back to the environment's prototype.
  Reflect.deleteProperty(document, "elementFromPoint");
});

function Probe({ onRest }: { onRest: () => void }) {
  const { resting, handlers } = useRestingHover(onRest);
  return <div data-testid="probe" data-resting={resting} {...handlers} />;
}

function setup() {
  vi.useFakeTimers();
  const onRest = vi.fn();
  const probe = render(<Probe onRest={onRest} />).getByTestId("probe");
  const wait = () => act(() => vi.advanceTimersByTime(200));
  return { onRest, probe, wait };
}

describe("useRestingHover", () => {
  function sample(probe: HTMLElement, type: "pointerMove", x: number, time: number) {
    const event = createEvent[type](probe, { pointerType: "mouse", buttons: 0, clientX: x, clientY: 0 });
    Object.defineProperty(event, "timeStamp", { value: time });
    fireEvent(probe, event);
  }

  /** The test DOM has no layout: the hit test finds the card only near its own place. */
  function hitTestAt(probe: HTMLElement, x: number, y: number) {
    Object.defineProperty(document, "elementFromPoint", {
      configurable: true,
      value: (atX: number, atY: number) => (Math.hypot(atX - x, atY - y) <= 20 ? probe : document.body),
    });
  }

  it("rests on the second sample of an ordinary approach, without waiting for a stop", () => {
    const { onRest, probe } = setup();
    sample(probe, "pointerMove", 0, 100);
    expect(onRest).not.toHaveBeenCalled();
    sample(probe, "pointerMove", 16, 108); // 2px/ms
    expect(onRest).toHaveBeenCalledTimes(1);
  });

  it("waits for a flick to stop", () => {
    const { onRest, probe, wait } = setup();
    sample(probe, "pointerMove", 0, 100);
    sample(probe, "pointerMove", 40, 108); // 5px/ms: passing through
    expect(onRest).not.toHaveBeenCalled();
    wait();
    expect(onRest).toHaveBeenCalledTimes(1);
  });

  it("rests once a pointer stops on the element", () => {
    const { onRest, probe, wait } = setup();
    fireEvent.pointerEnter(probe, { pointerType: "mouse", buttons: 0 });
    expect(onRest).not.toHaveBeenCalled();
    wait();
    expect(onRest).toHaveBeenCalledTimes(1);
  });

  it("waits while a reordered card flies to its place, and rests on what is under the pointer then", () => {
    const { onRest, probe, wait } = setup();
    startReorderFlight("flight");
    // One that only passes under the pointer never rests.
    fireEvent.pointerEnter(probe, { pointerType: "mouse", buttons: 0 });
    wait();
    fireEvent.pointerLeave(probe, { pointerType: "mouse" });
    act(() => landReorder("flight"));
    wait();
    expect(onRest).not.toHaveBeenCalled();

    startReorderFlight("flight");
    fireEvent.pointerEnter(probe, { pointerType: "mouse", buttons: 0 });
    wait();
    expect(onRest).not.toHaveBeenCalled();
    act(() => landReorder("flight"));
    wait();
    expect(onRest).toHaveBeenCalledTimes(1);
  });

  it("does not rest on a card the pointer left during a flight", () => {
    const { onRest, probe, wait } = setup();
    hitTestAt(probe, 254, 444);
    const mouse = { pointerId: 1, pointerType: "mouse", buttons: 0 };
    const added = vi.spyOn(window, "addEventListener");
    const removed = vi.spyOn(window, "removeEventListener");
    startReorderFlight("flight");
    fireEvent.pointerEnter(probe, { ...mouse, clientX: 254, clientY: 444 });
    wait();
    fireEvent.pointerMove(document.body, { ...mouse, clientX: 600, clientY: 8 });
    act(() => landReorder("flight"));
    wait();
    expect(onRest).not.toHaveBeenCalled();
    const listeners = added.mock.calls.filter(([type, , capture]) =>
      capture === true && ["pointermove", "pointerout", "pointercancel"].includes(type));
    expect(listeners.length).toBeGreaterThan(0);
    for (const args of listeners) expect(removed).toHaveBeenCalledWith(...args);
  });

  it("does not rest on a card the pointer left before the rest was due", () => {
    const { onRest, probe, wait } = setup();
    hitTestAt(probe, 254, 444);
    const mouse = { pointerId: 1, pointerType: "mouse", buttons: 0 };
    startReorderFlight("flight");
    fireEvent.pointerEnter(probe, { ...mouse, clientX: 254, clientY: 444 });
    // At once, within the time a first sample waits.
    fireEvent.pointerMove(document.body, { ...mouse, clientX: 600, clientY: 8 });
    wait();
    act(() => landReorder("flight"));
    wait();
    expect(onRest).not.toHaveBeenCalled();
  });

  it("rests again for another pointer once the first is known to be gone", () => {
    const { onRest, probe, wait } = setup();
    hitTestAt(probe, 254, 444);
    startReorderFlight("flight");
    fireEvent.pointerEnter(probe, { pointerId: 7, pointerType: "pen", buttons: 0, clientX: 254, clientY: 444 });
    wait();
    fireEvent.pointerMove(document.body, { pointerId: 7, pointerType: "pen", clientX: 600, clientY: 8 });
    act(() => landReorder("flight"));
    wait();
    expect(onRest).not.toHaveBeenCalled();
    fireEvent.pointerEnter(probe, { pointerId: 1, pointerType: "mouse", buttons: 0, clientX: 262, clientY: 450 });
    wait();
    expect(onRest).toHaveBeenCalledTimes(1);
  });

  it.each(["pointercancel", "pointerout"] as const)(
    "does not rest after the owner's %s during a flight, though the pointer stays over the card",
    (type) => {
      const { onRest, probe, wait } = setup();
      hitTestAt(probe, 254, 444);
      const mouse = { pointerId: 1, pointerType: "mouse", buttons: 0 };
      startReorderFlight("flight");
      fireEvent.pointerEnter(probe, { ...mouse, clientX: 254, clientY: 444 });
      wait();
      const gone = { ...mouse, clientX: 254, clientY: 444, relatedTarget: null };
      if (type === "pointercancel") fireEvent.pointerCancel(document.body, gone);
      else fireEvent.pointerOut(document.body, gone);
      act(() => landReorder("flight"));
      wait();
      expect(onRest).not.toHaveBeenCalled();
      expect(probe.dataset.resting).toBe("false");
      fireEvent.pointerEnter(probe, { pointerId: 2, pointerType: "pen", buttons: 0, clientX: 254, clientY: 444 });
      wait();
      expect(onRest).toHaveBeenCalledTimes(1);
      expect(probe.dataset.resting).toBe("true");
    },
  );

  it("keeps a hover waiting for a flight when a pointerout has a destination", () => {
    const { onRest, probe, wait } = setup();
    hitTestAt(probe, 254, 444);
    const mouse = { pointerId: 1, pointerType: "mouse", buttons: 0 };
    startReorderFlight("flight");
    fireEvent.pointerEnter(probe, { ...mouse, clientX: 254, clientY: 444 });
    wait();
    fireEvent.pointerOut(document.body, { ...mouse, relatedTarget: probe, clientX: 254, clientY: 444 });
    act(() => landReorder("flight"));
    wait();
    expect(onRest).toHaveBeenCalledTimes(1);
  });

  it("leaves a hover waiting for a flight alone when another pointer cancels, leaves or moves", () => {
    const { onRest, probe, wait } = setup();
    hitTestAt(probe, 254, 444);
    const mouse = { pointerId: 1, pointerType: "mouse", buttons: 0 };
    const other = { pointerId: 2, pointerType: "pen", buttons: 0 };
    startReorderFlight("flight");
    fireEvent.pointerEnter(probe, { ...mouse, clientX: 254, clientY: 444 });
    wait();
    fireEvent.pointerCancel(document.body, { ...other, clientX: 600, clientY: 8 });
    fireEvent.pointerOut(document.body, { ...other, relatedTarget: null, clientX: 600, clientY: 8 });
    fireEvent.pointerMove(document.body, { ...other, clientX: 600, clientY: 8 });
    fireEvent.pointerMove(probe, { ...other, clientX: 600, clientY: 8 });
    act(() => landReorder("flight"));
    wait();
    expect(onRest).toHaveBeenCalledTimes(1);
    expect(onRest).toHaveBeenCalledWith(probe, { x: 254, y: 444 });
  });

  it("drops a hover waiting for a flight when its own pointer presses", () => {
    const { onRest, probe, wait } = setup();
    hitTestAt(probe, 254, 444);
    const mouse = { pointerId: 1, pointerType: "mouse", buttons: 0 };
    startReorderFlight("flight");
    fireEvent.pointerEnter(probe, { ...mouse, clientX: 254, clientY: 444 });
    wait();
    fireEvent.pointerDown(probe, { ...mouse, buttons: 1, clientX: 254, clientY: 444 });
    act(() => landReorder("flight"));
    wait();
    expect(onRest).not.toHaveBeenCalled();
  });

  it("leaves a hover waiting for a flight alone when another pointer presses", () => {
    const { onRest, probe, wait } = setup();
    hitTestAt(probe, 254, 444);
    const mouse = { pointerId: 1, pointerType: "mouse", buttons: 0 };
    startReorderFlight("flight");
    fireEvent.pointerEnter(probe, { ...mouse, clientX: 254, clientY: 444 });
    wait();
    fireEvent.pointerDown(probe, { pointerId: 2, pointerType: "pen", buttons: 1, clientX: 600, clientY: 8 });
    act(() => landReorder("flight"));
    wait();
    expect(onRest).toHaveBeenCalledTimes(1);
  });

  it("drops a hover waiting for a flight when its pointer moves with a button held", () => {
    const { onRest, probe, wait } = setup();
    hitTestAt(probe, 254, 444);
    const mouse = { pointerId: 1, pointerType: "mouse", buttons: 0 };
    startReorderFlight("flight");
    fireEvent.pointerEnter(probe, { ...mouse, clientX: 254, clientY: 444 });
    wait();
    fireEvent.pointerMove(probe, { ...mouse, buttons: 1, clientX: 254, clientY: 444 });
    act(() => landReorder("flight"));
    wait();
    expect(onRest).not.toHaveBeenCalled();
  });

  it("removes the listeners of a hover waiting for a flight when unmounted", () => {
    vi.useFakeTimers();
    const onRest = vi.fn();
    const view = render(<Probe onRest={onRest} />);
    const probe = view.getByTestId("probe");
    hitTestAt(probe, 254, 444);
    const mouse = { pointerId: 1, pointerType: "mouse", buttons: 0 };
    const added = vi.spyOn(window, "addEventListener");
    const removed = vi.spyOn(window, "removeEventListener");
    startReorderFlight("flight");
    fireEvent.pointerEnter(probe, { ...mouse, clientX: 254, clientY: 444 });
    act(() => vi.advanceTimersByTime(200));
    const listeners = added.mock.calls.filter(([type, , capture]) =>
      capture === true && ["pointermove", "pointerout", "pointercancel"].includes(type));
    expect(listeners).toHaveLength(3);
    act(() => view.unmount());
    for (const args of listeners) expect(removed).toHaveBeenCalledWith(...args);
    act(() => landReorder("flight"));
    act(() => vi.advanceTimersByTime(200));
    expect(onRest).not.toHaveBeenCalled();
  });

  it("removes the listeners of a hover waiting for a flight when its rest is cancelled", () => {
    vi.useFakeTimers();
    const onRest = vi.fn();
    let cancel = () => {};
    const Cancelable = () => {
      const { resting, handlers, cancelRest } = useRestingHover(onRest);
      cancel = cancelRest;
      return <div data-testid="probe" data-resting={resting} {...handlers} />;
    };
    const probe = render(<Cancelable />).getByTestId("probe");
    hitTestAt(probe, 254, 444);
    const mouse = { pointerId: 1, pointerType: "mouse", buttons: 0 };
    const added = vi.spyOn(window, "addEventListener");
    const removed = vi.spyOn(window, "removeEventListener");
    startReorderFlight("flight");
    fireEvent.pointerEnter(probe, { ...mouse, clientX: 254, clientY: 444 });
    act(() => vi.advanceTimersByTime(200));
    const listeners = added.mock.calls.filter(([type, , capture]) =>
      capture === true && ["pointermove", "pointerout", "pointercancel"].includes(type));
    expect(listeners).toHaveLength(3);
    act(() => cancel());
    for (const args of listeners) expect(removed).toHaveBeenCalledWith(...args);
    act(() => landReorder("flight"));
    act(() => vi.advanceTimersByTime(200));
    expect(onRest).not.toHaveBeenCalled();
    fireEvent.pointerEnter(probe, { pointerId: 2, pointerType: "pen", buttons: 0, clientX: 254, clientY: 444 });
    act(() => vi.advanceTimersByTime(200));
    expect(onRest).toHaveBeenCalledTimes(1);
  });

  it("follows the pointer again for a later flight after a hover has come to rest", () => {
    const { onRest, probe, wait } = setup();
    hitTestAt(probe, 254, 444);
    const mouse = { pointerId: 1, pointerType: "mouse", buttons: 0 };
    fireEvent.pointerEnter(probe, { ...mouse, clientX: 254, clientY: 444 });
    wait();
    expect(onRest).toHaveBeenCalledTimes(1);
    fireEvent.pointerLeave(probe, { ...mouse, relatedTarget: document.body, clientX: 600, clientY: 8 });
    startReorderFlight("flight");
    fireEvent.pointerEnter(probe, { ...mouse, clientX: 254, clientY: 444 });
    wait();
    fireEvent.pointerMove(document.body, { ...mouse, clientX: 600, clientY: 8 });
    act(() => landReorder("flight"));
    wait();
    expect(onRest).toHaveBeenCalledTimes(1);
  });

  it("stops following the pointer once the card is at rest", () => {
    const { onRest, probe, wait } = setup();
    const added = vi.spyOn(window, "addEventListener");
    const removed = vi.spyOn(window, "removeEventListener");
    const captures = () => added.mock.calls.filter(([type, , capture]) =>
      capture === true && ["pointermove", "pointerout", "pointercancel"].includes(type));
    sample(probe, "pointerMove", 0, 100);
    sample(probe, "pointerMove", 16, 108);
    expect(onRest).toHaveBeenCalledTimes(1);
    expect(captures()).toHaveLength(3);
    for (const args of captures()) expect(removed).toHaveBeenCalledWith(...args);
    sample(probe, "pointerMove", 18, 116);
    expect(captures()).toHaveLength(3);
    wait();
    expect(onRest).toHaveBeenCalledTimes(1);
    expect(probe.dataset.resting).toBe("true");
  });

  it.each(["a press", "a move with a button held", "a leave"] as const)(
    "releases the listeners of a hover waiting for a flight on %s",
    (how) => {
      const { probe, wait } = setup();
      hitTestAt(probe, 254, 444);
      const mouse = { pointerId: 1, pointerType: "mouse", buttons: 0, clientX: 254, clientY: 444 };
      const added = vi.spyOn(window, "addEventListener");
      const removed = vi.spyOn(window, "removeEventListener");
      startReorderFlight("flight");
      fireEvent.pointerEnter(probe, mouse);
      wait();
      const listeners = added.mock.calls.filter(([type, , capture]) =>
        capture === true && ["pointermove", "pointerout", "pointercancel"].includes(type));
      expect(listeners).toHaveLength(3);
      if (how === "a press") fireEvent.pointerDown(probe, { ...mouse, buttons: 1 });
      else if (how === "a leave") fireEvent.pointerLeave(probe, { ...mouse, relatedTarget: document.body });
      else fireEvent.pointerMove(probe, { ...mouse, buttons: 1 });
      for (const args of listeners) expect(removed).toHaveBeenCalledWith(...args);
      act(() => landReorder("flight"));
      wait();
    },
  );

  it.each(["unmounted", "its rest is cancelled"] as const)("releases a held corner's listeners when %s", (how) => {
    vi.useFakeTimers();
    let cancel = () => {};
    const Held = () => {
      const { resting, handlers, cancelRest } = useRestingHover(() => {}, { release: vi.fn(), back: vi.fn() });
      cancel = cancelRest;
      return <div data-testid="held" data-resting={resting} {...handlers} />;
    };
    const view = render(<Held />);
    const held = view.getByTestId("held");
    held.getBoundingClientRect = () => new DOMRect(0, 0, 100, 140);
    const mouse = { pointerType: "mouse", pointerId: 7, buttons: 0 };
    fireEvent.pointerEnter(held, mouse);
    act(() => vi.advanceTimersByTime(200));
    const added = vi.spyOn(window, "addEventListener");
    const removed = vi.spyOn(window, "removeEventListener");
    fireEvent.pointerLeave(held, { ...mouse, relatedTarget: document.body, clientX: 4, clientY: 136 });
    const listeners = added.mock.calls.filter(([type, , capture]) =>
      capture === true && ["pointermove", "pointerout", "pointercancel"].includes(type));
    expect(listeners).toHaveLength(3);
    act(() => (how === "unmounted" ? view.unmount() : cancel()));
    for (const args of listeners) expect(removed).toHaveBeenCalledWith(...args);
  });

  it.each([["another element", () => document.body], ["nothing, outside the window", () => null]])(
    "does not rest when the card has moved away and the pointer is over %s",
    (_name, under) => {
      const { onRest, probe, wait } = setup();
      hitTestAt(probe, 254, 444);
      fireEvent.pointerEnter(probe, { pointerId: 1, pointerType: "mouse", buttons: 0, clientX: 254, clientY: 444 });
      // No reorder, no leave: the card just moved before the rest was due.
      Object.defineProperty(document, "elementFromPoint", { configurable: true, value: under });
      wait();
      expect(onRest).not.toHaveBeenCalled();
      expect(probe.dataset.resting).toBe("false");
    },
  );

  it("keeps one set of listeners while the same pointer is pending", () => {
    const { probe } = setup();
    const added = vi.spyOn(window, "addEventListener");
    sample(probe, "pointerMove", 0, 100);
    sample(probe, "pointerMove", 40, 108);
    sample(probe, "pointerMove", 80, 116);
    expect(added.mock.calls.filter(([type, , capture]) => type === "pointermove" && capture === true)).toHaveLength(1);
  });

  it("does not rest when the pointer's leave arrives during the flight", () => {
    const { onRest, probe, wait } = setup();
    hitTestAt(probe, 254, 444);
    const mouse = { pointerId: 1, pointerType: "mouse", buttons: 0 };
    startReorderFlight("flight");
    fireEvent.pointerEnter(probe, { ...mouse, clientX: 254, clientY: 444 });
    wait();
    fireEvent.pointerMove(document.body, { ...mouse, clientX: 600, clientY: 8 });
    fireEvent.pointerLeave(probe, { ...mouse, relatedTarget: document.body, clientX: 600, clientY: 8 });
    act(() => landReorder("flight"));
    wait();
    expect(onRest).not.toHaveBeenCalled();
  });

  it("lets a late leave drop the rest after the flight has landed", () => {
    const { onRest, probe, wait } = setup();
    hitTestAt(probe, 254, 444);
    const mouse = { pointerId: 1, pointerType: "mouse", buttons: 0 };
    startReorderFlight("flight");
    fireEvent.pointerEnter(probe, { ...mouse, clientX: 254, clientY: 444 });
    wait();
    act(() => landReorder("flight"));
    wait();
    expect(onRest).toHaveBeenCalledTimes(1);
    expect(probe.dataset.resting).toBe("true");
    fireEvent.pointerLeave(probe, { ...mouse, relatedTarget: document.body });
    expect(probe.dataset.resting).toBe("false");
  });

  it("leaves touch alone during a flight", () => {
    const { onRest, probe, wait } = setup();
    hitTestAt(probe, 254, 444);
    startReorderFlight("flight");
    fireEvent.pointerEnter(probe, { pointerId: 2, pointerType: "touch", clientX: 254, clientY: 444 });
    wait();
    act(() => landReorder("flight"));
    wait();
    expect(onRest).not.toHaveBeenCalled();
  });

  it("does not rest when a flight ends without the pointer ever entering the card", () => {
    const { onRest, wait } = setup();
    startReorderFlight("flight");
    fireEvent.pointerMove(document.body, { pointerId: 1, pointerType: "mouse", clientX: 600, clientY: 8 });
    act(() => landReorder("flight"));
    wait();
    expect(onRest).not.toHaveBeenCalled();
  });

  it("rests when the card is still under the pointer at landing", () => {
    const { onRest, probe, wait } = setup();
    hitTestAt(probe, 254, 444);
    const mouse = { pointerId: 1, pointerType: "mouse", buttons: 0 };
    startReorderFlight("flight");
    fireEvent.pointerEnter(probe, { ...mouse, clientX: 254, clientY: 444 });
    wait();
    fireEvent.pointerMove(document.body, { ...mouse, clientX: 256, clientY: 446 });
    act(() => landReorder("flight"));
    wait();
    expect(onRest).toHaveBeenCalledTimes(1);
    expect(onRest).toHaveBeenCalledWith(probe, { x: 256, y: 446 });
    expect(probe.dataset.resting).toBe("true");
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

  it.each(["mouse", "pen"])("keeps the corner for its %s owner until that pointer exits", (pointerType) => {
    vi.useFakeTimers();
    const owner = { pointerType, pointerId: 7, buttons: 0 };
    const touch = { pointerType: "touch", pointerId: 12 };
    const other = { pointerType: "pen", pointerId: 15, buttons: 0 };
    const hand = { release: vi.fn(), back: vi.fn() };
    const Held = () => {
      const { resting, handlers } = useRestingHover(() => {}, hand);
      return <div data-testid="held" data-resting={resting} {...handlers} />;
    };
    const held = render(<Held />).getByTestId("held");
    held.getBoundingClientRect = () => new DOMRect(0, 0, 100, 140);
    fireEvent.pointerEnter(held, owner);
    act(() => vi.advanceTimersByTime(200));
    const added = vi.spyOn(window, "addEventListener");
    const removed = vi.spyOn(window, "removeEventListener");
    fireEvent.pointerLeave(held, { ...owner, relatedTarget: document.body, clientX: 4, clientY: 136 });
    const listeners = added.mock.calls.filter(([type, , capture]) =>
      capture === true && ["pointermove", "pointerout", "pointercancel"].includes(type));
    fireEvent.pointerMove(document.body, { ...touch, clientX: 400, clientY: 400 });
    fireEvent.pointerOut(document.body, { ...touch, relatedTarget: null });
    fireEvent.pointerEnter(held, other);
    fireEvent.pointerLeave(held, { ...other, relatedTarget: null });
    fireEvent.pointerCancel(document.body, touch);
    expect(held.dataset.resting).toBe("true");
    expect(hand.release).not.toHaveBeenCalled();
    expect(hand.back).not.toHaveBeenCalled();
    // A pointerout that names where it went is not the pointer leaving the window.
    fireEvent.pointerOut(document.body, { ...owner, relatedTarget: held });
    expect(held.dataset.resting).toBe("true");
    expect(hand.release).not.toHaveBeenCalled();
    expect(listeners).toHaveLength(3);
    for (const args of listeners) expect(removed).not.toHaveBeenCalledWith(...args);

    if (pointerType === "mouse") fireEvent.pointerOut(document.body, { ...owner, relatedTarget: null });
    else fireEvent.pointerCancel(document.body, owner);
    expect(held.dataset.resting).toBe("false");
    expect(hand.release).toHaveBeenCalledTimes(1);
    for (const args of listeners) expect(removed).toHaveBeenCalledWith(...args);
  });

  it("does not hold the stationary layer's corner when carry is disabled", () => {
    vi.useFakeTimers();
    const Card = () => {
      const { resting, handlers } = useRestingHover(vi.fn(), { release: vi.fn(), back: vi.fn() });
      return <div data-testid="layer" data-hand-peek="active" data-resting={resting} {...handlers} />;
    };
    const layer = render(<Card />).getByTestId("layer");
    layer.getBoundingClientRect = () => new DOMRect(0, 0, 100, 140);
    const mouse = { pointerType: "mouse", pointerId: 7, buttons: 0 };
    fireEvent.pointerEnter(layer, mouse);
    act(() => vi.advanceTimersByTime(200));
    expect(layer.dataset.resting).toBe("true");
    fireEvent.pointerLeave(layer, { ...mouse, relatedTarget: document.body, clientX: 4, clientY: 136 });
    expect(layer.dataset.resting).toBe("false");
  });

  it.each(["beside", "under"])("lets a pen lift a card %s a mouse-held corner", (position) => {
    vi.useFakeTimers();
    const mouse = { pointerId: 1, pointerType: "mouse", buttons: 0 };
    const pen = { pointerId: 2, pointerType: "pen", buttons: 0 };
    const release = vi.fn();
    const lift = vi.fn();
    const Card = ({ name }: { name: string }) => {
      const { resting, handlers } = useRestingHover(lift, { release: (target) => release(name, target), back: vi.fn() });
      return <div data-testid={name} data-resting={resting} {...handlers} />;
    };
    const view = render(<><Card name="A" /><Card name="B" /></>);
    const a = view.getByTestId("A");
    const b = view.getByTestId("B");
    a.getBoundingClientRect = () => new DOMRect(0, 0, 100, 140);
    const dwell = () => act(() => vi.advanceTimersByTime(200));
    fireEvent.pointerEnter(a, mouse);
    dwell();
    const target = position === "under" ? b : document.body;
    fireEvent.pointerOut(a, { ...mouse, relatedTarget: target, clientX: 4, clientY: 136 });
    fireEvent.pointerMove(target, { ...mouse, clientX: 4, clientY: 136 });
    dwell();
    expect(a.dataset.resting).toBe("true");
    expect(b.dataset.resting).toBe("false");

    fireEvent.pointerEnter(b, pen);
    fireEvent.pointerMove(b, { ...pen, clientX: 120, clientY: 80 });
    dwell();
    expect(a.dataset.resting).toBe("true");
    expect(b.dataset.resting).toBe("true");
    expect(lift).toHaveBeenCalledWith(b, { x: 120, y: 80 });
    expect(release).not.toHaveBeenCalled();

    fireEvent.pointerMove(document.body, { ...mouse, clientX: 400, clientY: 400 });
    expect(release).toHaveBeenCalledExactlyOnceWith("A", document.body);
    expect(a.dataset.resting).toBe("false");
    expect(b.dataset.resting).toBe("true");
    fireEvent.pointerLeave(b, { ...pen, relatedTarget: null });
    expect(b.dataset.resting).toBe("false");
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

  it("does not hold a corner for a pointer that leaves before the card has rested", () => {
    vi.useFakeTimers();
    const hand = { release: vi.fn(), back: vi.fn() };
    const Held = () => {
      const { resting, handlers } = useRestingHover(() => {}, hand);
      return <div data-testid="held" data-resting={resting} {...handlers} />;
    };
    const held = render(<Held />).getByTestId("held");
    held.getBoundingClientRect = () => new DOMRect(0, 0, 100, 140);
    const mouse = { pointerType: "mouse", pointerId: 7, buttons: 0 };
    fireEvent.pointerEnter(held, mouse);
    fireEvent.pointerLeave(held, { ...mouse, relatedTarget: document.body, clientX: 4, clientY: 136 });
    fireEvent.pointerOut(document.body, { ...mouse, relatedTarget: null });
    expect(held.dataset.resting).toBe("false");
    expect(hand.release).not.toHaveBeenCalled();
  });

  it("keeps a held corner when its pointer comes back onto the card", () => {
    vi.useFakeTimers();
    const hand = { release: vi.fn(), back: vi.fn() };
    const Held = () => {
      const { resting, handlers } = useRestingHover(() => {}, hand);
      return <div data-testid="held" data-resting={resting} {...handlers} />;
    };
    const held = render(<Held />).getByTestId("held");
    held.getBoundingClientRect = () => new DOMRect(0, 0, 100, 140);
    const mouse = { pointerType: "mouse", pointerId: 7, buttons: 0 };
    fireEvent.pointerEnter(held, mouse);
    act(() => vi.advanceTimersByTime(200));
    fireEvent.pointerLeave(held, { ...mouse, relatedTarget: document.body, clientX: 4, clientY: 136 });
    fireEvent.pointerMove(held, { ...mouse, clientX: 50, clientY: 20 });
    expect(hand.back).toHaveBeenCalledTimes(1);
    expect(hand.release).not.toHaveBeenCalled();
    expect(held.dataset.resting).toBe("true");
  });

  it("drops a wait that follows no pointer when another game starts", () => {
    vi.useFakeTimers();
    const look = vi.fn();
    startReorderFlight("flight");
    expect(afterReorderFlight(look)).not.toBeNull();
    forgetReorderFlights();
    startReorderFlight("flight");
    landReorder("flight");
    vi.advanceTimersByTime(200);
    expect(look).not.toHaveBeenCalled();
  });

  type TableState = "idle" | "dwelling" | "waiting" | "resting" | "held";
  type TableEvent =
    | "enter" | "slowMove" | "pressedMove" | "leave" | "press" | "cancel" | "out" | "reset"
    | "unmount" | "cancelRest" | "landingHit" | "landingMiss" | "dwellEnd";
  interface Row { after: TableState | "gone"; onRest: number; listeners: boolean }

  const table: Record<TableState, Record<TableEvent, Row>> = {
    idle: {
      enter: { after: "dwelling", onRest: 0, listeners: true },
      slowMove: { after: "dwelling", onRest: 0, listeners: true },
      pressedMove: { after: "idle", onRest: 0, listeners: false },
      leave: { after: "idle", onRest: 0, listeners: false },
      press: { after: "idle", onRest: 0, listeners: false },
      cancel: { after: "idle", onRest: 0, listeners: false },
      out: { after: "idle", onRest: 0, listeners: false },
      reset: { after: "idle", onRest: 0, listeners: false },
      unmount: { after: "gone", onRest: 0, listeners: false },
      cancelRest: { after: "idle", onRest: 0, listeners: false },
      landingHit: { after: "idle", onRest: 0, listeners: false },
      landingMiss: { after: "idle", onRest: 0, listeners: false },
      dwellEnd: { after: "idle", onRest: 0, listeners: false },
    },
    dwelling: {
      enter: { after: "dwelling", onRest: 0, listeners: true },
      slowMove: { after: "resting", onRest: 1, listeners: false },
      pressedMove: { after: "idle", onRest: 0, listeners: false },
      leave: { after: "idle", onRest: 0, listeners: false },
      press: { after: "idle", onRest: 0, listeners: false },
      cancel: { after: "idle", onRest: 0, listeners: false },
      out: { after: "idle", onRest: 0, listeners: false },
      reset: { after: "idle", onRest: 0, listeners: false },
      unmount: { after: "gone", onRest: 0, listeners: false },
      cancelRest: { after: "idle", onRest: 0, listeners: false },
      landingHit: { after: "resting", onRest: 1, listeners: false },
      landingMiss: { after: "idle", onRest: 0, listeners: false },
      dwellEnd: { after: "resting", onRest: 1, listeners: false },
    },
    waiting: {
      enter: { after: "dwelling", onRest: 0, listeners: true },
      slowMove: { after: "waiting", onRest: 0, listeners: true },
      pressedMove: { after: "idle", onRest: 0, listeners: false },
      leave: { after: "idle", onRest: 0, listeners: false },
      press: { after: "idle", onRest: 0, listeners: false },
      cancel: { after: "idle", onRest: 0, listeners: false },
      out: { after: "idle", onRest: 0, listeners: false },
      reset: { after: "idle", onRest: 0, listeners: false },
      unmount: { after: "gone", onRest: 0, listeners: false },
      cancelRest: { after: "idle", onRest: 0, listeners: false },
      landingHit: { after: "resting", onRest: 1, listeners: false },
      landingMiss: { after: "idle", onRest: 0, listeners: false },
      dwellEnd: { after: "waiting", onRest: 0, listeners: true },
    },
    resting: {
      enter: { after: "resting", onRest: 1, listeners: false },
      slowMove: { after: "resting", onRest: 1, listeners: false },
      pressedMove: { after: "resting", onRest: 1, listeners: false },
      leave: { after: "idle", onRest: 1, listeners: false },
      press: { after: "resting", onRest: 1, listeners: false },
      cancel: { after: "resting", onRest: 1, listeners: false },
      out: { after: "resting", onRest: 1, listeners: false },
      reset: { after: "resting", onRest: 1, listeners: false },
      unmount: { after: "gone", onRest: 1, listeners: false },
      cancelRest: { after: "idle", onRest: 1, listeners: false },
      landingHit: { after: "resting", onRest: 1, listeners: false },
      landingMiss: { after: "resting", onRest: 1, listeners: false },
      dwellEnd: { after: "resting", onRest: 1, listeners: false },
    },
    // In the foot corner; its three listeners are the hold's own.
    held: {
      enter: { after: "resting", onRest: 1, listeners: false },
      slowMove: { after: "resting", onRest: 1, listeners: false },
      pressedMove: { after: "resting", onRest: 1, listeners: false },
      leave: { after: "held", onRest: 1, listeners: true },
      press: { after: "held", onRest: 1, listeners: true },
      cancel: { after: "idle", onRest: 1, listeners: false },
      out: { after: "idle", onRest: 1, listeners: false },
      reset: { after: "held", onRest: 1, listeners: true },
      unmount: { after: "gone", onRest: 1, listeners: false },
      cancelRest: { after: "idle", onRest: 1, listeners: false },
      landingHit: { after: "held", onRest: 1, listeners: true },
      landingMiss: { after: "held", onRest: 1, listeners: true },
      dwellEnd: { after: "held", onRest: 1, listeners: true },
    },
  };

  const states = ["idle", "dwelling", "waiting", "resting", "held"] as const;
  const events = [
    "enter", "slowMove", "pressedMove", "leave", "press", "cancel", "out", "reset",
    "unmount", "cancelRest", "landingHit", "landingMiss", "dwellEnd",
  ] as const;

  it.each(states.flatMap((state) => events.map((event) => [state, event] as const)))(
    "state %s with event %s",
    (state, event) => {
      vi.useFakeTimers();
      const onRest = vi.fn();
      let cancelRest = () => {};
      const Cancelable = () => {
        const { resting, handlers, cancelRest: cancel } = useRestingHover(onRest, { release: vi.fn(), back: vi.fn() });
        cancelRest = cancel;
        return <div data-testid="probe" data-resting={resting} {...handlers} />;
      };
      const added = vi.spyOn(window, "addEventListener");
      const removed = vi.spyOn(window, "removeEventListener");
      const active = () => {
        const types = ["pointermove", "pointerout", "pointercancel"];
        const live = added.mock.calls.filter(([type, , capture]) => capture === true && types.includes(type as string));
        return live.filter(([type, fn, capture]) =>
          !removed.mock.calls.some((call) => call[0] === type && call[1] === fn && call[2] === capture)).length;
      };
      const hit = (under: Element | undefined) => Object.defineProperty(document, "elementFromPoint", {
        configurable: true, writable: true, value: under ? () => under : undefined,
      });
      const view = render(<Cancelable />);
      const probe = view.getByTestId("probe");
      probe.getBoundingClientRect = () => new DOMRect(0, 0, 100, 140);
      const corner = { relatedTarget: document.body, clientX: 4, clientY: 136 };
      const mouse = { pointerId: 1, pointerType: "mouse", buttons: 0, clientX: 0, clientY: 0 };
      const move = (x: number, time: number) => {
        const e = createEvent.pointerMove(probe, { ...mouse, clientX: x, clientY: 0 });
        Object.defineProperty(e, "timeStamp", { value: time });
        fireEvent(probe, e);
      };
      const advance = (ms = 20) => act(() => vi.advanceTimersByTime(ms));
      const land = () => { act(() => landReorder("flight")); advance(); };

      hit(probe);
      if (state === "dwelling" || state === "resting" || state === "held") move(0, 100);
      if (state === "waiting") {
        startReorderFlight("flight");
        // A miss while the dwell fires must not decide; only the landing may.
        hit(document.body);
        move(0, 100);
      }
      if (state === "waiting" || state === "resting" || state === "held") advance();
      if (state === "held") fireEvent.pointerLeave(probe, { ...mouse, ...corner });
      const want = table[state][event];

      if (event === "enter") move(40, 108);
      if (event === "slowMove") move(1, 200);
      if (event === "pressedMove") fireEvent.pointerMove(probe, { ...mouse, buttons: 1 });
      if (event === "leave") {
        fireEvent.pointerLeave(probe, { ...mouse, ...(state === "held" ? corner : { relatedTarget: document.body }) });
      }
      if (event === "press") fireEvent.pointerDown(probe, { ...mouse, buttons: 1 });
      if (event === "cancel") fireEvent.pointerCancel(document.body, mouse);
      if (event === "out") fireEvent.pointerOut(document.body, { ...mouse, relatedTarget: null });
      if (event === "reset") act(() => forgetReorderFlights());
      if (event === "unmount") act(() => view.unmount());
      if (event === "cancelRest") act(() => cancelRest());
      if (event === "landingHit" || event === "landingMiss") {
        if (state !== "waiting") startReorderFlight("flight");
        hit(event === "landingHit" ? probe : document.body);
        land();
      }
      if (event === "dwellEnd") { hit(probe); advance(); }

      if (want.after === "gone") expect(() => view.getByTestId("probe")).toThrow();
      else expect(probe.dataset.resting).toBe(want.after === "resting" || want.after === "held" ? "true" : "false");
      expect(onRest).toHaveBeenCalledTimes(want.onRest);
      expect(active()).toBe(want.listeners ? 3 : 0);

      // Nothing left behind for a later flight to lift.
      if (want.after === "idle") {
        hit(probe);
        startReorderFlight("flight");
        land();
        expect(onRest).toHaveBeenCalledTimes(want.onRest);
        expect(probe.dataset.resting).toBe("false");
        expect(active()).toBe(0);
      }
    },
  );

  it.each(["hit", "miss"] as const)(
    "leaves a hover that is still dwelling to its own dwell when a flight lands first, with a %s at its end",
    (end) => {
      vi.useFakeTimers();
      const onRest = vi.fn();
      const Probe = () => {
        const { resting, handlers } = useRestingHover(onRest);
        return <div data-testid="probe" data-resting={resting} {...handlers} />;
      };
      const removed = vi.spyOn(window, "removeEventListener");
      const view = render(<Probe />);
      const probe = view.getByTestId("probe");
      const elementFromPoint = vi.fn(() => (end === "hit" ? probe : document.body));
      Object.defineProperty(document, "elementFromPoint", { configurable: true, writable: true, value: elementFromPoint });
      const advance = (ms: number) => act(() => vi.advanceTimersByTime(ms));

      startReorderFlight("flight");
      act(() => landReorder("flight"));
      advance(8);
      fireEvent.pointerMove(probe, { pointerId: 1, pointerType: "mouse", buttons: 0, clientX: 0, clientY: 0 });
      // The landing's frame ends with half of the dwell still to run.
      advance(8);
      expect(elementFromPoint).not.toHaveBeenCalled();
      expect(onRest).not.toHaveBeenCalled();
      expect(removed).not.toHaveBeenCalled();

      advance(8);
      expect(elementFromPoint).toHaveBeenCalledTimes(1);
      expect(onRest).toHaveBeenCalledTimes(end === "hit" ? 1 : 0);
      expect(probe.dataset.resting).toBe(String(end === "hit"));
      for (const type of ["pointermove", "pointerout", "pointercancel"]) {
        expect(removed).toHaveBeenCalledWith(type, expect.any(Function), true);
      }
    },
  );
});
