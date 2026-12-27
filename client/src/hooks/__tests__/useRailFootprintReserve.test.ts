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

function clampingBoard() {
  vi.stubGlobal("DOMMatrixReadOnly", class { e = 0; f = 0; });
  const { ref, row, face, rail, rowBox, cardBox } = board();
  const port = row.appendChild(document.createElement("div"));
  port.append(face);
  let top = 0;
  const read = vi.fn(() => {
    if (!row.style.paddingRight) top = 0;
    return top;
  });
  const write = vi.fn((value: number) => { top = row.style.paddingRight ? value : 0; });
  Object.defineProperty(port, "scrollTop", { get: read, set: write });
  // Layout clamps scroll even if the hook never reads the offset.
  rowBox.mockImplementation(() => {
    if (!row.style.paddingRight) top = 0;
    return new DOMRect(0, 325, 1000, 125);
  });
  cardBox.mockReturnValue(new DOMRect(865, 365, 80, 60));
  return { ref, row, port, rail, read, write };
}

function mockResizeObserver() {
  const observed = new Set<Element>();
  let notify = () => {};
  vi.stubGlobal("ResizeObserver", class {
    constructor(callback: () => void) { notify = callback; }
    observe(target: Element) { observed.add(target); }
    disconnect() { observed.clear(); }
  });
  return (target: Element) => { if (observed.has(target)) notify(); };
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
    const resize = mockResizeObserver();
    rowBox.mockReturnValue(new DOMRect(0, 250, 1000, 100.4));
    renderHook(() => useDockedRailReserve(ref, true, 0));
    act(() => { vi.advanceTimersToNextFrame(); });
    expect(row.style.paddingRight).toBe("");

    const resizeLane = (top: number, height: number) => {
      rowBox.mockReturnValue(new DOMRect(0, top, 1000, height));
      act(() => {
        resize(row);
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

  it("lends a side fan only the gutter not needed by level controls", async () => {
    const { ref, row, face, rail } = board();
    face.dataset.railLineWidth = "decorated";
    face.style.setProperty("--deco-scale", "1.5");
    vi.mocked(rail.firstElementChild!.getBoundingClientRect).mockReturnValue(new DOMRect(850, 460, 150, 40));
    const level = rail.appendChild(document.createElement("button"));
    vi.spyOn(level, "getBoundingClientRect").mockReturnValue(new DOMRect(900, 350, 100, 40));
    renderHook(() => useDockedRailReserve(ref, true, 0));
    expect(row.style.paddingRight).toBe("200px");
    await act(async () => { face.dataset.fanReserve = "20"; });
    expect(row.style.paddingRight).toBe("170px");
    await act(async () => { face.dataset.fanReserve = "66"; });
    expect(row.style.paddingRight).toBe("150px");
    await act(async () => { face.dataset.fanDown = ""; });
    expect(row.style.paddingRight).toBe("200px");
    await act(async () => { delete face.dataset.fanDown; });
    expect(row.style.paddingRight).toBe("150px");
    await act(async () => { delete face.dataset.fanReserve; });
    expect(row.style.paddingRight).toBe("200px");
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

  it("leaves a wrapped support row untouched until a rail part changes", () => {
    vi.stubGlobal("DOMMatrixReadOnly", class { e = 0; f = 0; });
    const { ref, row, rowBox, cardBox, rail } = board();
    const resize = mockResizeObserver();
    row.removeAttribute("data-debug-label");
    const middle = row.appendChild(document.createElement("div"));
    middle.dataset.debugLabel = "Middle Row";
    Object.defineProperty(middle, "scrollWidth", { value: 400 });
    rowBox.mockImplementation(() => row.dataset.railCrowded !== undefined
      ? new DOMRect(0, 390, 1000, 60) : new DOMRect(0, 330, 1000, 120));
    cardBox.mockImplementation(() => new DOMRect(row.style.paddingRight ? 740 : 865, 390, 80, 60));

    renderHook(() => useRailFootprintReserve(ref, true, 0, true));
    expect(row.style.paddingRight).toBe("158px");
    expect(row.dataset.railCrowded).toBe("");
    const changes = new MutationObserver(() => {});
    changes.observe(row, { attributes: true });
    for (let i = 0; i < 3; i++) {
      rowBox.mockClear();
      resize(row);
      act(() => { vi.advanceTimersToNextFrame(); });
      expect(rowBox).toHaveBeenCalled();
      expect(changes.takeRecords()).toEqual([]);
      expect(row.style.paddingRight).toBe("158px");
    }
    changes.disconnect();
    vi.mocked(rail.firstElementChild!.getBoundingClientRect).mockReturnValue(new DOMRect(810, 350, 190, 100));
    resize(rail.firstElementChild!);
    act(() => { vi.advanceTimersToNextFrame(); });
    expect(row.style.paddingRight).toBe("198px");
  });

  it("wraps late support overflow once and keeps the gutter when wrapping clears the overflow", () => {
    vi.stubGlobal("DOMMatrixReadOnly", class { e = 0; f = 0; });
    const { ref, row, rowBox, cardBox } = board();
    row.removeAttribute("data-debug-label");
    const middle = row.appendChild(document.createElement("div"));
    middle.dataset.debugLabel = "Middle Row";
    const resize = mockResizeObserver();
    let loaded = false;
    Object.defineProperty(middle, "clientWidth", { value: 400 });
    Object.defineProperty(middle, "scrollWidth", {
      get: () => loaded && row.dataset.railCrowded === undefined ? 420 : 400,
    });
    rowBox.mockImplementation(() => new DOMRect(0, 330, 1000, row.dataset.railCrowded === undefined ? 60 : 120));
    cardBox.mockReturnValue(new DOMRect(865, 350, 80, 40));
    renderHook(() => useRailFootprintReserve(ref, true, 0, true));
    expect(row.style.paddingRight).toBe("158px");
    expect(row.dataset.railCrowded).toBeUndefined();
    cardBox.mockClear();
    loaded = true;
    act(() => { vi.advanceTimersToNextFrame(); });
    expect(row.dataset.railCrowded).toBe("");
    const changes = new MutationObserver(() => {});
    changes.observe(row, { attributes: true });
    for (let i = 0; i < 2; i++) {
      resize(row);
      act(() => { vi.advanceTimersToNextFrame(); });
      expect(row.dataset.railCrowded).toBe("");
      expect(row.style.paddingRight).toBe("158px");
      expect(changes.takeRecords()).toEqual([]);
    }
    changes.disconnect();
    expect(cardBox).not.toHaveBeenCalled();
  });

  it("decides on arrival and resize but leaves a scrolled row untouched on tap and untap", async () => {
    vi.stubGlobal("DOMMatrixReadOnly", class { e = 0; f = 0; });
    const { ref, row, face, rowBox, cardBox, rail } = board();
    const lower = rail.appendChild(document.createElement("button"));
    vi.spyOn(lower, "getBoundingClientRect").mockReturnValue(new DOMRect(800, 455, 200, 30));
    const resize = mockResizeObserver();
    let width = 1000;
    rowBox.mockImplementation(() => new DOMRect(0, 325, width, row.style.paddingRight ? 100 : 125));
    cardBox.mockImplementation(() => {
      expect(row.style.paddingRight).toBe("");
      expect(row.style.paddingLeft).toBe("");
      expect(row.dataset.railPadded).toBeUndefined();
      expect(row.dataset.railCrowded).toBeUndefined();
      return new DOMRect(865, 365, 80, face.dataset.tapAngle ? 100 : 60);
    });
    const { unmount } = renderHook(() => useRailFootprintReserve(ref, true, 0, false));
    act(() => { vi.advanceTimersToNextFrame(); });
    const change = async (update: () => void, expected: string) => {
      cardBox.mockClear();
      await act(async () => { update(); });
      act(() => { vi.advanceTimersToNextFrame(); });
      expect(row.style.paddingRight).toBe(expected);
      expect(cardBox).toHaveBeenCalledTimes(1);
      resize(row);
      act(() => { vi.advanceTimersByTime(500); });
      expect(cardBox).toHaveBeenCalledTimes(1);
      expect(row.style.paddingRight).toBe(expected);
    };
    await change(() => {
      const arrival = row.appendChild(document.createElement("div"));
      arrival.dataset.permanentCard = "2";
    }, "158px");
    row.scrollLeft = 12;
    const changes = new MutationObserver(() => {});
    changes.observe(row, { attributes: true });
    cardBox.mockClear();
    for (const tapped of [true, false]) {
      rowBox.mockClear();
      await act(async () => {
        if (tapped) face.dataset.tapAngle = "90";
        else delete face.dataset.tapAngle;
      });
      act(() => { vi.advanceTimersByTime(500); });
      expect(rowBox).not.toHaveBeenCalled();
      resize(face);
      act(() => { vi.advanceTimersToNextFrame(); });
      expect(rowBox).toHaveBeenCalled();
      expect(cardBox).not.toHaveBeenCalled();
      expect(changes.takeRecords()).toEqual([]);
      expect(row.scrollLeft).toBe(12);
      expect(row.style.paddingRight).toBe("158px");
    }
    changes.disconnect();
    for (const size of [980, 1000]) {
      await change(() => {
        width = size;
        resize(row);
      }, size === 1000 ? "158px" : "138px");
    }
    cardBox.mockClear();
    const picture = face.appendChild(document.createElement("img"));
    vi.spyOn(picture, "getBoundingClientRect").mockReturnValue(new DOMRect(865, 365, 80, 60));
    picture.dispatchEvent(new Event("load"));
    resize(face);
    act(() => { vi.advanceTimersToNextFrame(); });
    expect(cardBox).not.toHaveBeenCalled();
    const settled = [row.style.paddingRight, row.dataset.railPadded];
    unmount();
    renderHook(() => useRailFootprintReserve(ref, true, 0, false));
    expect([row.style.paddingRight, row.dataset.railPadded]).toEqual(settled);
  });

  it("leaves a scrolled creature row untouched when a same-sized creature replaces another", async () => {
    vi.stubGlobal("DOMMatrixReadOnly", class { e = 0; f = 0; });
    const { ref, row, face, rowBox, cardBox } = board();
    const box = new DOMRect(865, 365, 80, 60);
    cardBox.mockReturnValue(box);
    renderHook(() => useRailFootprintReserve(ref, true, 0, false));
    act(() => { vi.advanceTimersToNextFrame(); });
    expect(row.style.paddingRight).toBe("158px");

    row.scrollLeft = 12;
    const replacement = document.createElement("div");
    replacement.dataset.permanentCard = "2";
    const replacementBox = vi.spyOn(replacement, "getBoundingClientRect").mockReturnValue(box);
    rowBox.mockClear();
    const changes = new MutationObserver(() => {});
    changes.observe(row, { attributes: true });
    await act(async () => { face.replaceWith(replacement); });
    act(() => { vi.advanceTimersByTime(500); });
    expect(rowBox).toHaveBeenCalled();
    expect(replacementBox).not.toHaveBeenCalled();
    expect(changes.takeRecords()).toEqual([]);
    changes.disconnect();
    expect(row.scrollLeft).toBe(12);
    expect(row.style.paddingRight).toBe("158px");
  });

  it("reconsiders an earlier row moved clear by a later gutter before caching", () => {
    vi.stubGlobal("DOMMatrixReadOnly", class { e = 0; f = 0; });
    const { ref, row, rowBox, cardBox } = board();
    row.insertAdjacentHTML("afterend", "<div data-rail-yield><div data-board-surface></div></div>");
    const later = row.nextElementSibling as HTMLElement;
    vi.spyOn(later, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 390, 1000, 60));
    vi.spyOn(later.firstElementChild!, "getBoundingClientRect").mockReturnValue(new DOMRect(865, 390, 80, 60));
    rowBox.mockImplementation(() => new DOMRect(0, later.style.paddingRight ? 280 : 330, 1000, 60));
    cardBox.mockImplementation(() => new DOMRect(865, later.style.paddingRight ? 280 : 330, 80, 60));
    renderHook(() => useRailFootprintReserve(ref, true, 0, false));
    expect(later.style.paddingRight).toBe("158px");
    expect(row.style.paddingRight).toBe("");
    expect(row.dataset.railPadded).toBeUndefined();
  });

  it("restores the crowded panel after a rail resize and skips it on a cache hit", () => {
    const { ref, row, port, rail, read, write } = clampingBoard();
    port.dataset.cardSwingClip = "";
    const resize = mockResizeObserver();
    renderHook(() => useRailFootprintReserve(ref, true, 0, false));
    port.scrollTop = 48;
    read.mockClear();
    write.mockClear();
    act(() => { vi.advanceTimersToNextFrame(); });
    expect(read).not.toHaveBeenCalled();
    expect(write).not.toHaveBeenCalled();

    vi.mocked(rail.firstElementChild!.getBoundingClientRect).mockReturnValue(new DOMRect(810, 350, 190, 100));
    resize(rail.firstElementChild!);
    act(() => { vi.advanceTimersToNextFrame(); });
    expect(row.style.paddingRight).toBe("198px");
    expect(port.scrollTop).toBe(48);
    expect(write).toHaveBeenCalledTimes(1);
  });

  it("keeps a fitted row scrolled through the counted-to-measured handover", () => {
    const { ref, row, port } = clampingBoard();
    port.dataset.battlefieldRow = "creatures";
    port.style.overflowY = "auto";
    const { rerender } = renderHook(({ docked }) => {
      useDockedRailReserve(ref, docked, 0);
      useRailFootprintReserve(ref, true, 0, docked);
    }, { initialProps: { docked: true } });
    expect(row.style.paddingRight).toBe("200px");
    port.scrollTop = 48;
    rerender({ docked: false });
    expect(row.style.paddingRight).toBe("158px");
    expect(port.scrollTop).toBe(48);
  });

  it.each(["disabled", "no rail", "excluded"])("drops the counted gutter when %s", (reason) => {
    const { ref, row, rail } = clampingBoard();
    const { rerender } = renderHook(({ docked }) => {
      useDockedRailReserve(ref, docked, 0);
      useRailFootprintReserve(ref, docked || reason !== "disabled", 0, docked);
    }, { initialProps: { docked: true } });
    expect(row.style.paddingRight).toBe("200px");
    if (reason === "no rail") rail.remove();
    if (reason === "excluded") delete row.dataset.railYield;
    rerender({ docked: false });
    expect(row.style.paddingRight).toBe("");
    expect(row.dataset.railPadded).toBeUndefined();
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