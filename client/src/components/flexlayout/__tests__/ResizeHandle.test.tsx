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

  it("keeps the active pointer resizing when a different pointer is cancelled, and stops when the active one is", () => {
    render(<ResizeHandle scaleKey={SCALE_KEY} />);
    const grip = screen.getByRole("slider", { name: "Resize" });

    // A mouse presses the grip, then a pen presses the same grip and becomes the
    // drag's origin (its press is the latest one).
    fireEvent.pointerDown(grip, { clientX: 100, clientY: 100, pointerId: 7, pointerType: "mouse" });
    fireEvent.pointerDown(grip, { clientX: 200, clientY: 200, pointerId: 8, pointerType: "pen" });
    fireEvent.pointerMove(grip, { clientX: 218, clientY: 218, pointerId: 8, pointerType: "pen" });
    expect(scale()).toBeCloseTo(1.2, 5);
    expect(screen.queryByText("120%")).not.toBeNull();

    // The mouse stream is cancelled; the pen's drag must carry on.
    fireEvent.pointerCancel(grip, { pointerId: 7, pointerType: "mouse" });
    expect(screen.queryByText("120%")).not.toBeNull();
    fireEvent.pointerMove(grip, { clientX: 236, clientY: 236, pointerId: 8, pointerType: "pen" });
    expect(scale()).toBeCloseTo(1.4, 5);
    expect(screen.queryByText("140%")).not.toBeNull();

    // Cancelling the pen itself ends the drag.
    fireEvent.pointerCancel(grip, { pointerId: 8, pointerType: "pen" });
    expect(screen.queryByText("140%")).toBeNull();
    fireEvent.pointerMove(grip, { clientX: 300, clientY: 300, pointerId: 8, pointerType: "pen" });
    expect(scale()).toBeCloseTo(1.4, 5);
  });

  it("ignores another pointer's move and release while the active one drags", () => {
    render(<ResizeHandle scaleKey={SCALE_KEY} />);
    const grip = screen.getByRole("slider", { name: "Resize" });

    press(grip);
    moveTo(grip, 18);
    fireEvent.pointerMove(grip, { clientX: 300, clientY: 300, pointerId: 8, pointerType: "touch" });
    expect(scale(), "another pointer's move leaves the size alone").toBeCloseTo(1.2, 5);
    fireEvent.pointerUp(grip, { pointerId: 8, pointerType: "touch" });
    expect(screen.queryByText("120%"), "another pointer's release leaves the drag running").not.toBeNull();
    moveTo(grip, 36);
    expect(scale()).toBeCloseTo(1.4, 5);
  });

  it("ends the drag when the primary button is released while another is held", () => {
    render(<ResizeHandle scaleKey={SCALE_KEY} />);
    const grip = screen.getByRole("slider", { name: "Resize" });
    press(grip);
    const before = scale();
    fireEvent.pointerMove(grip, { clientX: 120, clientY: 120, pointerId: 7, buttons: 3 });
    const size = scale();
    expect(size, "both buttons held still resizes").toBeGreaterThan(before);
    fireEvent.pointerMove(grip, { clientX: 160, clientY: 160, pointerId: 7, buttons: 2 });
    // Pressing the primary button again over the held one arrives as a move too: the ended drag does not come back.
    fireEvent.pointerMove(grip, { clientX: 180, clientY: 180, pointerId: 7, buttons: 3 });
    expect(scale(), "moves after the release resize nothing").toBe(size);
  });

  it("ends the drag on a lost pointer capture and ignores a secondary button's press", () => {
    render(<ResizeHandle scaleKey={SCALE_KEY} />);
    const grip = screen.getByRole("slider", { name: "Resize" });
    press(grip);
    fireEvent.lostPointerCapture(grip, { pointerId: 7 });
    expect(screen.queryByText("100%")).toBeNull();

    fireEvent(grip, new MouseEvent("pointerdown", { bubbles: true, button: 2 }));
    expect(screen.queryByText("100%"), "a right press starts no drag").toBeNull();
  });
});
