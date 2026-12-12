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
});
