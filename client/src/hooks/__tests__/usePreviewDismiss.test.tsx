import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { usePreviewDismiss } from "../usePreviewDismiss.ts";
import { useUiStore } from "../../stores/uiStore.ts";

function PreviewDismissHarness() {
  usePreviewDismiss();
  return (
    <>
      <div data-card-hover="true" data-testid="card" />
      <div data-card-preview="true" data-testid="preview" />
      <div data-testid="outside" />
      <span tabIndex={0} data-focus-inspects={9} data-testid="name" />
      <button />
    </>
  );
}

describe("usePreviewDismiss", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    useUiStore.setState({ inspectedObjectId: 9, previewSticky: true, hoveredObjectId: 9 });
  });

  afterEach(() => {
    vi.useRealTimers();
    cleanup();
  });

  it("clears a stale highlight without dismissing a sticky preview", () => {
    render(<PreviewDismissHarness />);
    act(() => vi.advanceTimersByTime(300));
    expect(useUiStore.getState()).toMatchObject({ inspectedObjectId: 9, previewSticky: true, hoveredObjectId: null });
  });

  for (const pointerType of ["mouse", "pen", "touch"] as const) {
    it(`dismisses an outside ${pointerType} pointerdown after the delayed listener is installed`, () => {
      render(<PreviewDismissHarness />);
      const outside = screen.getByTestId("outside");
      vi.spyOn(document, "elementFromPoint").mockReturnValue(outside);

      act(() => vi.advanceTimersByTime(0));
      fireEvent.pointerDown(document, { clientX: 200, clientY: 200, pointerType });

      expect(useUiStore.getState().inspectedObjectId).toBeNull();
      expect(useUiStore.getState().hoveredObjectId).toBeNull();
    });
  }

  it("keeps a preview while the name that opened it has focus, and no other", () => {
    useUiStore.setState({ previewSticky: false });
    render(<PreviewDismissHarness />);
    act(() => screen.getByTestId("name").focus());
    act(() => vi.advanceTimersByTime(2000));
    expect(useUiStore.getState().inspectedObjectId).toBe(9);

    // Another object's preview is not the focused name's to hold.
    act(() => useUiStore.setState({ inspectedObjectId: 10 }));
    act(() => vi.advanceTimersByTime(700));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();

    // Nor does focus on some other control hold one.
    act(() => useUiStore.setState({ inspectedObjectId: 9 }));
    act(() => screen.getByRole("button").focus());
    act(() => vi.advanceTimersByTime(700));
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });

  it("still dismisses a focused name's preview on a pointerdown elsewhere", () => {
    useUiStore.setState({ previewSticky: false });
    render(<PreviewDismissHarness />);
    act(() => screen.getByTestId("name").focus());
    vi.spyOn(document, "elementFromPoint").mockReturnValue(screen.getByTestId("outside"));
    act(() => vi.advanceTimersByTime(700));
    fireEvent.pointerDown(document, { clientX: 200, clientY: 200 });
    expect(useUiStore.getState().inspectedObjectId).toBeNull();
  });

  it("does not count a hidden, exiting preview as a click inside", () => {
    render(<PreviewDismissHarness />);
    const preview = screen.getByTestId("preview");
    preview.style.visibility = "hidden";
    preview.getBoundingClientRect = () => new DOMRect(0, 0, 100, 100);
    vi.spyOn(document, "elementFromPoint").mockReturnValue(screen.getByTestId("outside"));

    act(() => vi.advanceTimersByTime(0));
    fireEvent.pointerDown(document, { clientX: 50, clientY: 50 });

    expect(useUiStore.getState().inspectedObjectId).toBeNull();

    // The same node shown again is a hit region again.
    preview.style.visibility = "";
    act(() => useUiStore.setState({ inspectedObjectId: 9 }));
    act(() => vi.advanceTimersByTime(0));
    fireEvent.pointerDown(document, { clientX: 50, clientY: 50 });
    expect(useUiStore.getState().inspectedObjectId).toBe(9);
  });

  it("keeps a pointerdown over a card or a pointer-events-none preview", () => {
    render(<PreviewDismissHarness />);
    const card = screen.getByTestId("card");
    const preview = screen.getByTestId("preview");
    vi.spyOn(preview, "getBoundingClientRect").mockReturnValue({
      x: 10,
      y: 10,
      top: 10,
      left: 10,
      right: 110,
      bottom: 110,
      width: 100,
      height: 100,
      toJSON: () => ({}),
    });
    const elementFromPoint = vi.spyOn(document, "elementFromPoint");
    act(() => vi.advanceTimersByTime(0));

    elementFromPoint.mockReturnValue(card);
    fireEvent.pointerDown(document, { clientX: 1, clientY: 1, pointerType: "touch" });
    expect(useUiStore.getState().inspectedObjectId).toBe(9);

    // A desktop preview intentionally has pointer-events: none, so hit testing
    // returns the element behind it; geometry must still preserve the preview.
    elementFromPoint.mockReturnValue(screen.getByTestId("outside"));
    fireEvent.pointerDown(document, { clientX: 50, clientY: 50, pointerType: "mouse" });
    expect(useUiStore.getState().inspectedObjectId).toBe(9);
  });
});
