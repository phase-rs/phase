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
  return { ref: { current: area }, row, face, rowBox, cardBox };
}

describe("useDockedRailReserve", () => {
  beforeEach(() => { vi.useFakeTimers(); });

  afterEach(() => {
    cleanup();
    document.body.replaceChildren();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  it("keeps the same gutter when a tall row moves above the rail and its face shrinks", () => {
    const { ref, row, rowBox, cardBox } = board();
    renderHook(() => useDockedRailReserve(ref, true, 0));
    expect(row.style.paddingRight).toBe("200px");
    rowBox.mockReturnValue(new DOMRect(0, 0, 1000, 100));
    cardBox.mockReturnValue(new DOMRect(110, 40, 50, 40));
    act(() => { vi.advanceTimersToNextFrame(); });
    expect(row.style.paddingRight).toBe("200px");
  });

  it("only yields on a narrow budget if it opens a pile or can fan out", async () => {
    const { ref, row, face } = board();
    face.dataset.railLineWidth = "150";
    renderHook(() => useDockedRailReserve(ref, true, 0));
    expect(row.style.paddingRight).toBe("");
    await act(async () => { face.dataset.railLineWidth = "always"; });
    expect(row.style.paddingRight).toBe("200px");
    await act(async () => { face.remove(); });
    expect(row.style.paddingRight).toBe("");
    expect(row.dataset.railPadded).toBeUndefined();
  });

  it("hands the creature gutter back to measured overlap and reclaims it without stale padding", () => {
    vi.stubGlobal("DOMMatrixReadOnly", class { e = 0; f = 0; });
    const { ref, row, cardBox } = board();
    cardBox.mockReturnValue(new DOMRect(865, 365, 80, 60));
    const { rerender } = renderHook(({ docked }) => {
      useDockedRailReserve(ref, docked, 0);
      useRailFootprintReserve(ref, true, 0, docked);
    }, { initialProps: { docked: true } });
    expect(row.style.paddingRight).toBe("200px");
    rerender({ docked: false });
    expect(row.style.paddingRight).toBe("158px");
    expect(row.dataset.railPadded).not.toBe("dock");
    cardBox.mockReturnValue(new DOMRect(110, 365, 80, 60));
    rerender({ docked: true });
    expect(row.style.paddingRight).toBe("200px");
    expect(row.style.paddingLeft).toBe("");
    expect(row.dataset.railPadded).toBe("dock");
  });
});