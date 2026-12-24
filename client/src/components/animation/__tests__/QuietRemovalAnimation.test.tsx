import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { QuietRemoval } from "../../../animation/presenters/types.ts";
import { QuietRemovalAnimation } from "../QuietRemovalAnimation.tsx";

function box(overrides: Partial<QuietRemoval> = {}): QuietRemoval {
  return {
    id: 1, objectId: 7, look: "graveyard",
    // Llanowar Elves — “{T}: Add {G}.”
    cardName: "Llanowar Elves",
    position: { x: 10, y: 20, width: 63, height: 88, angleDeg: 90 },
    timeScale: 1, delayMs: 0, snapshotSeq: 1, waitForGraveyardSurface: false,
    start: vi.fn(), complete: vi.fn(), onLanded: vi.fn(),
    ...overrides,
  };
}

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe("QuietRemovalAnimation", () => {
  it("does not cover the source card until its stagger turn, and follows its tapped angle", () => {
    vi.useFakeTimers();
    const delayed = box({ delayMs: 90 });
    render(<QuietRemovalAnimation box={delayed} />);
    act(() => vi.advanceTimersByTime(89));
    expect(screen.queryByText("Llanowar Elves")).toBeNull();
    expect(delayed.start).not.toHaveBeenCalled();
    act(() => vi.advanceTimersByTime(1));
    const label = screen.getByText("Llanowar Elves");
    expect(label.style.rotate).toBe("-90deg");
    expect(label.parentElement?.style.rotate).toBe("90deg");
    expect(delayed.start).toHaveBeenCalledTimes(1);
  });

  it("uses a localized generic label for a card the viewer cannot see", () => {
    render(<QuietRemovalAnimation box={box({ look: "exile", cardName: null })} />);
    expect(screen.getByText("Hidden card").closest("[data-quiet-removal]")).toHaveAttribute("data-quiet-removal", "exile");
  });
});
