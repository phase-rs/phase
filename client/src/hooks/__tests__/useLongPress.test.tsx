import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { LONG_PRESS_DELAY_MS, useLongPress } from "../useLongPress.ts";

function Target({ onLongPress }: { onLongPress: () => void }) {
  const { handlers } = useLongPress(onLongPress);
  return <div data-testid="target" {...handlers} />;
}

function PressSurface({
  onFire,
  onRelease,
}: {
  onFire: (pointerType: string) => void;
  onRelease?: (pointerType: string) => void;
}) {
  const { handlers, firedRef } = useLongPress(onFire, { onRelease });
  // Callers consume `firedRef` to swallow the click that follows a long press.
  return <div data-testid="surface" {...handlers} onClick={() => { firedRef.current = false; }} />;
}

const mouse = { button: 0, clientX: 5, clientY: 5, isPrimary: true, pointerId: 1, pointerType: "mouse" };
const touch = { ...mouse, pointerId: 2, pointerType: "touch" };

function press(pointerType: string, x = 0, y = 0) {
  fireEvent.pointerDown(screen.getByTestId("surface"), {
    button: 0,
    clientX: x,
    clientY: y,
    isPrimary: true,
    pointerId: 1,
    pointerType,
  });
}

beforeEach(() => vi.useFakeTimers());
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe("useLongPress", () => {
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

  it("reports the pointer type that fired and releases a touch hold on lift", () => {
    const onFire = vi.fn();
    const onRelease = vi.fn();
    render(<PressSurface onFire={onFire} onRelease={onRelease} />);

    press("touch");
    act(() => vi.advanceTimersByTime(LONG_PRESS_DELAY_MS));

    expect(onFire).toHaveBeenCalledWith("touch");
    expect(onRelease).not.toHaveBeenCalled();

    fireEvent.pointerUp(screen.getByTestId("surface"), { button: 0, isPrimary: true, pointerId: 1, pointerType: "touch" });
    expect(onRelease).toHaveBeenCalledWith("touch");
  });

  it("keeps the mouse's fired press without a touch-only release decision", () => {
    const onFire = vi.fn();
    const onRelease = vi.fn();
    render(<PressSurface onFire={onFire} onRelease={onRelease} />);

    press("mouse");
    act(() => vi.advanceTimersByTime(LONG_PRESS_DELAY_MS));
    expect(onFire).toHaveBeenCalledWith("mouse");

    fireEvent.pointerUp(screen.getByTestId("surface"), { button: 0, isPrimary: true, pointerId: 1, pointerType: "mouse" });
    // The page decides that a mouse hold keeps its sticky preview; the hook
    // still reports which pointer lifted.
    expect(onRelease).toHaveBeenCalledWith("mouse");
  });

  it("still releases a fired hold after the finger moves away", () => {
    const onFire = vi.fn();
    const onRelease = vi.fn();
    render(<PressSurface onFire={onFire} onRelease={onRelease} />);

    press("touch");
    act(() => vi.advanceTimersByTime(LONG_PRESS_DELAY_MS));
    expect(onFire).toHaveBeenCalledWith("touch");

    // The finger slides off the held point while the centred view is up. The
    // move must not forget the press, or the lift never closes the view.
    fireEvent.pointerMove(screen.getByTestId("surface"), {
      clientX: 60,
      clientY: 40,
      isPrimary: true,
      pointerId: 1,
      pointerType: "touch",
    });
    fireEvent.pointerUp(screen.getByTestId("surface"), { button: 0, isPrimary: true, pointerId: 1, pointerType: "touch" });

    expect(onRelease).toHaveBeenCalledWith("touch");
  });

  it("still cancels the hold, and its release, when the finger moves before the delay", () => {
    const onFire = vi.fn();
    const onRelease = vi.fn();
    render(<PressSurface onFire={onFire} onRelease={onRelease} />);

    press("touch");
    fireEvent.pointerMove(screen.getByTestId("surface"), { clientX: 30, clientY: 4, isPrimary: true, pointerId: 1, pointerType: "touch" });
    act(() => vi.advanceTimersByTime(LONG_PRESS_DELAY_MS * 2));
    expect(onFire).not.toHaveBeenCalled();

    fireEvent.pointerUp(screen.getByTestId("surface"), { button: 0, isPrimary: true, pointerId: 1, pointerType: "touch" });
    expect(onRelease).not.toHaveBeenCalled();
  });

  it("leaves a held finger in charge when another pointer presses", () => {
    const onFire = vi.fn();
    const onRelease = vi.fn();
    render(<PressSurface onFire={onFire} onRelease={onRelease} />);
    const surface = screen.getByTestId("surface");

    press("touch");
    act(() => vi.advanceTimersByTime(LONG_PRESS_DELAY_MS));
    const mouseBeside = { button: 0, isPrimary: true, pointerId: 7, pointerType: "mouse" };
    fireEvent.pointerDown(surface, mouseBeside);
    fireEvent.pointerUp(surface, mouseBeside);
    fireEvent.click(surface);
    expect(onRelease).not.toHaveBeenCalled();

    fireEvent.pointerUp(surface, { button: 0, isPrimary: true, pointerId: 1, pointerType: "touch" });
    expect(onRelease).toHaveBeenCalledExactlyOnceWith("touch");
  });

  it("still releases a hold whose click was swallowed before the finger moved", () => {
    const onFire = vi.fn();
    const onRelease = vi.fn();
    render(<PressSurface onFire={onFire} onRelease={onRelease} />);
    const surface = screen.getByTestId("surface");
    const finger = { button: 0, isPrimary: true, pointerId: 1, pointerType: "touch" };

    press("touch");
    act(() => vi.advanceTimersByTime(LONG_PRESS_DELAY_MS));
    fireEvent.click(surface);
    fireEvent.pointerMove(surface, { ...finger, clientX: 60, clientY: 40 });
    fireEvent.pointerUp(surface, finger);

    expect(onRelease).toHaveBeenCalledExactlyOnceWith("touch");
  });

  it("does not report a release for a short tap", () => {
    const onFire = vi.fn();
    const onRelease = vi.fn();
    render(<PressSurface onFire={onFire} onRelease={onRelease} />);

    press("touch");
    act(() => vi.advanceTimersByTime(LONG_PRESS_DELAY_MS - 1));
    fireEvent.pointerUp(screen.getByTestId("surface"), { button: 0, isPrimary: true, pointerId: 1, pointerType: "touch" });

    expect(onFire).not.toHaveBeenCalled();
    expect(onRelease).not.toHaveBeenCalled();
  });
});
