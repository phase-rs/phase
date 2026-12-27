import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useRailFootprintReserve } from "../useRailFootprintReserve.ts";

const initialFlexLayout = usePreferencesStore.getState().flexLayout;

function element(parent: HTMLElement, attributes: Record<string, string> = {}, tag = "div") {
  const node = document.createElement(tag);
  for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, value);
  parent.append(node);
  return node;
}

function board(dragged = false) {
  const root = element(document.body);
  const pane = element(root);
  const area = element(pane, { "data-docked-rail-reserve": "" });
  const creatures = element(area, { "data-rail-yield": "", "data-debug-label": "Creatures" });
  const creature = element(creatures, { "data-permanent-card": "1", "data-rail-line-width": "900" });
  const support = element(area, { "data-rail-yield": "" });
  const rail = element(root, { "data-flex-zone": "actionRail" });
  const button = element(rail, {}, "button");
  const railBox = dragged ? new DOMRect(50, 350, 100, 100) : new DOMRect(850, 350, 150, 100);
  rail.style.transform = dragged ? "matrix(1, 0, 0, 1, -800, 0)" : "none";
  rail.style.transformOrigin = `${railBox.width}px ${railBox.height}px`;
  Object.defineProperty(rail, "offsetWidth", { value: railBox.width });
  vi.spyOn(rail, "getBoundingClientRect").mockReturnValue(railBox);
  vi.spyOn(button, "getBoundingClientRect").mockReturnValue(railBox);
  const paneBox = new DOMRect(0, 0, 1000, 500);
  vi.spyOn(pane, "getBoundingClientRect").mockReturnValue(paneBox);
  vi.spyOn(area, "getBoundingClientRect").mockReturnValue(paneBox);
  const rowBox = vi.spyOn(creatures, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 325, 1000, 125));
  const cardBox = vi.spyOn(creature, "getBoundingClientRect").mockReturnValue(new DOMRect(110, 365, 80, 60));
  const mount = () => renderHook(() => useRailFootprintReserve({ current: area }, true, 0));
  return { creatures, creature, support, rail, rowBox, cardBox, mount };
}

describe("useRailFootprintReserve", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    // Happy DOM does not implement DOMMatrixReadOnly.
    vi.stubGlobal("DOMMatrixReadOnly", class {
      a = 1;
      e: number;
      f = 0;
      constructor(transform?: string) {
        this.e = transform ? Number(transform.split(",")[4]) : 0;
      }
    });
  });

  afterEach(() => {
    cleanup();
    document.body.replaceChildren();
    vi.useRealTimers();
    vi.unstubAllGlobals();
    usePreferencesStore.setState({ flexLayout: initialFlexLayout });
  });

  it("keeps docked room when row height and top change", () => {
    const { creatures, rowBox, cardBox, mount } = board();
    mount();
    expect(creatures.style.paddingRight).toBe("158px");
    rowBox.mockReturnValue(new DOMRect(0, 0, 1000, 100));
    cardBox.mockReturnValue(new DOMRect(110, 40, 80, 60));
    act(() => { vi.advanceTimersToNextFrame(); });
    expect(creatures.style.paddingRight).toBe("158px");
    expect(rowBox).not.toHaveBeenCalled();
    expect(cardBox).not.toHaveBeenCalled();
  });

  it("leaves a short unshrunk line alone even when the painted cards overlap", () => {
    const { creatures, creature, cardBox, mount } = board();
    creature.dataset.railLineWidth = "650";
    cardBox.mockReturnValue(new DOMRect(865, 365, 80, 60));
    mount();
    expect(creatures.style.paddingRight).toBe("");
  });

  it("makes room for occupied support, including a resting attachment, but not an empty row", () => {
    const { support, mount } = board();
    mount();
    expect(support.style.paddingRight).toBe("");
    support.dataset.railOccupied = "";
    element(support, { "data-rail-card-outset": "12" });
    act(() => { vi.advanceTimersToNextFrame(); });
    expect(support.style.paddingRight).toBe("170px");
  });

  it("uses the independent layout cap rather than the saved or painted scale", () => {
    usePreferencesStore.setState({ flexLayout: { ...initialFlexLayout, scales: { actionRail: 2 } } });
    const { support, rail, mount } = board();
    rail.style.setProperty("--rail-layout-scale-cap", "1.25");
    support.dataset.railOccupied = "";
    mount();
    expect(support.style.paddingRight).toBe("196px");
  });

  it("lets a dragged rail keep making room on the nearer side based on the painted cards", () => {
    const { creatures, creature, mount } = board(true);
    creature.dataset.railLineWidth = "10";
    mount();
    expect(creatures.style.paddingLeft).toBe("158px");
    expect(creatures.style.paddingRight).toBe("");
  });
});