import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useDockedRailReserve } from "../useRailFootprintReserve.ts";

function element(parent: HTMLElement, attributes: Record<string, string> = {}, tag = "div") {
  const node = document.createElement(tag);
  for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, value);
  parent.append(node);
  return node;
}

function board() {
  const root = element(document.body);
  const pane = element(root);
  const area = element(pane);
  const creatures = element(area, { "data-rail-yield": "", "data-debug-label": "Creatures" });
  const creature = element(creatures, { "data-permanent-card": "1", "data-rail-line-width": "900" });
  const support = element(area, { "data-rail-yield": "" });
  const rail = element(root, { "data-flex-zone": "actionRail" });
  const button = element(rail, {}, "button");
  vi.spyOn(button, "getBoundingClientRect").mockReturnValue(new DOMRect(850, 350, 150, 100));
  const paneBox = new DOMRect(0, 0, 1000, 500);
  vi.spyOn(pane, "getBoundingClientRect").mockReturnValue(paneBox);
  const rowBox = vi.spyOn(creatures, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 325, 1000, 125));
  const cardBox = vi.spyOn(creature, "getBoundingClientRect").mockReturnValue(new DOMRect(110, 365, 80, 60));
  const mount = () => renderHook(() => useDockedRailReserve({ current: area }, true, 0));
  return { creatures, creature, support, rowBox, cardBox, mount };
}

describe("useDockedRailReserve", () => {
  beforeEach(() => { vi.useFakeTimers(); });

  afterEach(() => {
    cleanup();
    document.body.replaceChildren();
    vi.useRealTimers();
  });

  it("keeps docked room when row height and top change", () => {
    const { creatures, support, rowBox, cardBox, mount } = board();
    mount();
    expect(creatures.style.paddingRight).toBe("158px");
    expect(support.style.paddingRight).toBe("");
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

  it("adds the support line's declared paint envelope to the gutter", () => {
    const { support, mount } = board();
    support.dataset.railOccupied = "";
    element(support, { "data-rail-card-outset": "12" });
    mount();
    expect(support.style.paddingRight).toBe("170px");
  });
});