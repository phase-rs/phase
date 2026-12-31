import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { ColumnEdgeHandle } from "../ColumnEdgeHandle.tsx";

function mount() {
  const start = vi.fn();
  const end = vi.fn();
  const { unmount, rerender } = render(<ColumnEdgeHandle onResizeStart={start} onResizeEnd={end} />);
  const grip = screen.getByRole("separator");
  Object.defineProperties(grip, {
    setPointerCapture: { configurable: true, value: vi.fn() },
    releasePointerCapture: { configurable: true, value: vi.fn() },
  });
  return { grip, start, end, unmount, rerender };
}

describe("ColumnEdgeHandle", () => {
  afterEach(cleanup);

  it.each(["pointerCancel", "pointerUp"] as const)(
    "keeps the drag suppression while another pointer's %s arrives, and ends it on its own pointer's",
    (event) => {
      const { grip, start, end } = mount();
      fireEvent.pointerDown(grip, { pointerId: 2, pointerType: "touch" });
      expect(start).toHaveBeenCalledTimes(1);

      fireEvent[event](grip, { pointerId: 3, pointerType: "touch" });
      expect(end, "another pointer does not end the drag").not.toHaveBeenCalled();

      fireEvent[event](grip, { pointerId: 2, pointerType: "touch" });
      expect(end).toHaveBeenCalledTimes(1);
    },
  );

  it("runs one drag across a takeover: the displaced pointer's cancel ends nothing", () => {
    const { grip, start, end } = mount();
    fireEvent.pointerDown(grip, { pointerId: 2, pointerType: "touch" });
    fireEvent.pointerDown(grip, { pointerId: 3, pointerType: "touch" });
    fireEvent.pointerCancel(grip, { pointerId: 2, pointerType: "touch" });
    expect(end, "the newer press still drags").not.toHaveBeenCalled();
    fireEvent.pointerUp(grip, { pointerId: 3, pointerType: "touch" });
    expect(start).toHaveBeenCalledTimes(1);
    expect(end).toHaveBeenCalledTimes(1);
  });

  it("ends the drag once when it loses its pointer capture", () => {
    const { grip, end } = mount();
    fireEvent.pointerDown(grip, { pointerId: 2 });
    fireEvent.lostPointerCapture(grip, { pointerId: 2 });
    expect(end, "the lost capture alone ends the drag").toHaveBeenCalledTimes(1);
    fireEvent.pointerUp(grip, { pointerId: 2 });
    expect(end).toHaveBeenCalledTimes(1);
  });

  it("ends the drag when the grip is removed mid-drag", () => {
    const { grip, end, unmount } = mount();
    fireEvent.pointerDown(grip, { pointerId: 2 });
    unmount();
    expect(end).toHaveBeenCalledTimes(1);
  });

  /** The two cells the grip reads, for one test: removed, with the preferences put back as found, however it ends. */
  const cells: HTMLElement[] = [];
  let found: { state: ReturnType<typeof usePreferencesStore.getState>; stored: string | null } | null = null;
  function seam() {
    found = { state: usePreferencesStore.getState(), stored: localStorage.getItem("phase-preferences") };
    usePreferencesStore.getState().resetFlexLayout();
    for (const [zone, left] of [["lands-col", 0], ["support-col", 500]] as const) {
      const cell = document.createElement("div");
      cell.dataset.flexZone = zone;
      cell.getBoundingClientRect = () => new DOMRect(left, 0, 500, 100);
      document.body.append(cell);
      cells.push(cell);
    }
  }
  afterEach(() => {
    for (const cell of cells.splice(0)) cell.remove();
    if (!found) return;
    usePreferencesStore.setState(found.state, true);
    if (found.stored === null) localStorage.removeItem("phase-preferences");
    else localStorage.setItem("phase-preferences", found.stored);
    found = null;
  });

  it("ends the drag once when the primary button is released while another is held", () => {
    seam();
    const ratio = () => usePreferencesStore.getState().flexLayout.landSupportRatio;
    const { grip, end } = mount();
    fireEvent.pointerDown(grip, { pointerId: 2 });
    const before = ratio();
    fireEvent.pointerMove(grip, { pointerId: 2, clientX: 700, buttons: 3 });
    const size = ratio();
    expect(size, "both buttons held still resizes").not.toBe(before);
    expect(end).not.toHaveBeenCalled();
    fireEvent.pointerMove(grip, { pointerId: 2, clientX: 200, buttons: 2 });
    expect(end).toHaveBeenCalledTimes(1);
    fireEvent.pointerMove(grip, { pointerId: 2, clientX: 200, buttons: 2 });
    fireEvent.pointerUp(grip, { pointerId: 2 });
    expect(ratio(), "moves after the release resize nothing").toBe(size);
    expect(end).toHaveBeenCalledTimes(1);
  });

  it("resizes only with the pointer that owns the drag", () => {
    seam();
    const ratio = () => usePreferencesStore.getState().flexLayout.landSupportRatio;
    const { grip } = mount();
    const before = ratio();
    fireEvent.pointerDown(grip, { pointerId: 2 });
    fireEvent.pointerDown(grip, { pointerId: 3 });
    fireEvent.pointerMove(grip, { pointerId: 2, clientX: 200, buttons: 1 });
    expect(ratio(), "the displaced pointer's move resizes nothing").toBe(before);
    fireEvent.pointerMove(grip, { pointerId: 3, clientX: 700, buttons: 1 });
    expect(ratio()).not.toBe(before);
  });

  it("ends nothing when removed with no drag running, or after the drag already ended", () => {
    const idle = mount();
    idle.unmount();
    expect(idle.end).not.toHaveBeenCalled();

    const done = mount();
    fireEvent.pointerDown(done.grip, { pointerId: 2 });
    fireEvent.pointerUp(done.grip, { pointerId: 2 });
    done.unmount();
    expect(done.end).toHaveBeenCalledTimes(1);
  });

  it("ends through the parent's current callback, without ending the drag on a re-render", () => {
    const { grip, start, end, rerender, unmount } = mount();
    fireEvent.pointerDown(grip, { pointerId: 2 });
    const next = vi.fn();
    rerender(<ColumnEdgeHandle onResizeStart={start} onResizeEnd={next} />);
    expect(end).not.toHaveBeenCalled();
    expect(next).not.toHaveBeenCalled();
    unmount();
    expect(next).toHaveBeenCalledTimes(1);
    expect(end).not.toHaveBeenCalled();
  });

  it("leaves a secondary button's press alone", () => {
    const { grip, start } = mount();
    fireEvent(grip, new MouseEvent("pointerdown", { bubbles: true, button: 2 }));
    expect(start).not.toHaveBeenCalled();
  });
});
