import { act, cleanup, render } from "@testing-library/react";
import { AnimatePresence, motion } from "framer-motion";
import type { CSSProperties } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { HandFanCardLayer } from "../HandFanCardLayer.tsx";

const ROW_WIDTH = 500;

/** jsdom lays nothing out: every element stands 120px into a positioned row, 90 by 150. */
const LAYOUT: Record<string, (this: HTMLElement) => unknown> = {
  offsetLeft: () => 120,
  offsetTop: () => 8,
  offsetWidth: () => 90,
  offsetHeight: () => 150,
  clientWidth: () => ROW_WIDTH,
  clientHeight: () => 160,
  offsetParent() { return this.closest("[data-row]"); },
};
const before = Object.keys(LAYOUT).map((name) => [name, Object.getOwnPropertyDescriptor(HTMLElement.prototype, name)] as const);
beforeEach(() => {
  for (const [name, get] of Object.entries(LAYOUT)) Object.defineProperty(HTMLElement.prototype, name, { configurable: true, get });
  // Nor does it inherit a custom property.
  const computed = window.getComputedStyle.bind(window);
  vi.spyOn(window, "getComputedStyle").mockImplementation((element, pseudo) => {
    const style = computed(element, pseudo);
    const own = style.getPropertyValue.bind(style);
    style.getPropertyValue = (name) => name.startsWith("--")
      ? (element.closest("[data-row]") as HTMLElement | null)?.style.getPropertyValue(name) ?? "" : own(name);
    return style;
  });
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  for (const [name, descriptor] of before) {
    if (descriptor) Object.defineProperty(HTMLElement.prototype, name, descriptor);
    else Reflect.deleteProperty(HTMLElement.prototype, name);
  }
});

function Row({ cards, slimBar }: { cards: string[]; slimBar: boolean }) {
  return (
    <div data-row="" style={{ "--hand-card-w": `${400 / cards.length}px` } as CSSProperties}>
      <AnimatePresence>
        {cards.map((card) => (
          <HandFanCardLayer key={card} slimBar={slimBar} active={false} zIndex={1}>
            <motion.div data-hand-card data-testid={card} style={{ marginLeft: -30 }} exit={{ opacity: 0, transition: { duration: 60 } }} />
          </HandFanCardLayer>
        ))}
      </AnimatePresence>
    </div>
  );
}

describe("HandFanCardLayer, a leaving card", () => {
  it.each([
    // The strip itself.
    { slimBar: true, left: 120 - ROW_WIDTH / 2, width: 90 },
    // The card without its overlap, which it brings along.
    { slimBar: false, left: 150 - ROW_WIDTH / 2, width: 60 },
  ])("takes a leaving card out of the row at once and keeps it in place, slimBar $slimBar", ({ slimBar, left, width }) => {
    const { getByTestId, rerender } = render(<Row cards={["a", "b"]} slimBar={slimBar} />);
    const layer = () => getByTestId("a").parentElement!;
    expect(layer().style.position).toBe("");

    act(() => rerender(<Row cards={["b"]} slimBar={slimBar} />));
    expect(layer().style.position).toBe("absolute");
    expect(layer().style.left).toBe(`calc(50% + ${left}px)`);
    // From the edge that stays when the row changes height.
    expect([layer().style.bottom, layer().style.top]).toEqual(slimBar ? ["2px", ""] : ["", "8px"]);
    // At the size it had with two cards.
    expect(layer().style.getPropertyValue("--hand-card-w")).toBe("200px");
    expect(layer().hasAttribute("inert")).toBe(true);
    expect(layer().style.width).toBe(`${width}px`);
    expect(getByTestId("b").parentElement!.style.position).toBe("");

    // A play that did not go through brings it back while it still fades.
    act(() => rerender(<Row cards={["a", "b"]} slimBar={slimBar} />));
    expect(["position", "display", "left", "top", "bottom", "width", "height", "--hand-card-w"].map((name) => layer().style.getPropertyValue(name)).join("")).toBe("");
    expect(layer().hasAttribute("inert")).toBe(false);

    // The last ones have no gap to close.
    act(() => rerender(<Row cards={[]} slimBar={slimBar} />));
    expect(layer().style.position).toBe("");
    expect(layer().style.getPropertyValue("--hand-card-w")).toBe("200px");
    expect(layer().hasAttribute("inert")).toBe(true);

    // One of them comes back while the other still fades: there is a gap again.
    act(() => rerender(<Row cards={["b"]} slimBar={slimBar} />));
    expect(layer().style.position).toBe("absolute");
    expect(getByTestId("b").parentElement!.style.position).toBe("");
  });

  it("lets a card that a finger had lifted out of the row fade at its own width", () => {
    const { getByTestId, rerender } = render(<Row cards={["a", "b"]} slimBar={false} />);
    Object.defineProperty(getByTestId("a"), "offsetWidth", { configurable: true, value: 0 });
    act(() => rerender(<Row cards={["b"]} slimBar={false} />));
    expect(getByTestId("a").parentElement!.style.position).toBe("absolute");
    expect(getByTestId("a").parentElement!.style.width).toBe("max-content");
  });

  it("makes room at once for a companion too", () => {
    const row = (cards: string[]) => (
      <div data-row="">
        <AnimatePresence>
          {cards.map((card) => (
            <HandFanCardLayer key={card} slimBar active={false} zIndex={1}>
              <motion.div data-hand-card data-testid={card} exit={{ opacity: 0, transition: { duration: 60 } }} />
            </HandFanCardLayer>
          ))}
          <HandFanCardLayer key="companion" slimBar active={false} zIndex={1}>
            <motion.div data-fan-edge exit={{ opacity: 0 }} />
          </HandFanCardLayer>
        </AnimatePresence>
      </div>
    );
    const { getByTestId, rerender } = render(row(["a"]));
    act(() => rerender(row([])));
    expect(getByTestId("a").parentElement!.style.position).toBe("absolute");
  });
});
