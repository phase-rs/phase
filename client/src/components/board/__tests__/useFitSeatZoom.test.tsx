import { act, cleanup, render } from "@testing-library/react";
import { useRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useFitSeatZoom } from "../useFitSeatZoom.ts";

/**
 * The fit's scheduling, on a stand-in seat. The test DOM lays nothing out, so each element reports the rectangle in its
 * `data-rect` ("x,y,width,height"), and a card placed past its row's right edge is a seat that does not fit.
 */
function Seat({ strayLand }: { strayLand: boolean }) {
  const ref = useRef<HTMLDivElement>(null);
  useFitSeatZoom(ref, true, "1,2");
  return (
    <div data-rect="0,0,200,200">
      <div ref={ref} data-testid="content">
        <div data-battlefield-row="creatures" data-rect="0,0,200,100">
          <div data-permanent-card="1" data-rect="0,0,50,50"><button type="button">Grizzly Bears</button></div>
        </div>
        <div data-battlefield-row="lands" data-rect="0,100,200,100">
          <div data-permanent-card="2" data-rect={strayLand ? "180,100,50,50" : "0,100,50,50"} />
        </div>
      </div>
    </div>
  );
}

const pass = async (ms: number) => {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
};

beforeEach(() => {
  vi.useFakeTimers();
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
    const [x, y, width, height] = (this.getAttribute("data-rect") ?? "0,0,0,0").split(",").map(Number);
    return new DOMRect(x, y, width, height);
  });
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("useFitSeatZoom", () => {
  it("fits again when a card changes rows and the counts stay the same", async () => {
    const { container, getByTestId } = render(<Seat strayLand={false} />);
    await pass(5000);
    const content = getByTestId("content");
    expect(content.style.zoom).toBe("");
    // The land becomes a creature: it moves to the creature row, where it does not fit.
    const land = container.querySelector('[data-permanent-card="2"]')!;
    land.setAttribute("data-rect", "180,0,50,50");
    container.querySelector('[data-battlefield-row="creatures"]')!.appendChild(land);
    await pass(5000);
    expect(content.style.zoom).not.toBe("");
  });

  it("takes no activation keys while the seat is behind its still copy", async () => {
    const { container, getByTestId } = render(<Seat strayLand />);
    await pass(5000);
    const content = getByTestId("content");
    expect(content.style.zoom).not.toBe("");
    const button = content.querySelector("button")!;
    const press = (key: string) => {
      const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
      button.dispatchEvent(event);
      return event.defaultPrevented;
    };
    // Opening a pile can give the seat room: it is measured again, 900ms later.
    container.querySelector('[data-battlefield-row="lands"]')!.setAttribute("data-expanded-groups", "1");
    await pass(910);
    expect(content.hasAttribute("data-seat-held")).toBe(true);
    // The copy marks each card as a surface, for the hint that keeps clear of what is on screen.
    expect(container.querySelectorAll("[data-seat-hold] [data-board-surface]")).toHaveLength(2);
    expect(["Enter", " ", "Tab"].map(press)).toEqual([true, true, true]);
    await pass(5000);
    expect(content.hasAttribute("data-seat-held")).toBe(false);
    expect(press("Enter")).toBe(false);
  });
});
