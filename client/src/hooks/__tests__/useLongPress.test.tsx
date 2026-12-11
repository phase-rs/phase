import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";

import { LONG_PRESS_DELAY_MS, useLongPress } from "../useLongPress.ts";

function Target({ onLongPress }: { onLongPress: () => void }) {
  const { handlers } = useLongPress(onLongPress);
  return <div data-testid="target" {...handlers} />;
}

const mouse = { button: 0, clientX: 5, clientY: 5, isPrimary: true, pointerId: 1, pointerType: "mouse" };
const touch = { ...mouse, pointerId: 2, pointerType: "touch" };

describe("useLongPress", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  it("fires once for a press held to the delay", () => {
    const onLongPress = vi.fn();
    render(<Target onLongPress={onLongPress} />);
    fireEvent.pointerDown(screen.getByTestId("target"), mouse);
    act(() => vi.advanceTimersByTime(LONG_PRESS_DELAY_MS));
    expect(onLongPress).toHaveBeenCalledOnce();
  });

  it("fires nothing when a second contact takes over and both end before the delay", () => {
    const onLongPress = vi.fn();
    render(<Target onLongPress={onLongPress} />);
    const target = screen.getByTestId("target");

    fireEvent.pointerDown(target, mouse);
    fireEvent.pointerDown(target, touch);
    fireEvent.pointerUp(target, mouse);
    fireEvent.pointerUp(target, touch);
    act(() => vi.advanceTimersByTime(LONG_PRESS_DELAY_MS * 2));

    expect(onLongPress).not.toHaveBeenCalled();
  });
});
