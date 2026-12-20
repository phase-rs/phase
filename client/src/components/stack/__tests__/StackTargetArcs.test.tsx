import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { StackEntry, StackEntryDisplay } from "../../../adapter/types.ts";
import { holdFlightVeil } from "../../../animation/presenters/flightVeilHold.ts";
import { StackPanelLeavingContext } from "../stackPanelLeaving.ts";
import { StackTargetArcs } from "../StackTargetArcs.tsx";

const stack = [{ id: 7 } as unknown as StackEntry];
const details = { "7": { targets: [{ target: { Object: 42 } }] } } as unknown as Record<string, StackEntryDisplay>;
const representatives = new Map();

function anchor(attribute: string, value: string, x: number): HTMLElement {
  const el = document.createElement("div");
  el.setAttribute(attribute, value);
  el.getBoundingClientRect = () => new DOMRect(x, 100, 10, 10);
  document.body.appendChild(el);
  return el;
}

function arcs(leaving: boolean) {
  return (
    <StackPanelLeavingContext.Provider value={leaving}>
      <StackTargetArcs stack={stack} activeEntryId={7} isCollapsed={false}
        detailsByEntry={details} stackEntryRepresentatives={representatives} />
    </StackPanelLeavingContext.Provider>
  );
}

const path = () => document.querySelector("path[marker-end]")?.getAttribute("d");

describe("StackTargetArcs", () => {
  beforeEach(() => {
    vi.useFakeTimers({ toFake: ["requestAnimationFrame", "cancelAnimationFrame"] });
  });
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    document.body.innerHTML = "";
  });

  it("suppresses the arrow while its stack source is veiled and restores it on reveal", () => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    render(arcs(false));
    act(() => { vi.advanceTimersByTime(400); });
    const resting = path();
    expect(resting).toBeTruthy();

    let release: (() => void) | undefined;
    try {
      act(() => { release = holdFlightVeil(7); });
      expect(path()).toBeUndefined();
    } finally {
      act(() => release?.());
    }
    expect(path()).toBe(resting);
  });

  it("keeps the arrow visible for a stack-exempt veil", () => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    render(arcs(false));
    act(() => { vi.advanceTimersByTime(400); });
    const resting = path();
    expect(resting).toBeTruthy();

    let release: (() => void) | undefined;
    try {
      act(() => { release = holdFlightVeil(7, "except-Stack"); });
      expect(path()).toBe(resting);
    } finally {
      act(() => release?.());
    }
  });

  it("anchors the arrow on a drawn pending-cast hold while its veil replaces the entry", () => {
    anchor("data-stack-entry", "7", 500);
    anchor("data-object-id", "42", 100);
    render(arcs(false));
    act(() => { vi.advanceTimersByTime(400); });
    expect(path()).toBeTruthy();

    const hold = anchor("data-pending-cast-hold", "7", 320);
    let release: (() => void) | undefined;
    let flight: (() => void) | undefined;
    try {
      act(() => { release = holdFlightVeil(7); });
      act(() => { vi.advanceTimersByTime(400); });
      // Source endpoint is the held copy's centre (325, 105), not the veiled entry's.
      expect(path()).toMatch(/^M 325 105 /);

      // A real flight hides the held copy; its veil still hides the arrow.
      hold.style.visibility = "hidden";
      act(() => { flight = holdFlightVeil(7, "except-Stack"); });
      expect(path()).toBeUndefined();
    } finally {
      hold.remove();
      act(() => { flight?.(); release?.(); });
    }
  });

  it.each([[0.4, 10], [0.04, 100]])("follows a target that moves %s px a frame", (step, frames) => {
    anchor("data-stack-entry", "7", 500);
    const target = anchor("data-object-id", "42", 100);
    let x = 100;
    target.getBoundingClientRect = () => new DOMRect(x, 100, 10, 10);
    render(arcs(false));
    for (let frame = 0; frame < frames; frame++) {
      act(() => { vi.advanceTimersToNextFrame(); });
      x += step;
    }
    act(() => { vi.advanceTimersByTime(400); });
    const settled = path();

    cleanup();
    render(arcs(false));
    act(() => { vi.advanceTimersByTime(400); });

    const endX = (d: string | null | undefined) => Number(d?.trim().split(/[\s,]+/).at(-2));
    expect(settled).toBeTruthy();
    expect(endX(settled)).toBeCloseTo(endX(path()), 0);
  });

  it.each([[false, true], [true, false]])(
    "with the panel leaving = %s, follows a target that moves to a pile = %s",
    (leaving, follows) => {
      anchor("data-stack-entry", "7", 500);
      const permanent = anchor("data-object-id", "42", 100);
      const view = render(arcs(false));
      act(() => { vi.advanceTimersByTime(400); });
      const resting = path();
      expect(resting).toBeTruthy();

      view.rerender(arcs(leaving));
      // The permanent unmounts and the graveyard pile now answers for the object.
      permanent.remove();
      anchor("data-grouped-ids", "42", 900);
      fireEvent.scroll(window);
      act(() => { vi.advanceTimersByTime(400); });

      expect(path() !== resting).toBe(follows);
    },
  );
});
