import { cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { HandFanCardLayer } from "../HandFanCardLayer.tsx";

afterEach(cleanup);

function renderLayer(
  slimBar: boolean,
  surfaceHandlers?: { onPointerEnter: () => void },
) {
  return render(
    <HandFanCardLayer slimBar={slimBar} active={false} zIndex={3} surfaceHandlers={surfaceHandlers}>
      <span data-testid="card" />
    </HandFanCardLayer>,
  );
}

describe("HandFanCardLayer", () => {
  it("keeps the card's DOM node when the slim bar flips", () => {
    // A live drag or hold is captured on the card: remounting the subtree
    // strands it on a node that is no longer in the document.
    const { container, rerender } = renderLayer(false);
    const card = container.querySelector('[data-testid="card"]');
    expect(card).not.toBeNull();

    rerender(
      <HandFanCardLayer slimBar active={false} zIndex={3}>
        <span data-testid="card" />
      </HandFanCardLayer>,
    );

    expect(container.querySelector('[data-testid="card"]')).toBe(card);
  });

  it("lays the wide layout out as if the layer were not there", () => {
    const onPointerEnter = vi.fn();
    const { container } = renderLayer(false, { onPointerEnter });
    const wrapper = container.firstElementChild as HTMLElement;

    expect(wrapper).toHaveClass("contents");
    expect(wrapper).not.toHaveAttribute("data-hand-peek");
    expect(wrapper.style.zIndex).toBe("");
    fireEvent.pointerEnter(wrapper);
    expect(onPointerEnter).not.toHaveBeenCalled();
  });

  it("is the slim hover surface and the card's stacking level", () => {
    const onPointerEnter = vi.fn();
    const { container } = renderLayer(true, { onPointerEnter });
    const wrapper = container.firstElementChild as HTMLElement;

    expect(wrapper).toHaveClass("relative");
    expect(wrapper).toHaveAttribute("data-hand-peek", "resting");
    expect(wrapper.style.zIndex).toBe("3");
    fireEvent.pointerEnter(wrapper);
    expect(onPointerEnter).toHaveBeenCalledTimes(1);
  });
});
