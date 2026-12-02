import { act, cleanup, createEvent, fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { afterEach, expect, it, vi } from "vitest";

import { ColorPicker } from "../ColorPicker";

afterEach(cleanup);

function setup() {
  const onPreview = vi.fn();
  const onCommit = vi.fn();
  function ControlledPicker() {
    const [color, setColor] = useState("#ff0000");
    return (
      <ColorPicker
        value={color}
        onPreview={onPreview}
        onCommit={(next) => {
          onCommit(next);
          setColor(next);
        }}
      />
    );
  }
  const { unmount } = render(<ControlledPicker />);
  const input = screen.getByRole("textbox", { name: "Hex color" });
  const square = screen.getByRole("slider", { name: "Saturation and brightness" });
  const hue = screen.getByRole("slider", { name: "Hue" });
  const capture = vi.fn();
  square.setPointerCapture = capture;
  hue.setPointerCapture = capture;
  vi.spyOn(square, "getBoundingClientRect").mockReturnValue(new DOMRect(10, 20, 100, 100));
  return { onPreview, onCommit, input, square, hue, capture, unmount };
}

// jsdom versions without PointerEvent need these properties on the event.
function pointer(target: HTMLElement, phase: "pointerDown" | "pointerMove" | "pointerUp", x: number, y: number) {
  const event = createEvent[phase](target, { pointerId: 1, button: 0, clientX: x, clientY: y });
  Object.defineProperties(event, {
    pointerId: { value: 1 }, button: { value: 0 },
    clientX: { value: x }, clientY: { value: y },
  });
  fireEvent(target, event);
}

it.each([
  ["#123ABC", "#123abc"], ["123ABC", "#123abc"], ["#AbC", "#aabbcc"], ["AbC", "#aabbcc"],
])("previews and normalizes %s on Enter without committing again on blur", (raw, normalized) => {
  const { input, onCommit, onPreview } = setup();
  fireEvent.change(input, { target: { value: raw } });
  expect(onPreview).toHaveBeenLastCalledWith(normalized);
  expect(onCommit).not.toHaveBeenCalled();
  fireEvent.keyDown(input, { key: "Enter" });
  expect(input).toHaveValue(normalized);
  fireEvent.blur(input);
  expect(onCommit).toHaveBeenCalledExactlyOnceWith(normalized);
});

it("commits a valid hex on blur and keeps the last valid color for invalid text", () => {
  const { input, onCommit, onPreview, square } = setup();
  fireEvent.change(input, { target: { value: "#bcd" } });
  const valid = square.getAttribute("aria-valuetext");
  fireEvent.change(input, { target: { value: "#ggg" } });
  expect(input).toHaveAttribute("aria-invalid", "true");
  expect(screen.getByRole("alert")).toHaveTextContent("Enter 3 or 6 hexadecimal digits");
  expect(square).toHaveAttribute("aria-valuetext", valid);
  expect(onPreview).toHaveBeenLastCalledWith("#bbccdd");
  fireEvent.keyDown(input, { key: "Enter" });
  fireEvent.blur(input);
  expect(onCommit).not.toHaveBeenCalled();
  fireEvent.change(input, { target: { value: "Bcd" } });
  fireEvent.blur(input);
  expect(input).toHaveValue("#bbccdd");
  expect(onCommit).toHaveBeenCalledExactlyOnceWith("#bbccdd");
});

it("captures a square drag, previews each position and commits once on release", () => {
  const { square, capture, onCommit, onPreview } = setup();
  pointer(square, "pointerDown", 110, 70);
  expect(capture).toHaveBeenCalledWith(1);
  expect(onPreview).toHaveBeenLastCalledWith("#800000");
  pointer(square, "pointerMove", 60, 20);
  expect(onPreview).toHaveBeenLastCalledWith("#ff8080");
  expect(onCommit).not.toHaveBeenCalled();
  pointer(square, "pointerUp", 60, 20);
  pointer(square, "pointerUp", 60, 20);
  expect(onCommit).toHaveBeenCalledExactlyOnceWith("#ff8080");
});

it("commits square arrows, larger Shift steps, and hue changes from the keyboard", () => {
  const { square, hue, onCommit } = setup();
  fireEvent.keyDown(square, { key: "ArrowLeft" });
  expect(onCommit).toHaveBeenNthCalledWith(1, "#ff0303");
  fireEvent.keyDown(square, { key: "ArrowDown", shiftKey: true });
  expect(square).toHaveAttribute("aria-valuetext", "99% saturation, 90% brightness");
  expect(onCommit).toHaveBeenNthCalledWith(2, "#e60202");
  fireEvent.change(hue, { target: { value: "120" } });
  expect(onCommit).toHaveBeenNthCalledWith(3, "#02e602");
  expect(onCommit).toHaveBeenCalledTimes(3);
});

it("previews hue while dragging and commits only on release", () => {
  const { hue, onCommit, onPreview } = setup();
  pointer(hue, "pointerDown", 10, 20);
  fireEvent.change(hue, { target: { value: "120" } });
  expect(onPreview).toHaveBeenLastCalledWith("#00ff00");
  expect(onCommit).not.toHaveBeenCalled();
  pointer(hue, "pointerUp", 10, 20);
  expect(onCommit).toHaveBeenCalledExactlyOnceWith("#00ff00");
});

it("reverts an active drag and ignores its release after Escape", () => {
  const { input, square, onPreview, onCommit } = setup();
  pointer(square, "pointerDown", 60, 20);
  expect(input).toHaveValue("#ff8080");
  fireEvent.keyDown(square, { key: "Escape" });
  pointer(square, "pointerUp", 60, 20);
  expect(input).toHaveValue("#ff0000");
  expect(onPreview).toHaveBeenLastCalledWith(undefined);
  expect(onCommit).not.toHaveBeenCalled();
});

it("clears the preview without committing on unmount", () => {
  const { input, onPreview, onCommit, unmount } = setup();
  act(() => input.focus());
  fireEvent.change(input, { target: { value: "abc" } });
  expect(onPreview).toHaveBeenLastCalledWith("#aabbcc");
  unmount();
  expect(onPreview).toHaveBeenLastCalledWith(undefined);
  expect(onCommit).not.toHaveBeenCalled();
});
