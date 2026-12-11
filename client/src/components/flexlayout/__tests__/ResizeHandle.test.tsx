import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { ResizeHandle } from "../ResizeHandle.tsx";

const SCALE_KEY = "summaryTile";

function scale(): number {
  return usePreferencesStore.getState().flexLayout.scales?.[SCALE_KEY] ?? 1;
}

function press(grip: HTMLElement) {
  fireEvent.pointerDown(grip, { clientX: 100, clientY: 100, pointerId: 7, pointerType: "touch" });
}

function moveTo(grip: HTMLElement, offset: number) {
  fireEvent.pointerMove(grip, {
    clientX: 100 + offset,
    clientY: 100 + offset,
    pointerId: 7,
    pointerType: "touch",
  });
}

describe("ResizeHandle", () => {
  beforeEach(() => {
    usePreferencesStore.getState().resetFlexLayout();
  });

  afterEach(() => {
    cleanup();
    usePreferencesStore.getState().resetFlexLayout();
  });

  it("resizes while the pointer is held and stops when it is released", () => {
    render(<ResizeHandle scaleKey={SCALE_KEY} />);
    const grip = screen.getByRole("slider", { name: "Resize" });

    press(grip);
    moveTo(grip, 18);
    // 18px right and 18px down is 36px of diagonal drag: +0.2 of scale.
    expect(scale()).toBeCloseTo(1.2, 5);

    fireEvent.pointerUp(grip, { pointerId: 7, pointerType: "touch" });
    moveTo(grip, 36);
    expect(scale()).toBeCloseTo(1.2, 5);
  });

  it("stops resizing when the pointer is cancelled, so a later move leaves the size alone", () => {
    render(<ResizeHandle scaleKey={SCALE_KEY} />);
    const grip = screen.getByRole("slider", { name: "Resize" });

    press(grip);
    moveTo(grip, 18);
    expect(scale()).toBeCloseTo(1.2, 5);
    expect(screen.getByText("120%")).not.toBeNull();

    // The browser takes the touch over (a scroll or a system gesture): no
    // pointerup follows, only a cancel.
    fireEvent.pointerCancel(grip, { pointerId: 7, pointerType: "touch" });
    expect(screen.queryByText("120%")).toBeNull();

    moveTo(grip, 36);
    expect(scale()).toBeCloseTo(1.2, 5);
  });
});
