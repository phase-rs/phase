import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useDockedRailReserve, useRailFootprintReserve } from "../useRailFootprintReserve.ts";

function board() {
  const root = document.createElement("div");
  root.innerHTML = `
    <div><div>
      <div data-rail-yield data-debug-label="Creatures">
        <div data-permanent-card="1" data-rail-line-width="900"></div>
      </div>
    </div></div>
    <div data-flex-zone="actionRail"><button></button></div>`;
  document.body.append(root);
  const row = root.querySelector<HTMLElement>("[data-rail-yield]")!;
  const area = row.parentElement!;
  const face = row.firstElementChild as HTMLElement;
  const rail = root.querySelector<HTMLElement>("[data-flex-zone]")!;
  const railBox = new DOMRect(850, 350, 150, 100);
  Object.defineProperty(rail, "offsetWidth", { value: 150 });
  vi.spyOn(rail, "getBoundingClientRect").mockReturnValue(railBox);
  vi.spyOn(rail.firstElementChild!, "getBoundingClientRect").mockReturnValue(railBox);
  const paneBox = new DOMRect(0, 0, 1000, 500);
  vi.spyOn(area.parentElement!, "getBoundingClientRect").mockReturnValue(paneBox);
  vi.spyOn(area, "getBoundingClientRect").mockReturnValue(paneBox);
  const rowBox = vi.spyOn(row, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 325, 1000, 125));
  const cardBox = vi.spyOn(face, "getBoundingClientRect").mockReturnValue(new DOMRect(110, 365, 80, 60));
  return { ref: { current: area }, row, face, rail, rowBox, cardBox };
}

describe("useDockedRailReserve", () => {
  beforeEach(() => { vi.useFakeTimers(); });

  afterEach(() => {
    cleanup();
    document.body.replaceChildren();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  it("keeps the same gutter when a face shrinks and moves out of the rail's band", () => {
    const { ref, row, cardBox } = board();
    renderHook(() => useDockedRailReserve(ref, true, 0));
    expect(row.style.paddingRight).toBe("200px");
    cardBox.mockReturnValue(new DOMRect(110, 325, 50, 20));
    act(() => { vi.advanceTimersToNextFrame(); });
    expect(row.style.paddingRight).toBe("200px");
  });

  it("yields only while the resized lane and the control share a whole-pixel band", () => {
    const { ref, row, rowBox } = board();
    const observed = new Set<Element>();
    let notify = () => {};
    vi.stubGlobal("ResizeObserver", class {
      constructor(callback: () => void) { notify = callback; }
      observe(target: Element) { observed.add(target); }
      disconnect() { observed.clear(); }
    });
    rowBox.mockReturnValue(new DOMRect(0, 250, 1000, 100.4));
    renderHook(() => useDockedRailReserve(ref, true, 0));
    act(() => { vi.advanceTimersToNextFrame(); });
    expect(row.style.paddingRight).toBe("");

    const resizeLane = (top: number, height: number) => {
      rowBox.mockReturnValue(new DOMRect(0, top, 1000, height));
      act(() => {
        if (observed.has(row)) notify();
        vi.advanceTimersToNextFrame();
      });
    };
    resizeLane(250, 101);
    expect(row.style.paddingRight).toBe("200px");
    resizeLane(449.6, 40);
    expect(row.style.paddingRight).toBe("");
    resizeLane(449, 41);
    expect(row.style.paddingRight).toBe("200px");
  });

  it("only decorated rows yield to a distant control on the dock side", async () => {
    const { ref, row, rowBox, face, rail } = board();
    rowBox.mockReturnValue(new DOMRect(0, 0, 1000, 100));
    renderHook(() => useDockedRailReserve(ref, true, 0));
    expect(row.style.paddingRight).toBe("");
    await act(async () => { face.dataset.railLineWidth = "pile"; });
    expect(row.style.paddingRight).toBe("");
    await act(async () => { face.dataset.railLineWidth = "decorated"; });
    expect(row.style.paddingRight).toBe("200px");
    await act(async () => { face.dataset.railLineWidth = "150"; });
    expect(row.style.paddingRight).toBe("");
    vi.mocked(rail.firstElementChild!.getBoundingClientRect).mockReturnValue(new DOMRect(0, 350, 150, 100));
    await act(async () => { face.dataset.railLineWidth = "decorated"; });
    expect(row.style.paddingRight).toBe("");
  });

  it("yields on a narrow budget if it opens a pile level with the dock", async () => {
    const { ref, row, face } = board();
    face.dataset.railLineWidth = "150";
    renderHook(() => useDockedRailReserve(ref, true, 0));
    expect(row.style.paddingRight).toBe("");
    await act(async () => { face.dataset.railLineWidth = "pile"; });
    expect(row.style.paddingRight).toBe("200px");
    await act(async () => { face.remove(); });
    expect(row.style.paddingRight).toBe("");
    expect(row.dataset.railPadded).toBeUndefined();
  });

  it("reserves a control that only reaches the creature lane when the hint lifts it", async () => {
    const { ref, row, rail } = board();
    const control = rail.firstElementChild!;
    const controlBox = vi.mocked(control.getBoundingClientRect);
    controlBox.mockReturnValue(new DOMRect(850, 510, 150, 70));
    const column = rail.appendChild(document.createElement("div"));
    column.dataset.cornerControls = "";
    const hint = document.createElement("div");
    hint.dataset.railNudge = "flow";
    vi.spyOn(hint, "getBoundingClientRect").mockReturnValue(new DOMRect(620, 510, 380, 80));
    const hintButton = hint.appendChild(document.createElement("button"));
    vi.spyOn(hintButton, "getBoundingClientRect").mockReturnValue(new DOMRect(620, 450, 380, 30));

    renderHook(() => useDockedRailReserve(ref, true, 0));
    expect(row.style.paddingRight).toBe("200px");
    await act(async () => {
      column.prepend(hint);
      controlBox.mockReturnValue(new DOMRect(850, 430, 150, 70));
    });
    act(() => { vi.advanceTimersToNextFrame(); });
    expect(row.style.paddingRight).toBe("200px");
    await act(async () => {
      hint.remove();
      controlBox.mockReturnValue(new DOMRect(850, 510, 150, 70));
    });
    act(() => { vi.advanceTimersToNextFrame(); });
    expect(row.style.paddingRight).toBe("200px");
  });

  it("keeps the support gutter when giving support one line changes the row's box", () => {
    vi.stubGlobal("DOMMatrixReadOnly", class { e = 0; f = 0; });
    const { ref, row, rowBox, cardBox } = board();
    row.removeAttribute("data-debug-label");
    const column = row.appendChild(document.createElement("div"));
    column.dataset.flexZone = "support-col";
    const port = column.appendChild(document.createElement("div"));
    port.append(row.firstElementChild!);
    rowBox.mockImplementation(() => {
      if (row.style.paddingRight || row.dataset.railPadded) return new DOMRect(0, 390, 1000, 60);
      // A wider, bare lane unwraps the cards and clamps both scrollports.
      column.scrollLeft = port.scrollTop = 0;
      return new DOMRect(0, 330, 1000, 120);
    });
    cardBox.mockImplementation(() => new DOMRect(row.dataset.railPadded ? 740 : 865, 390, 80, 60));

    renderHook(() => useRailFootprintReserve(ref, true, 0, true));
    expect(row.style.paddingRight).toBe("158px");
    row.dataset.railCrowded = "";
    column.scrollLeft = 12;
    port.scrollTop = 48;
    const plate = ref.current.appendChild(document.createElement("div"));
    plate.dataset.playerHudAnchor = "";
    const chip = plate.appendChild(document.createElement("div"));
    const layout = () => [row.style.paddingRight, row.dataset.railCrowded, column.scrollLeft, port.scrollTop];
    const before = layout();
    rowBox.mockClear();
    const measured = vi.spyOn(chip, "getBoundingClientRect").mockImplementation(() => {
      expect(rowBox).toHaveBeenCalled();
      expect(layout()).toEqual(before);
      return new DOMRect(400, 390, 80, 60);
    });
    act(() => { vi.advanceTimersToNextFrame(); });
    expect(measured).toHaveBeenCalled();
    expect(layout()).toEqual(before);
  });

  it("hands the creature gutter back to measured overlap and reclaims it without stale padding", () => {
    vi.stubGlobal("DOMMatrixReadOnly", class { e = 0; f = 0; });
    const { ref, row, cardBox } = board();
    cardBox.mockReturnValue(new DOMRect(865, 365, 80, 60));
    row.insertAdjacentHTML("afterend", "<div data-rail-yield><div data-board-surface></div></div>");
    const support = row.nextElementSibling as HTMLElement;
    vi.spyOn(support, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 340, 1000, 100));
    vi.spyOn(support.firstElementChild!, "getBoundingClientRect").mockReturnValue(new DOMRect(865, 365, 80, 60));
    const { rerender } = renderHook(({ docked }) => {
      useDockedRailReserve(ref, docked, 0);
      useRailFootprintReserve(ref, true, 0, docked);
    }, { initialProps: { docked: true } });
    expect(row.style.paddingRight).toBe("200px");
    expect(support.style.paddingRight).toBe("158px");
    // Clearing and restoring support would disturb its already measured fit, even if the final padding matched.
    const supportChanges = new MutationObserver(() => {});
    supportChanges.observe(support, { attributes: true, attributeFilter: ["style"] });
    rerender({ docked: false });
    expect(row.style.paddingRight).toBe("158px");
    expect(row.dataset.railPadded).not.toBe("dock");
    cardBox.mockReturnValue(new DOMRect(110, 365, 80, 60));
    rerender({ docked: true });
    expect(row.style.paddingRight).toBe("200px");
    expect(row.style.paddingLeft).toBe("");
    expect(row.dataset.railPadded).toBe("dock");
    expect(supportChanges.takeRecords()).toEqual([]);
    supportChanges.disconnect();
  });
});